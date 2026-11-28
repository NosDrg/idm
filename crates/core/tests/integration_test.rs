use idm_core::engine::dynamic_segmenter::MIN_SPLIT_SIZE_BYTES;
use idm_core::engine::manager::DownloadManager;
use idm_core::ipc::named_pipe_server::NamedPipeServer;
use idm_core::ipc::protocol_schema::{IpcRequest, IpcResponse};
use idm_core::models::{
    ChecksumAlgo, ChecksumSpec, DownloadRequest, DownloadStatus,
};
use idm_core::protocol::hls_parser::{parse_m3u8, HlsPlaylist};
use idm_core::protocol::http_client::HttpClient;
use idm_core::queue::priority_queue::PriorityQueue;
use idm_core::storage::file_allocator::category_subfolder_for_filename;
use idm_core::storage::sqlite_repo::SqliteRepo;
use idm_core::traits::{Downloader, IpcTransport};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

async fn spawn_range_test_server(payload: Arc<Vec<u8>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let data = Arc::clone(&payload);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let req_str = String::from_utf8_lossy(&buf[..n]);
                let total = data.len();
                let mut range_start = 0usize;
                let mut range_end = total.saturating_sub(1);
                let mut is_range = false;

                for line in req_str.lines() {
                    let lower = line.to_ascii_lowercase();
                    if let Some(val) = lower.strip_prefix("range: bytes=") {
                        is_range = true;
                        if let Some((s, e)) = val.trim().split_once('-') {
                            range_start = s.parse::<usize>().unwrap_or(0);
                            if !e.is_empty() {
                                range_end = e.parse::<usize>().unwrap_or(range_end).min(total - 1);
                            }
                        }
                    }
                }

                let slice = &data[range_start..=range_end];
                let header = if is_range {
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nConnection: close\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nETag: \"v1\"\r\n\r\n",
                        range_start,
                        range_end,
                        total,
                        slice.len()
                    )
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nETag: \"v1\"\r\n\r\n",
                        total
                    )
                };
                let _ = stream.write_all(header.as_bytes()).await;
                let _ = stream.write_all(slice).await;
                let _ = stream.flush().await;
            });
        }
    });

    format!("http://{addr}/test_payload.bin")
}

#[tokio::test]
async fn test_multi_segment_download_with_work_stealing_and_sha256() {
    let size = (MIN_SPLIT_SIZE_BYTES as usize) * 6;
    let payload: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
    let expected_sha256 = hex::encode(Sha256::digest(&payload));

    let url = spawn_range_test_server(Arc::new(payload.clone())).await;
    let temp_dir = std::env::temp_dir().join(format!("idm_test_{}", Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir).expect("mkdir");

    let db_path = temp_dir.join("state.db");
    let repo = Arc::new(SqliteRepo::open(&db_path).expect("sqlite"));
    let http = Arc::new(HttpClient::new().expect("http"));
    let manager: Arc<dyn Downloader> = Arc::new(DownloadManager::new(repo, http));

    let id = manager
        .enqueue(DownloadRequest {
            url,
            headers: HashMap::new(),
            target_dir: temp_dir.clone(),
            filename: Some("verified.bin".into()),
            max_connections: 4,
            checksum: Some(ChecksumSpec {
                algo: ChecksumAlgo::Sha256,
                expected_hex: expected_sha256,
            }),
            priority: 10,
        })
        .await
        .expect("enqueue");

    for _ in 0..80 {
        let snap = manager.snapshot(id).await.expect("snap");
        if snap.status == DownloadStatus::Completed {
            break;
        }
        assert_ne!(snap.status, DownloadStatus::Failed, "download failed");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let final_snap = manager.snapshot(id).await.expect("final_snap");
    assert_eq!(final_snap.status, DownloadStatus::Completed);
    assert_eq!(final_snap.downloaded_bytes, size as u64);

    let disk_bytes = std::fs::read(temp_dir.join("verified.bin")).expect("read output");
    assert_eq!(disk_bytes, payload);

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn test_ipc_dispatch_and_priority_queue_ordering() {
    let mut pq = PriorityQueue::new();
    let low = Uuid::new_v4();
    let high = Uuid::new_v4();
    pq.push(low, 1);
    pq.push(high, 10);
    assert_eq!(pq.pop(), Some(high));
    assert_eq!(pq.pop(), Some(low));

    let temp_dir = std::env::temp_dir().join(format!("idm_ipc_test_{}", Uuid::new_v4()));
    let repo = Arc::new(SqliteRepo::open(&temp_dir.join("ipc.db")).expect("db"));
    let http = Arc::new(HttpClient::new().expect("http"));
    let manager: Arc<dyn Downloader> = Arc::new(DownloadManager::new(repo, http));
    let ipc = NamedPipeServer::new(r"\\.\pipe\idm_test_pipe", manager);

    let pong = ipc.dispatch(IpcRequest::Ping).await;
    assert!(matches!(pong, IpcResponse::Pong));

    assert_eq!(category_subfolder_for_filename("archive.zip"), "Compressed");
    assert_eq!(category_subfolder_for_filename("installer.msi"), "Programs");
    assert_eq!(category_subfolder_for_filename("report.pdf"), "Documents");
    assert_eq!(category_subfolder_for_filename("movie.mp4"), "Video");
    assert_eq!(category_subfolder_for_filename("song.flac"), "Music");
    assert_eq!(category_subfolder_for_filename("unknown.bin"), "General");

    let m3u8 = "#EXTM3U\n#EXTINF:4.0,\nseg1.ts\n#EXTINF:4.0,\nseg2.ts\n";
    let parsed = parse_m3u8("https://cdn.example.com/live/index.m3u8", m3u8).expect("m3u8");
    match parsed {
        HlsPlaylist::Media(pl) => {
            assert_eq!(pl.segments.len(), 2);
            assert_eq!(pl.segments[0].uri, "https://cdn.example.com/live/seg1.ts");
        }
        _ => panic!("expected media playlist"),
    }

    let _ = std::fs::remove_dir_all(&temp_dir);
}
