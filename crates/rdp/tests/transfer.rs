#![cfg(feature = "host")]

use std::path::{Path, PathBuf};

use rdp::{
    capture::CaptureConfig,
    client::FileClient,
    host::{serve, HostConfig},
    protocol::{FileRequest, FileResponse},
    transfer::{self, Cancel, Conflict, Progress},
};
use tokio::net::TcpListener;

const PASSWORD: &str = "transfer-pass";

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("taromesh-transfer-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

async fn start_host(name: &str) -> (std::net::SocketAddr, PathBuf) {
    let shared = scratch(name).join("shared");
    std::fs::create_dir_all(&shared).expect("shared dir");
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let config = HostConfig::new(
        PASSWORD,
        &shared,
        CaptureConfig {
            fps: 1,
            quality: 40,
            max_width: 160,
            codec: rdp::CodecId::Jpeg,
            ..Default::default()
        },
    );
    tokio::spawn(async move {
        let _ = serve(listener, config).await;
    });
    (addr, shared)
}

/// Deterministic bytes so content comparisons are meaningful.
fn pattern(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

/// A folder with a multi-chunk file, an empty file, a nested file and a file
fn make_tree(base: &Path) -> PathBuf {
    let tree = base.join("source-tree");
    std::fs::create_dir_all(tree.join("nested/deeper")).expect("tree dirs");
    std::fs::write(tree.join("big.bin"), pattern(5 * 1024 * 1024 + 123, 7)).expect("big");
    std::fs::write(tree.join("empty.txt"), b"").expect("empty");
    std::fs::write(tree.join("nested/note.txt"), b"hello nested").expect("note");
    std::fs::write(
        tree.join("nested/deeper/exact.bin"),
        pattern(2 * 1024 * 1024, 9),
    )
    .expect("exact");
    tree
}

#[tokio::test]
async fn upload_then_download_roundtrips_a_tree() -> anyhow::Result<()> {
    let (addr, shared) = start_host("roundtrip").await;
    let base = scratch("roundtrip-local");
    let source = make_tree(&base);
    let cancel = Cancel::new();

    let mut client = FileClient::connect(addr, PASSWORD).await?;
    let plan = transfer::scan_local(std::slice::from_ref(&source))?;
    let summary = transfer::upload(
        &mut client,
        &plan,
        ".clipboard/42",
        Conflict::Overwrite,
        &cancel,
        &mut |_: &Progress| {},
    )
    .await?;
    assert_eq!(summary.files, 4);
    assert_eq!(summary.names, vec!["source-tree".to_owned()]);
    assert_eq!(
        summary.bytes,
        (5 * 1024 * 1024 + 123) + 12 + 2 * 1024 * 1024
    );

    let host_root = shared.join(".clipboard/42/source-tree");
    assert_eq!(
        std::fs::read(host_root.join("big.bin"))?,
        std::fs::read(source.join("big.bin"))?
    );
    assert_eq!(std::fs::metadata(host_root.join("empty.txt"))?.len(), 0);
    assert!(
        !host_root.join("big.bin.taromesh-part").exists(),
        "completed files must not keep the part suffix"
    );

    // Uploading the same tree again keeps both copies.
    let summary = transfer::upload(
        &mut client,
        &plan,
        ".clipboard/42",
        Conflict::Rename,
        &cancel,
        &mut |_: &Progress| {},
    )
    .await?;
    assert_eq!(summary.names, vec!["source-tree (1)".to_owned()]);
    assert!(shared
        .join(".clipboard/42/source-tree (1)/big.bin")
        .exists());

    let mut download_client = FileClient::connect(addr, PASSWORD).await?;
    let remote = vec![".clipboard/42/source-tree".to_owned()];
    let plan = transfer::scan_remote(&mut download_client, &remote, &cancel).await?;
    let dest = base.join("downloaded");
    let summary = transfer::download(
        &mut download_client,
        &plan,
        &dest,
        Conflict::Rename,
        &cancel,
        &mut |_: &Progress| {},
    )
    .await?;
    assert_eq!(summary.files, 4);
    assert_eq!(summary.names, vec!["source-tree".to_owned()]);
    assert_eq!(
        std::fs::read(dest.join("source-tree/big.bin"))?,
        std::fs::read(source.join("big.bin"))?
    );
    assert_eq!(
        std::fs::read(dest.join("source-tree/nested/deeper/exact.bin"))?,
        std::fs::read(source.join("nested/deeper/exact.bin"))?
    );
    assert_eq!(
        std::fs::metadata(dest.join("source-tree/empty.txt"))?.len(),
        0
    );

    // A second download with Rename must not replace the first copy.
    let plan = transfer::scan_remote(&mut download_client, &remote, &cancel).await?;
    let summary = transfer::download(
        &mut download_client,
        &plan,
        &dest,
        Conflict::Rename,
        &cancel,
        &mut |_: &Progress| {},
    )
    .await?;
    assert_eq!(summary.names, vec!["source-tree (1)".to_owned()]);
    assert!(dest.join("source-tree (1)/nested/note.txt").exists());
    Ok(())
}

#[tokio::test]
async fn cancel_mid_transfer_removes_the_partial_file() -> anyhow::Result<()> {
    let (addr, shared) = start_host("cancel").await;
    let base = scratch("cancel-local");
    let big = base.join("huge.bin");
    std::fs::write(&big, pattern(24 * 1024 * 1024, 3))?;

    let mut client = FileClient::connect(addr, PASSWORD).await?;
    let plan = transfer::scan_local(std::slice::from_ref(&big))?;
    let cancel = Cancel::new();
    let trigger = cancel.clone();
    let result = transfer::upload(
        &mut client,
        &plan,
        "incoming",
        Conflict::Overwrite,
        &cancel,
        &mut |progress: &Progress| {
            if progress.bytes_done > 0 {
                trigger.cancel();
            }
        },
    )
    .await;
    let error = result.expect_err("a cancelled upload must fail");
    assert!(error.to_string().contains(transfer::CANCELLED), "{error}");
    assert!(!shared.join("incoming/huge.bin").exists());
    assert!(
        !shared.join("incoming/huge.bin.taromesh-part").exists(),
        "the partial file must be removed"
    );

    // The connection is still in step after the cancel.
    let response = client
        .request(FileRequest::List {
            path: "incoming".into(),
        })
        .await?;
    assert!(matches!(response, FileResponse::Listing { .. }));
    Ok(())
}

#[tokio::test]
async fn download_of_a_missing_remote_file_reports_an_error() -> anyhow::Result<()> {
    let (addr, _shared) = start_host("missing").await;
    let mut client = FileClient::connect(addr, PASSWORD).await?;
    let cancel = Cancel::new();
    let result = transfer::scan_remote(&mut client, &["nope/absent.bin".to_owned()], &cancel).await;
    assert!(result.is_err());
    Ok(())
}
