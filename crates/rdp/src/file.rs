//! Sandboxed file operations for the remote-desktop file channel.

use std::{
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};

use crate::protocol::{FileEntry, FileResponse};

/// Largest chunk accepted by one `Read`/`Write` RPC.
pub const MAX_FILE_CHUNK: u32 = 2 * 1024 * 1024;

/// A file-service rooted at a canonical directory.
#[derive(Debug, Clone)]
pub struct SharedDir {
    root: PathBuf,
}

impl SharedDir {
    pub fn new(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        fs::create_dir_all(path)
            .with_context(|| format!("创建远程桌面共享目录失败: {}", path.display()))?;
        let root = path
            .canonicalize()
            .with_context(|| format!("规范化远程桌面共享目录失败: {}", path.display()))?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolve a GUI-supplied relative path beneath the root.
    pub fn resolve(&self, relative: &str) -> Result<PathBuf> {
        let normalized = relative.trim().replace('\\', "/");
        if normalized.contains('\0') {
            anyhow::bail!("路径包含非法字符");
        }
        if normalized.is_empty() || normalized == "." || normalized == "/" {
            return Ok(self.root.clone());
        }
        // Reject Windows drive prefixes on every platform so the same test and
        if normalized.len() >= 2 && normalized.as_bytes()[1] == b':' {
            anyhow::bail!("不允许使用绝对路径");
        }
        let candidate = Path::new(&normalized);
        if candidate.is_absolute() {
            anyhow::bail!("不允许使用绝对路径");
        }
        for component in candidate.components() {
            match component {
                Component::Normal(_) | Component::CurDir => {}
                Component::ParentDir => anyhow::bail!("不允许使用 .. 跳出共享目录"),
                Component::RootDir | Component::Prefix(_) => {
                    anyhow::bail!("不允许使用绝对路径")
                }
            }
        }

        let joined = self.root.join(candidate);
        if joined.exists() {
            let canonical = joined
                .canonicalize()
                .with_context(|| format!("解析路径失败: {}", joined.display()))?;
            if !canonical.starts_with(&self.root) {
                anyhow::bail!("路径超出共享目录");
            }
            return Ok(canonical);
        }

        // The target may not exist yet (upload/create). Walk up to the nearest
        let mut ancestor = joined.as_path();
        while !ancestor.exists() {
            ancestor = ancestor
                .parent()
                .ok_or_else(|| anyhow::anyhow!("路径没有可用的父目录"))?;
        }
        let canonical_ancestor = ancestor
            .canonicalize()
            .with_context(|| format!("解析父目录失败: {}", ancestor.display()))?;
        if !canonical_ancestor.starts_with(&self.root) {
            anyhow::bail!("路径超出共享目录");
        }
        let suffix = joined.strip_prefix(ancestor).context("计算相对路径失败")?;
        Ok(canonical_ancestor.join(suffix))
    }

    fn relative_display(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/")
    }

    fn entry(&self, path: &Path) -> Result<FileEntry> {
        let metadata = fs::symlink_metadata(path)
            .with_context(|| format!("读取文件信息失败: {}", path.display()))?;
        if metadata.file_type().is_symlink() {
            let canonical = path
                .canonicalize()
                .with_context(|| format!("解析符号链接失败: {}", path.display()))?;
            if !canonical.starts_with(&self.root) {
                anyhow::bail!("符号链接超出共享目录");
            }
        }
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0);
        Ok(FileEntry {
            path: self.relative_display(path),
            name: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "/".to_owned()),
            is_dir: metadata.is_dir(),
            size: if metadata.is_file() {
                metadata.len()
            } else {
                0
            },
            modified,
        })
    }

    pub fn list(&self, relative: &str) -> Result<FileResponse> {
        let path = self.resolve(relative)?;
        if !path.is_dir() {
            anyhow::bail!("不是目录: {}", relative);
        }
        let mut entries = Vec::new();
        for entry in
            fs::read_dir(&path).with_context(|| format!("读取目录失败: {}", path.display()))?
        {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            let path = entry.path();
            // Symlinks are shown only when they stay inside the root.
            match self.entry(&path) {
                Ok(entry) => entries.push(entry),
                Err(_) => continue,
            }
        }
        entries.sort_by(|left, right| {
            right
                .is_dir
                .cmp(&left.is_dir)
                .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
        });
        Ok(FileResponse::Listing {
            path: self.relative_display(&path),
            entries,
        })
    }

    pub fn stat(&self, relative: &str) -> Result<FileResponse> {
        let path = self.resolve(relative)?;
        Ok(FileResponse::Stat {
            entry: self.entry(&path)?,
        })
    }

    pub fn mkdir(&self, relative: &str) -> Result<FileResponse> {
        let path = self.resolve(relative)?;
        fs::create_dir_all(&path).with_context(|| format!("创建目录失败: {}", path.display()))?;
        Ok(FileResponse::Ok {
            message: format!("已创建 {}", self.relative_display(&path)),
        })
    }

    pub fn remove(&self, relative: &str, recursive: bool) -> Result<FileResponse> {
        let path = self.resolve(relative)?;
        if path == self.root {
            anyhow::bail!("不能删除共享目录本身");
        }
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("读取文件信息失败: {}", path.display()))?;
        if metadata.is_dir() {
            if recursive {
                fs::remove_dir_all(&path)
                    .with_context(|| format!("删除目录失败: {}", path.display()))?;
            } else {
                fs::remove_dir(&path).with_context(|| {
                    format!("删除目录失败（目录非空时需递归删除）: {}", path.display())
                })?;
            }
        } else {
            fs::remove_file(&path).with_context(|| format!("删除文件失败: {}", path.display()))?;
        }
        Ok(FileResponse::Ok {
            message: format!("已删除 {}", self.relative_display(&path)),
        })
    }

    pub fn rename(&self, from: &str, to: &str) -> Result<FileResponse> {
        let source = self.resolve(from)?;
        let target = self.resolve(to)?;
        if source == self.root || target == self.root {
            anyhow::bail!("不能移动共享目录本身");
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("创建目标目录失败: {}", parent.display()))?;
        }
        fs::rename(&source, &target)
            .with_context(|| format!("重命名失败: {} -> {}", source.display(), target.display()))?;
        Ok(FileResponse::Ok {
            message: format!(
                "已重命名 {} -> {}",
                self.relative_display(&source),
                self.relative_display(&target)
            ),
        })
    }

    pub fn read_chunk(&self, relative: &str, offset: u64, len: u32) -> Result<FileResponse> {
        let path = self.resolve(relative)?;
        let len = len.clamp(1, MAX_FILE_CHUNK);
        let mut file =
            fs::File::open(&path).with_context(|| format!("打开文件失败: {}", path.display()))?;
        let size = file
            .metadata()
            .with_context(|| format!("读取文件大小失败: {}", path.display()))?
            .len();
        if offset > size {
            anyhow::bail!("读取偏移超出文件大小");
        }
        file.seek(SeekFrom::Start(offset))
            .with_context(|| format!("定位文件失败: {}", path.display()))?;
        let mut data = vec![0u8; len as usize];
        let read = file
            .read(&mut data)
            .with_context(|| format!("读取文件失败: {}", path.display()))?;
        data.truncate(read);
        let next = offset + read as u64;
        Ok(FileResponse::Chunk {
            offset,
            data: B64.encode(&data),
            eof: next >= size,
        })
    }

    pub fn write_chunk(
        &self,
        relative: &str,
        offset: u64,
        data: &str,
        truncate: bool,
    ) -> Result<FileResponse> {
        let path = self.resolve(relative)?;
        let bytes = B64.decode(data).context("文件分块不是合法 base64")?;
        if bytes.len() > MAX_FILE_CHUNK as usize {
            anyhow::bail!("文件分块过大");
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("创建目标目录失败: {}", parent.display()))?;
        }
        let mut file = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(truncate)
            .open(&path)
            .with_context(|| format!("打开文件失败: {}", path.display()))?;
        if !truncate {
            let size = file.metadata()?.len();
            if offset > size {
                anyhow::bail!("写入偏移超出文件大小");
            }
        }
        file.seek(SeekFrom::Start(offset))
            .with_context(|| format!("定位文件失败: {}", path.display()))?;
        file.write_all(&bytes)
            .with_context(|| format!("写入文件失败: {}", path.display()))?;
        // Do not call File::flush here: on Windows that maps to
        Ok(FileResponse::Ok {
            message: format!("已写入 {} 字节", bytes.len()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("taromesh-rdp-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    #[test]
    fn rejects_escape_and_absolute_paths() {
        let root = temp_dir("escape");
        let dir = SharedDir::new(&root).expect("shared dir");
        assert!(dir.resolve("../outside").is_err());
        assert!(dir.resolve("a/../../outside").is_err());
        assert!(dir.resolve("C:\\Windows").is_err());
        assert!(dir.resolve("/etc/passwd").is_err());
        let nested = dir.resolve("a/b").expect("nested");
        assert!(nested.starts_with(dir.root()));
    }

    #[test]
    fn file_roundtrip_and_listing() {
        let root = temp_dir("roundtrip");
        let dir = SharedDir::new(&root).expect("shared dir");
        let data = B64.encode(b"hello remote desktop");
        dir.write_chunk("docs/hello.txt", 0, &data, true)
            .expect("write");
        let FileResponse::Chunk { data: got, eof, .. } =
            dir.read_chunk("docs/hello.txt", 0, 4096).expect("read")
        else {
            panic!("expected chunk");
        };
        assert!(eof);
        assert_eq!(B64.decode(got).expect("decode"), b"hello remote desktop");
        let FileResponse::Listing { entries, .. } = dir.list("").expect("list") else {
            panic!("expected listing");
        };
        assert!(entries
            .iter()
            .any(|entry| entry.name == "docs" && entry.is_dir));
        assert!(dir.remove("docs", true).is_ok());
    }
}
