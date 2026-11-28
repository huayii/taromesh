//! Pipelined, cancellable file transfers over the remote-desktop file channel.

use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{
    client::FileClient,
    protocol::{FileEntry, FileRequest, FileResponse},
};

/// Bytes per Read/Write RPC. The host rejects chunks above 2 MiB.
pub const CHUNK_BYTES: usize = 1024 * 1024;
/// Chunk requests kept in flight per transfer.
pub const WINDOW: usize = 4;
/// Suffix of the temporary file written before the final rename.
pub const PART_SUFFIX: &str = ".taromesh-part";
/// Upper bounds protecting against pathological trees.
pub const MAX_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 48;
/// Error text used when a transfer stops because of [`Cancel`].
pub const CANCELLED: &str = "传输已取消";

/// Progress callback. Called from the transfer task after every completed
pub type ProgressFn<'a> = &'a mut (dyn FnMut(&Progress) + Send);

/// Cooperative cancellation shared between the UI and a running transfer.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// What to do when a top-level destination name already exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// Replace the existing item once the new copy is complete.
    Overwrite,
    /// Use `name (1).ext`, `name (2).ext`, ... instead.
    Rename,
}

/// Running totals for one transfer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub files_total: u64,
    pub files_done: u64,
    pub bytes_total: u64,
    pub bytes_done: u64,
    /// Name of the file being transferred right now.
    pub current: String,
}

/// One entry of a transfer plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanEntry {
    /// Destination path relative to the destination root, `/`-separated.
    pub rel: String,
    /// Upload: absolute local path. Download: remote path relative to the
    pub source: String,
    pub is_dir: bool,
    pub size: u64,
}

/// Result of a finished transfer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub files: u64,
    pub bytes: u64,
    /// Final top-level name of each source item, in the order the items were
    pub names: Vec<String>,
}

impl Progress {
    /// Totals for a plan, before anything has been transferred.
    pub fn for_plan(plan: &[PlanEntry]) -> Self {
        Self {
            files_total: plan.iter().filter(|entry| !entry.is_dir).count() as u64,
            bytes_total: plan.iter().map(|entry| entry.size).sum(),
            ..Self::default()
        }
    }
}

/// Join a remote base directory and a relative path with `/`.
pub fn join_remote(base: &str, rel: &str) -> String {
    let base = base.trim_matches('/');
    if base.is_empty() {
        rel.to_owned()
    } else {
        format!("{base}/{rel}")
    }
}

/// Last path component, accepting either separator.
pub fn leaf(path: &str) -> &str {
    path.trim_end_matches(|c| c == '/' || c == '\\')
        .rsplit(|c| c == '/' || c == '\\')
        .next()
        .unwrap_or(path)
}

/// `archive.tar` + 1 -> `archive (1).tar`; names without an extension get the
pub fn numbered(name: &str, n: u32) -> String {
    match name.rfind('.') {
        Some(dot) if dot > 0 => format!("{} ({n}){}", &name[..dot], &name[dot..]),
        _ => format!("{name} ({n})"),
    }
}

fn check_cancel(cancel: &Cancel) -> Result<()> {
    if cancel.is_cancelled() {
        bail!(CANCELLED);
    }
    Ok(())
}

fn split_top(rel: &str) -> (&str, &str) {
    match rel.find('/') {
        Some(index) => (&rel[..index], &rel[index..]),
        None => (rel, ""),
    }
}

fn top_names(plan: &[PlanEntry]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for entry in plan {
        let (top, _) = split_top(&entry.rel);
        if !names.iter().any(|name| name == top) {
            names.push(top.to_owned());
        }
    }
    names
}

fn final_names(top: &[String], renames: &HashMap<String, String>) -> Vec<String> {
    top.iter()
        .map(|name| renames.get(name).cloned().unwrap_or_else(|| name.clone()))
        .collect()
}

fn apply_renames(plan: &[PlanEntry], renames: &HashMap<String, String>) -> Vec<PlanEntry> {
    plan.iter()
        .map(|entry| {
            let (top, rest) = split_top(&entry.rel);
            let mut out = entry.clone();
            if let Some(new_name) = renames.get(top) {
                out.rel = format!("{new_name}{rest}");
            }
            out
        })
        .collect()
}

/// Two sources may share a leaf name (`a/x.txt` and `b/x.txt`); the second one
fn unique_top(used: &mut Vec<String>, name: &str) -> String {
    let mut candidate = name.to_owned();
    let mut n = 0u32;
    while used.iter().any(|existing| *existing == candidate) {
        n += 1;
        candidate = numbered(name, n);
    }
    used.push(candidate.clone());
    candidate
}

/// Walk local sources (blocking: call from `spawn_blocking`). Symlinks are
pub fn scan_local(sources: &[PathBuf]) -> Result<Vec<PlanEntry>> {
    let mut plan = Vec::new();
    let mut used = Vec::new();
    for source in sources {
        let name = source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .context("剪贴板项目缺少文件名")?;
        let top = unique_top(&mut used, &name);
        walk_local(source, &top, &mut plan, 0)?;
    }
    Ok(plan)
}

fn walk_local(path: &Path, rel: &str, plan: &mut Vec<PlanEntry>, depth: usize) -> Result<()> {
    if plan.len() >= MAX_ENTRIES {
        bail!("文件数量超过 {MAX_ENTRIES} 个，请分批传输");
    }
    if depth > MAX_DEPTH {
        bail!("目录层级超过 {MAX_DEPTH} 层");
    }
    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("读取文件信息失败: {}", path.display()))?;
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    let source = path.to_string_lossy().into_owned();
    if metadata.is_dir() {
        plan.push(PlanEntry {
            rel: rel.to_owned(),
            source,
            is_dir: true,
            size: 0,
        });
        let mut names = Vec::new();
        for entry in
            std::fs::read_dir(path).with_context(|| format!("读取目录失败: {}", path.display()))?
        {
            let entry = entry.with_context(|| format!("读取目录项失败: {}", path.display()))?;
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        for name in names {
            walk_local(&path.join(&name), &format!("{rel}/{name}"), plan, depth + 1)?;
        }
    } else if metadata.is_file() {
        plan.push(PlanEntry {
            rel: rel.to_owned(),
            source,
            is_dir: false,
            size: metadata.len(),
        });
    }
    Ok(())
}

/// Walk remote sources through the file channel. `remote` paths are relative
pub async fn scan_remote(
    client: &mut FileClient,
    remote: &[String],
    cancel: &Cancel,
) -> Result<Vec<PlanEntry>> {
    let mut plan = Vec::new();
    let mut used = Vec::new();
    for path in remote {
        let entry = stat(client, path).await?;
        let top = unique_top(&mut used, leaf(path));
        walk_remote(client, entry, top, &mut plan, cancel, 0).await?;
    }
    Ok(plan)
}

fn walk_remote<'a>(
    client: &'a mut FileClient,
    entry: FileEntry,
    rel: String,
    plan: &'a mut Vec<PlanEntry>,
    cancel: &'a Cancel,
    depth: usize,
) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(async move {
        check_cancel(cancel)?;
        if plan.len() >= MAX_ENTRIES {
            bail!("文件数量超过 {MAX_ENTRIES} 个，请分批传输");
        }
        if depth > MAX_DEPTH {
            bail!("目录层级超过 {MAX_DEPTH} 层");
        }
        if entry.is_dir {
            plan.push(PlanEntry {
                rel: rel.clone(),
                source: entry.path.clone(),
                is_dir: true,
                size: 0,
            });
            for child in list(client, &entry.path).await? {
                let child_rel = format!("{rel}/{}", child.name);
                walk_remote(client, child, child_rel, plan, cancel, depth + 1).await?;
            }
        } else {
            plan.push(PlanEntry {
                rel,
                source: entry.path,
                is_dir: false,
                size: entry.size,
            });
        }
        Ok(())
    })
}

async fn rpc(client: &mut FileClient, request: FileRequest) -> Result<FileResponse> {
    match client.request(request).await? {
        FileResponse::Error { message } => bail!("{message}"),
        other => Ok(other),
    }
}

async fn stat(client: &mut FileClient, path: &str) -> Result<FileEntry> {
    match rpc(
        client,
        FileRequest::Stat {
            path: path.to_owned(),
        },
    )
    .await?
    {
        FileResponse::Stat { entry } => Ok(entry),
        other => bail!("读取远端文件信息异常: {other:?}"),
    }
}

async fn list(client: &mut FileClient, path: &str) -> Result<Vec<FileEntry>> {
    match rpc(
        client,
        FileRequest::List {
            path: path.to_owned(),
        },
    )
    .await?
    {
        FileResponse::Listing { entries, .. } => Ok(entries),
        other => bail!("读取远端目录异常: {other:?}"),
    }
}

/// Choose free top-level names on the host (existence is checked once per item).
async fn remote_renames(
    client: &mut FileClient,
    dest_root: &str,
    names: &[String],
    conflict: Conflict,
) -> Result<HashMap<String, String>> {
    let mut renames = HashMap::new();
    if conflict == Conflict::Overwrite {
        return Ok(renames);
    }
    for name in names {
        let mut candidate = name.clone();
        let mut n = 0u32;
        loop {
            let path = join_remote(dest_root, &candidate);
            match client.request(FileRequest::Stat { path }).await? {
                // Not found: the name is free.
                FileResponse::Error { .. } => break,
                _ => {
                    n += 1;
                    if n > 999 {
                        bail!("同名项目过多: {name}");
                    }
                    candidate = numbered(name, n);
                }
            }
        }
        if candidate != *name {
            renames.insert(name.clone(), candidate);
        }
    }
    Ok(renames)
}

/// Upload a scanned plan into `dest_root` on the host (created when missing).
pub async fn upload(
    client: &mut FileClient,
    plan: &[PlanEntry],
    dest_root: &str,
    conflict: Conflict,
    cancel: &Cancel,
    progress: ProgressFn<'_>,
) -> Result<Summary> {
    let top = top_names(plan);
    let renames = remote_renames(client, dest_root, &top, conflict).await?;
    let names = final_names(&top, &renames);
    let plan = apply_renames(plan, &renames);
    let mut prog = Progress::for_plan(&plan);
    progress(&prog);
    rpc(
        client,
        FileRequest::Mkdir {
            path: dest_root.to_owned(),
        },
    )
    .await?;
    for entry in &plan {
        check_cancel(cancel)?;
        let remote = join_remote(dest_root, &entry.rel);
        if entry.is_dir {
            rpc(client, FileRequest::Mkdir { path: remote }).await?;
            continue;
        }
        prog.current = leaf(&entry.rel).to_owned();
        upload_file(
            client,
            Path::new(&entry.source),
            &remote,
            &mut prog,
            cancel,
            progress,
        )
        .await?;
        prog.files_done += 1;
        progress(&prog);
    }
    Ok(Summary {
        files: prog.files_done,
        bytes: prog.bytes_done,
        names,
    })
}

async fn read_full(file: &mut tokio::fs::File, buf: &mut [u8]) -> Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        let read = file.read(&mut buf[filled..]).await?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    Ok(filled)
}

async fn upload_file(
    client: &mut FileClient,
    source: &Path,
    target: &str,
    prog: &mut Progress,
    cancel: &Cancel,
    progress: ProgressFn<'_>,
) -> Result<()> {
    let part = format!("{target}{PART_SUFFIX}");
    let mut file = tokio::fs::File::open(source)
        .await
        .with_context(|| format!("打开本地文件失败: {}", source.display()))?;
    let mut buf = vec![0u8; CHUNK_BYTES];
    let mut offset = 0u64;
    // Bytes of each outstanding write, in request order.
    let mut inflight: VecDeque<u64> = VecDeque::with_capacity(WINDOW);
    let mut reading_done = false;
    let mut cancelled = false;
    let outcome: Result<()> = async {
        loop {
            while !reading_done && !cancelled && inflight.len() < WINDOW {
                if cancel.is_cancelled() {
                    cancelled = true;
                    break;
                }
                let read = read_full(&mut file, &mut buf).await?;
                // An empty file still needs one (empty) write to create the part.
                if read == 0 && offset > 0 {
                    reading_done = true;
                    break;
                }
                client
                    .send(&FileRequest::Write {
                        path: part.clone(),
                        offset,
                        data: B64.encode(&buf[..read]),
                        truncate: offset == 0,
                    })
                    .await?;
                offset += read as u64;
                inflight.push_back(read as u64);
                if read < CHUNK_BYTES {
                    reading_done = true;
                }
            }
            if inflight.is_empty() {
                break;
            }
            let response = client.recv().await?;
            let written = inflight.pop_front().unwrap_or(0);
            match response {
                FileResponse::Ok { .. } => {
                    prog.bytes_done += written;
                    progress(prog);
                }
                FileResponse::Error { message } => bail!("{message}"),
                other => bail!("写入远端文件时收到异常应答: {other:?}"),
            }
        }
        if cancelled {
            bail!(CANCELLED);
        }
        Ok(())
    }
    .await;
    match outcome {
        Ok(()) => {
            rpc(
                client,
                FileRequest::Rename {
                    from: part,
                    to: target.to_owned(),
                },
            )
            .await?;
            Ok(())
        }
        Err(error) => {
            // Drain responses still queued on this connection, then remove the
            while inflight.pop_front().is_some() {
                if client.recv().await.is_err() {
                    break;
                }
            }
            let _ = client
                .request(FileRequest::Remove {
                    path: part,
                    recursive: false,
                })
                .await;
            Err(error)
        }
    }
}

fn local_renames(
    dest_root: &Path,
    names: &[String],
    conflict: Conflict,
) -> HashMap<String, String> {
    let mut renames = HashMap::new();
    if conflict == Conflict::Overwrite {
        return renames;
    }
    for name in names {
        let mut candidate = name.clone();
        let mut n = 0u32;
        while dest_root.join(&candidate).exists() {
            n += 1;
            candidate = numbered(name, n);
        }
        if candidate != *name {
            renames.insert(name.clone(), candidate);
        }
    }
    renames
}

/// Download a scanned plan into `dest_root` on this machine.
pub async fn download(
    client: &mut FileClient,
    plan: &[PlanEntry],
    dest_root: &Path,
    conflict: Conflict,
    cancel: &Cancel,
    progress: ProgressFn<'_>,
) -> Result<Summary> {
    tokio::fs::create_dir_all(dest_root)
        .await
        .with_context(|| format!("创建本地目录失败: {}", dest_root.display()))?;
    let top = top_names(plan);
    let renames = local_renames(dest_root, &top, conflict);
    let names = final_names(&top, &renames);
    let plan = apply_renames(plan, &renames);
    let mut prog = Progress::for_plan(&plan);
    progress(&prog);
    for entry in &plan {
        check_cancel(cancel)?;
        let local = dest_root.join(&entry.rel);
        if entry.is_dir {
            tokio::fs::create_dir_all(&local)
                .await
                .with_context(|| format!("创建本地目录失败: {}", local.display()))?;
            continue;
        }
        prog.current = leaf(&entry.rel).to_owned();
        download_file(
            client,
            &entry.source,
            entry.size,
            &local,
            &mut prog,
            cancel,
            progress,
        )
        .await?;
        prog.files_done += 1;
        progress(&prog);
    }
    Ok(Summary {
        files: prog.files_done,
        bytes: prog.bytes_done,
        names,
    })
}

async fn download_file(
    client: &mut FileClient,
    remote: &str,
    size: u64,
    local: &Path,
    prog: &mut Progress,
    cancel: &Cancel,
    progress: ProgressFn<'_>,
) -> Result<()> {
    if let Some(parent) = local.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|| format!("创建本地目录失败: {}", parent.display()))?;
    }
    let mut part_name = local.as_os_str().to_owned();
    part_name.push(PART_SUFFIX);
    let part = PathBuf::from(part_name);
    let mut out = tokio::fs::File::create(&part)
        .await
        .with_context(|| format!("创建本地文件失败: {}", part.display()))?;
    let mut next = 0u64;
    let mut inflight = 0usize;
    let mut done = false;
    let mut cancelled = false;
    let outcome: Result<()> = async {
        loop {
            // Only ask for offsets inside the size seen at scan time. An empty
            while !done
                && !cancelled
                && inflight < WINDOW
                && (next < size || (size == 0 && next == 0))
            {
                if cancel.is_cancelled() {
                    cancelled = true;
                    break;
                }
                client
                    .send(&FileRequest::Read {
                        path: remote.to_owned(),
                        offset: next,
                        len: CHUNK_BYTES as u32,
                    })
                    .await?;
                next += CHUNK_BYTES as u64;
                inflight += 1;
            }
            if inflight == 0 {
                break;
            }
            let response = client.recv().await?;
            inflight -= 1;
            match response {
                FileResponse::Chunk { data, eof, .. } => {
                    if done {
                        // Stale answer past EOF: only needed to keep the stream in step.
                        continue;
                    }
                    let bytes = B64.decode(&data).context("远端分块不是合法 base64")?;
                    if !bytes.is_empty() {
                        out.write_all(&bytes)
                            .await
                            .with_context(|| format!("写入本地文件失败: {}", part.display()))?;
                    }
                    prog.bytes_done += bytes.len() as u64;
                    progress(prog);
                    if eof || bytes.len() < CHUNK_BYTES {
                        done = true;
                    }
                }
                FileResponse::Error { message } => {
                    if done {
                        continue;
                    }
                    bail!("{message}");
                }
                other => bail!("读取远端文件时收到异常应答: {other:?}"),
            }
        }
        if cancelled {
            bail!(CANCELLED);
        }
        out.flush()
            .await
            .with_context(|| format!("写入本地文件失败: {}", part.display()))?;
        Ok(())
    }
    .await;
    drop(out);
    match outcome {
        Ok(()) => {
            tokio::fs::rename(&part, local)
                .await
                .with_context(|| format!("保存文件失败: {}", local.display()))?;
            Ok(())
        }
        Err(error) => {
            while inflight > 0 {
                inflight -= 1;
                if client.recv().await.is_err() {
                    break;
                }
            }
            let _ = tokio::fs::remove_file(&part).await;
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_names_like_explorer() {
        assert_eq!(numbered("a.txt", 1), "a (1).txt");
        assert_eq!(numbered("archive.tar.gz", 2), "archive.tar (2).gz");
        assert_eq!(numbered("README", 3), "README (3)");
        assert_eq!(numbered(".env", 1), ".env (1)");
    }

    #[test]
    fn leaf_and_join_handle_both_separators() {
        assert_eq!(leaf("a/b/c.txt"), "c.txt");
        assert_eq!(leaf("a\\b\\c.txt"), "c.txt");
        assert_eq!(leaf("a/b/"), "b");
        assert_eq!(join_remote("", "x"), "x");
        assert_eq!(join_remote(".clipboard/1", "x/y"), ".clipboard/1/x/y");
    }

    #[test]
    fn renames_only_the_top_level_item() {
        let plan = vec![
            PlanEntry {
                rel: "dir".into(),
                source: String::new(),
                is_dir: true,
                size: 0,
            },
            PlanEntry {
                rel: "dir/a.txt".into(),
                source: String::new(),
                is_dir: false,
                size: 3,
            },
        ];
        let renames = HashMap::from([("dir".to_owned(), "dir (1)".to_owned())]);
        let renamed = apply_renames(&plan, &renames);
        assert_eq!(renamed[0].rel, "dir (1)");
        assert_eq!(renamed[1].rel, "dir (1)/a.txt");
        assert_eq!(top_names(&renamed), vec!["dir (1)".to_owned()]);
    }

    #[test]
    fn duplicate_leaf_names_get_unique_top_levels() {
        let mut used = Vec::new();
        assert_eq!(unique_top(&mut used, "x.txt"), "x.txt");
        assert_eq!(unique_top(&mut used, "x.txt"), "x (1).txt");
        assert_eq!(unique_top(&mut used, "x.txt"), "x (2).txt");
    }

    #[test]
    fn final_names_follow_renames() {
        let top = vec!["a".to_owned(), "b".to_owned()];
        let renames = HashMap::from([("a".to_owned(), "a (1)".to_owned())]);
        assert_eq!(final_names(&top, &renames), vec!["a (1)", "b"]);
    }

    #[test]
    fn plan_totals_count_files_and_bytes() {
        let plan = vec![
            PlanEntry {
                rel: "d".into(),
                source: String::new(),
                is_dir: true,
                size: 0,
            },
            PlanEntry {
                rel: "d/a".into(),
                source: String::new(),
                is_dir: false,
                size: 10,
            },
            PlanEntry {
                rel: "d/b".into(),
                source: String::new(),
                is_dir: false,
                size: 5,
            },
        ];
        let progress = Progress::for_plan(&plan);
        assert_eq!(progress.files_total, 2);
        assert_eq!(progress.bytes_total, 15);
    }

    #[test]
    fn cancel_token_is_shared_between_clones() {
        let cancel = Cancel::new();
        let clone = cancel.clone();
        assert!(!clone.is_cancelled());
        cancel.cancel();
        assert!(clone.is_cancelled());
        assert!(check_cancel(&clone).is_err());
    }
}
