//! Exercise the production video writer against bounded real HTTP response streams.

#[allow(dead_code)]
#[path = "../../src/rust_host_attachments.rs"]
mod attachments;
#[allow(dead_code)]
#[path = "../../src/rust_host_file_store.rs"]
mod file_store;
#[allow(dead_code)]
#[path = "../../src/rust_host_image_access.rs"]
mod image_access;
#[allow(dead_code)]
#[path = "../../src/rust_host_image_codec.rs"]
mod image_codec;
#[allow(dead_code)]
#[path = "../../src/rust_host_image_normalization.rs"]
mod image_normalization;
#[allow(dead_code)]
#[path = "../../src/rust_host_image_offload.rs"]
mod image_offload;
#[allow(dead_code)]
#[path = "../../src/rust_host_model_failure.rs"]
mod model_failure;
#[allow(dead_code)]
#[path = "../../src/rust_host_request_image.rs"]
mod request_image;

use attachments::{MediaReference, PreparedVideo};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{fs, path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{oneshot, watch},
    task::JoinHandle,
    time::timeout,
};

async fn response(
    media_type: Option<&str>,
    chunks: Vec<Vec<u8>>,
    hold: bool,
) -> (reqwest::Response, oneshot::Sender<()>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let header = media_type
        .map(|mime| format!("Content-Type: {mime}\r\n"))
        .unwrap_or_default();
    let (release, wait) = oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            socket.read_exact(&mut byte).await.unwrap();
            request.push(byte[0]);
        }
        socket.write_all(format!("HTTP/1.1 200 OK\r\n{header}Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        for chunk in chunks {
            if chunk.is_empty() {
                continue;
            }
            if socket
                .write_all(format!("{:x}\r\n", chunk.len()).as_bytes())
                .await
                .is_err()
                || socket.write_all(&chunk).await.is_err()
                || socket.write_all(b"\r\n").await.is_err()
            {
                return;
            }
        }
        if hold {
            let _ = wait.await;
        }
        let _ = socket.write_all(b"0\r\n\r\n").await;
    });
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!(
            "http://{address}/private-provider-path?secret=not-for-metadata"
        ))
        .send()
        .await
        .unwrap();
    (response, release, server)
}

async fn prepared(
    profile: &Path,
    mime: &str,
    chunks: Vec<Vec<u8>>,
    limit: usize,
) -> Result<PreparedVideo, attachments::Error> {
    let (response, release, server) = response(Some(mime), chunks, false).await;
    let (_cancel, watch) = watch::channel(false);
    let result = PreparedVideo::receive(profile, response, limit, &watch).await;
    drop(release);
    server.await.unwrap();
    result
}

fn no_temporary_files(profile: &Path) {
    fn walk(path: &Path) {
        if !path.exists() {
            return;
        }
        for entry in fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path());
            } else {
                assert!(!entry.file_name().to_string_lossy().starts_with(".video-"));
            }
        }
    }
    walk(profile);
    let temporary = profile.join("attachments/v1/tmp");
    if temporary.exists() {
        assert_eq!(fs::read_dir(temporary).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn streamed_video_preserves_exact_bytes_safe_metadata_dedup_and_reopen() {
    for (mime, name) in [
        ("video/mp4; charset=binary", "generated-video.mp4"),
        ("video/webm", "generated-video.webm"),
    ] {
        let profile = tempfile::tempdir().unwrap();
        // Canonical video admission does not decode or inspect container magic.
        let bytes = [0, 255, 17];
        let hash = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let video = prepared(
            profile.path(),
            mime,
            vec![vec![0], vec![255, 17]],
            bytes.len(),
        )
        .await
        .unwrap();
        let reference = video.reference();
        assert_eq!(
            reference,
            json!({"attachmentId":format!("sha256:{hash}"),"mediaType":mime.split(';').next().unwrap(),"bytes":3,"name":name})
        );
        assert!(!reference.to_string().contains("secret"));
        assert!(!profile.path().join("attachments/v1/files").exists());
        video.publish().unwrap();
        prepared(profile.path(), mime, vec![bytes.to_vec()], bytes.len())
            .await
            .unwrap()
            .publish()
            .unwrap();
        let object = profile
            .path()
            .join(format!("attachments/v1/file-objects/{}/{hash}", &hash[..2]));
        let alias = profile
            .path()
            .join(format!("attachments/v1/files/{}/{hash}/{name}", &hash[..2]));
        assert_eq!(fs::read(&object).unwrap(), bytes);
        assert_eq!(fs::read(&alias).unwrap(), bytes);
        let files =
            hydra_desktop_rust::files::WorkspaceFiles::open(profile.path().to_owned()).unwrap();
        assert_eq!(files.snapshot(&object, 3).unwrap().unwrap().bytes, bytes);
        assert_eq!(files.snapshot(&alias, 3).unwrap().unwrap().bytes, bytes);
        let reopened =
            MediaReference::from_value(&serde_json::from_str(&reference.to_string()).unwrap())
                .unwrap();
        assert_eq!(
            reopened.base64(profile.path()).unwrap(),
            STANDARD.encode(bytes)
        );
        no_temporary_files(profile.path());
    }
}

#[tokio::test]
async fn streamed_video_rejects_wrong_type_empty_and_one_byte_over_configured_limit() {
    for (mime, chunks, limit, code) in [
        (Some("application/json"), vec![vec![1]], 3, "INVALID_VIDEO"),
        (Some("Video/MP4"), vec![vec![1]], 3, "INVALID_VIDEO"),
        (None, vec![vec![1]], 3, "INVALID_VIDEO"),
        (Some("video/mp4"), vec![], 3, "INVALID_VIDEO"),
        (
            Some("video/webm"),
            vec![vec![1, 2], vec![3, 4]],
            3,
            "VIDEO_TOO_LARGE",
        ),
        (Some("video/webm"), vec![vec![1]], 0, "INVALID_VIDEO_LIMIT"),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let (response, release, server) = response(mime, chunks, false).await;
        let (_cancel, watch) = watch::channel(false);
        let error = PreparedVideo::receive(profile.path(), response, limit, &watch)
            .await
            .err()
            .unwrap();
        assert_eq!(error.0, code);
        assert!(!error.to_string().contains("secret"));
        drop(release);
        server.await.unwrap();
        assert!(!profile.path().join("attachments/v1/files").exists());
        no_temporary_files(profile.path());
    }
}

#[tokio::test]
async fn cancelled_pending_video_releases_http_and_private_spool_without_publication() {
    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().to_owned();
    let (response, release, server) = response(Some("video/mp4"), vec![vec![1]], true).await;
    let (cancel, watch) = watch::channel(false);
    let receive =
        tokio::spawn(async move { PreparedVideo::receive(&path, response, 3, &watch).await });
    timeout(Duration::from_secs(10), async {
        while !profile.path().join("attachments/v1/tmp").is_dir() {
            assert!(!receive.is_finished());
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    cancel.send(true).unwrap();
    let error = timeout(Duration::from_secs(10), receive)
        .await
        .unwrap()
        .unwrap()
        .err()
        .unwrap();
    assert_eq!(error.0, "CANCELLED");
    drop(release);
    server.await.unwrap();
    no_temporary_files(profile.path());
    assert!(!profile.path().join("attachments/v1/files").exists());
}

#[tokio::test]
async fn video_publication_refuses_existing_hard_links_without_changing_external_bytes() {
    for target in ["file-objects", "files"] {
        let profile = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let bytes = [1, 2, 3];
        let hash = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let external = outside.path().join("untouched.bin");
        fs::write(&external, bytes).unwrap();
        let mut path = profile
            .path()
            .join(format!("attachments/v1/{target}/{}/{hash}", &hash[..2]));
        if target == "files" {
            path = path.join("generated-video.mp4");
        }
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::hard_link(&external, &path).unwrap();
        let video = prepared(profile.path(), "video/mp4", vec![bytes.to_vec()], 3)
            .await
            .unwrap();
        let reference = video.reference();
        assert_eq!(video.publish().unwrap_err().0, "ATTACHMENT_CORRUPT");
        assert!(MediaReference::from_value(&reference)
            .unwrap()
            .base64(profile.path())
            .is_err());
        assert_eq!(fs::read(&external).unwrap(), bytes);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        no_temporary_files(profile.path());
    }
}

#[tokio::test]
async fn corrupt_existing_video_is_not_overwritten_or_admitted() {
    let profile = tempfile::tempdir().unwrap();
    let bytes = [1, 2, 3];
    let hash = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let object = profile
        .path()
        .join(format!("attachments/v1/file-objects/{}/{hash}", &hash[..2]));
    fs::create_dir_all(object.parent().unwrap()).unwrap();
    fs::write(&object, b"bad").unwrap();
    let video = prepared(profile.path(), "video/mp4", vec![bytes.to_vec()], 3)
        .await
        .unwrap();
    assert_eq!(video.publish().unwrap_err().0, "ATTACHMENT_CORRUPT");
    assert_eq!(fs::read(object).unwrap(), b"bad");
    assert!(!profile.path().join("attachments/v1/files").exists());
    no_temporary_files(profile.path());
}

#[cfg(unix)]
#[tokio::test]
async fn video_staging_refuses_symlinked_attachment_roots() {
    let profile = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), profile.path().join("attachments")).unwrap();
    let error = prepared(profile.path(), "video/mp4", vec![vec![1]], 1)
        .await
        .err()
        .unwrap();
    assert_eq!(error.0, "ATTACHMENT_WRITE_FAILED");
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
}
