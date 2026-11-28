use crate::error::{CoreError, Result};
use crate::models::{ChecksumAlgo, ChecksumSpec};
use md5::Md5;
use sha2::{Digest, Sha256};
use std::path::Path;
use tokio::fs::File;
use tokio::io::AsyncReadExt;

pub async fn verify_file_checksum(path: &Path, spec: &ChecksumSpec) -> Result<()> {
    let mut file = File::open(path).await?;
    let mut buf = vec![0u8; 64 * 1024];

    let actual_hex = match spec.algo {
        ChecksumAlgo::Sha256 => {
            let mut hasher = Sha256::new();
            loop {
                let n = file.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            hex::encode(hasher.finalize())
        }
        ChecksumAlgo::Md5 => {
            let mut hasher = Md5::new();
            loop {
                let n = file.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            hex::encode(hasher.finalize())
        }
    };

    if !actual_hex.eq_ignore_ascii_case(spec.expected_hex.trim()) {
        return Err(CoreError::ChecksumMismatch {
            expected: spec.expected_hex.clone(),
            actual: actual_hex,
        });
    }
    Ok(())
}
