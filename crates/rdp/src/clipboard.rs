//! Cross-platform clipboard file-list helpers.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

/// Current clipboard file/folder paths. Empty when the clipboard has no files.
pub fn get_files() -> Result<Vec<PathBuf>> {
    #[cfg(windows)]
    {
        windows_impl::get_files()
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::get_files()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Ok(Vec::new())
    }
}

/// Replace the clipboard with a file/folder list.
pub fn set_files(paths: &[PathBuf]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    #[cfg(windows)]
    {
        windows_impl::set_files(paths)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::set_files(paths)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        anyhow::bail!("当前平台不支持剪贴板文件列表")
    }
}

/// Monotonic clipboard change counter (Windows `GetClipboardSequenceNumber`).
pub fn sequence_number() -> Option<u32> {
    #[cfg(windows)]
    {
        Some(windows_impl::sequence_number())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// How long a staging folder survives before a later stage call prunes it.
pub const STAGING_TTL: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Stage clipboard sources under `<root>/.clipboard/<stamp>/...`, preserving
pub fn stage_paths(root: &Path, sources: &[PathBuf], stamp: &str) -> Result<Vec<PathBuf>> {
    let staging = root.join(".clipboard");
    prune_staging(&staging, STAGING_TTL);
    let base = staging.join(stamp);
    fs::create_dir_all(&base)
        .with_context(|| format!("创建剪贴板暂存目录失败: {}", base.display()))?;
    let mut staged = Vec::new();
    for source in sources {
        let Some(name) = source.file_name() else {
            continue;
        };
        let destination = base.join(name);
        link_or_copy(source, &destination)?;
        staged.push(destination);
    }
    Ok(staged)
}

fn prune_staging(staging: &Path, ttl: std::time::Duration) {
    let Ok(entries) = fs::read_dir(staging) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        if now
            .duration_since(modified)
            .map(|age| age > ttl)
            .unwrap_or(false)
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Hard-link a file (no data copy, same volume) or copy it when linking is not
fn link_or_copy(source: &Path, destination: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(source)
        .with_context(|| format!("读取剪贴板文件失败: {}", source.display()))?;
    // Symlinks are not followed: a link to a directory could recurse forever,
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    if metadata.is_dir() {
        fs::create_dir_all(destination)
            .with_context(|| format!("创建目录失败: {}", destination.display()))?;
        for entry in
            fs::read_dir(source).with_context(|| format!("读取目录失败: {}", source.display()))?
        {
            let entry = entry?;
            link_or_copy(&entry.path(), &destination.join(entry.file_name()))?;
        }
        return Ok(());
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::hard_link(source, destination).is_ok() {
        return Ok(());
    }
    fs::copy(source, destination).with_context(|| {
        format!(
            "复制剪贴板文件失败: {} -> {}",
            source.display(),
            destination.display()
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn strips_verbatim_prefix_for_explorer() {
        assert_eq!(clipboard_path(Path::new(r"\\?\C:\a\b")), r"C:\a\b");
        assert_eq!(
            clipboard_path(Path::new(r"\\?\UNC\server\share\a")),
            r"\\server\share\a"
        );
        assert_eq!(clipboard_path(Path::new(r"C:\a/b")), r"C:\a\b");
    }

    #[test]
    fn stages_files_and_directories() {
        let root = std::env::temp_dir().join(format!("taromesh-clip-{}", std::process::id()));
        let source = root.join("source");
        fs::create_dir_all(source.join("dir")).expect("mkdir");
        fs::write(source.join("dir").join("a.txt"), b"hello").expect("write");
        let staged = stage_paths(&root.join("shared"), &[source.clone()], "stamp").expect("stage");
        assert_eq!(staged.len(), 1);
        assert_eq!(
            fs::read(staged[0].join("dir").join("a.txt")).expect("read"),
            b"hello"
        );
        let _ = fs::remove_dir_all(root);
    }
}

/// Normalize a path for CF_HDROP consumers.
#[cfg(windows)]
fn clipboard_path(path: &Path) -> String {
    let text = path.to_string_lossy().replace('/', "\\");
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return rest.to_owned();
    }
    if let Some(rest) = text.strip_prefix(r"\??\") {
        return rest.to_owned();
    }
    text
}

#[cfg(windows)]
mod windows_impl {
    use std::{os::windows::ffi::OsStrExt, path::PathBuf, ptr, thread, time::Duration};

    use anyhow::Result;
    use windows_sys::Win32::{
        Foundation::{GlobalFree, HWND},
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
                OpenClipboard, SetClipboardData,
            },
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT},
        },
        UI::Shell::{DragQueryFileW, DROPFILES},
    };

    const CF_HDROP: u32 = 15;

    /// Cheap (no lock, no allocation) change counter for the watcher.
    pub fn sequence_number() -> u32 {
        unsafe { GetClipboardSequenceNumber() }
    }

    fn wide(path: &std::path::Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    fn open() -> Result<()> {
        for _ in 0..20 {
            if unsafe { OpenClipboard(ptr::null_mut() as HWND) } != 0 {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(10));
        }
        anyhow::bail!("剪贴板被其它程序占用")
    }

    pub fn get_files() -> Result<Vec<PathBuf>> {
        open()?;
        let result = (|| {
            let handle = unsafe { GetClipboardData(CF_HDROP) };
            if handle.is_null() {
                return Ok(Vec::new());
            }
            let count = unsafe { DragQueryFileW(handle as _, u32::MAX, ptr::null_mut(), 0) };
            let mut files = Vec::with_capacity(count as usize);
            for index in 0..count {
                let len = unsafe { DragQueryFileW(handle as _, index, ptr::null_mut(), 0) };
                if len == 0 {
                    continue;
                }
                let mut buffer = vec![0u16; len as usize + 1];
                let copied = unsafe {
                    DragQueryFileW(handle as _, index, buffer.as_mut_ptr(), buffer.len() as u32)
                };
                if copied == 0 {
                    continue;
                }
                buffer.truncate(copied as usize);
                files.push(PathBuf::from(String::from_utf16_lossy(&buffer)));
            }
            Ok(files)
        })();
        unsafe { CloseClipboard() };
        result
    }

    pub fn set_files(paths: &[PathBuf]) -> Result<()> {
        let mut wide_paths: Vec<u16> = Vec::new();
        for path in paths {
            // Clipboard consumers (Explorer) expect backslashes in CF_HDROP;
            let normalized = PathBuf::from(super::clipboard_path(path));
            wide_paths.extend(wide(&normalized));
        }
        wide_paths.push(0);

        let header = DROPFILES {
            pFiles: std::mem::size_of::<DROPFILES>() as u32,
            pt: windows_sys::Win32::Foundation::POINT { x: 0, y: 0 },
            fNC: 0,
            fWide: 1,
        };
        let total = std::mem::size_of::<DROPFILES>() + wide_paths.len() * 2;
        let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total) };
        if memory.is_null() {
            anyhow::bail!("分配剪贴板内存失败");
        }
        let data = unsafe { GlobalLock(memory) } as *mut u8;
        if data.is_null() {
            unsafe { GlobalFree(memory) };
            anyhow::bail!("锁定剪贴板内存失败");
        }
        unsafe {
            ptr::write_unaligned(data as *mut DROPFILES, header);
            ptr::copy_nonoverlapping(
                wide_paths.as_ptr() as *const u8,
                data.add(std::mem::size_of::<DROPFILES>()),
                wide_paths.len() * 2,
            );
            GlobalUnlock(memory);
        }
        open()?;
        let result = (|| {
            unsafe { EmptyClipboard() };
            if unsafe { SetClipboardData(CF_HDROP, memory) }.is_null() {
                anyhow::bail!("写入剪贴板文件列表失败");
            }
            Ok(())
        })();
        unsafe { CloseClipboard() };
        if result.is_err() {
            unsafe { GlobalFree(memory) };
        }
        result
    }
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use std::{
        io::Write,
        path::PathBuf,
        process::{Command, Stdio},
    };

    use anyhow::{Context, Result};

    fn uri_list() -> Option<String> {
        for (program, args) in [
            ("wl-paste", vec!["--no-newline", "--type", "text/uri-list"]),
            (
                "xclip",
                vec!["-selection", "clipboard", "-t", "text/uri-list", "-o"],
            ),
        ] {
            if let Ok(output) = Command::new(program).args(args).output() {
                if output.status.success() {
                    return String::from_utf8(output.stdout).ok();
                }
            }
        }
        None
    }

    fn decode_path(value: &str) -> Option<PathBuf> {
        let value = value.strip_prefix("file://")?;
        // file://host/path and file:///path
        let path = if value.starts_with('/') {
            value
        } else {
            value.split_once('/').map(|(_, path)| path).unwrap_or(value)
        };
        let bytes = path.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'%' && index + 2 < bytes.len() {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
                if let Some(byte) = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    out.push(byte);
                    index += 3;
                    continue;
                }
            }
            out.push(bytes[index]);
            index += 1;
        }
        String::from_utf8(out).ok().map(PathBuf::from)
    }

    pub fn get_files() -> Result<Vec<PathBuf>> {
        let Some(text) = uri_list() else {
            return Ok(Vec::new());
        };
        Ok(text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(decode_path)
            .collect())
    }

    fn encode(uri: &str) -> String {
        let mut out = String::with_capacity(uri.len());
        for byte in uri.bytes() {
            let keep = byte.is_ascii_alphanumeric()
                || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~' | b':');
            if keep {
                out.push(byte as char);
            } else {
                out.push('%');
                out.push_str(&format!("{byte:02X}"));
            }
        }
        out
    }

    pub fn set_files(paths: &[PathBuf]) -> Result<()> {
        let list = paths
            .iter()
            .map(|path| {
                format!(
                    "file://{}",
                    encode(&path.to_string_lossy().replace('\\', "/"))
                )
            })
            .collect::<Vec<_>>()
            .join("\r\n")
            + "\r\n";
        if Command::new("wl-copy")
            .args(["--type", "text/uri-list"])
            .stdin(Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                if let Some(stdin) = child.stdin.as_mut() {
                    stdin.write_all(list.as_bytes())?;
                }
                Ok(())
            })
            .is_ok()
        {
            return Ok(());
        }
        let mut child = Command::new("xclip")
            .args(["-selection", "clipboard", "-t", "text/uri-list", "-i"])
            .stdin(Stdio::piped())
            .spawn()
            .context("写入剪贴板文件列表失败（缺少 wl-clipboard/xclip）")?;
        if let Some(stdin) = child.stdin.as_mut() {
            stdin.write_all(list.as_bytes())?;
        }
        let _ = child.wait();
        Ok(())
    }
}
