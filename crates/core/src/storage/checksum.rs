use crate::error::{CoreError, Result};
use crate::models::{ChecksumAlgo, ChecksumSpec};
use md5::Md5;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

const HASH_BUF_SIZE: usize = 512 * 1024;

pub async fn verify_file_checksum(path: &Path, spec: &ChecksumSpec) -> Result<()> {
    let target = path.to_path_buf();
    let spec_clone = spec.clone();
    tokio::task::spawn_blocking(move || verify_blocking(&target, &spec_clone))
        .await
        .map_err(std::io::Error::other)?
}

fn verify_blocking(path: &Path, spec: &ChecksumSpec) -> Result<()> {
    let mut file = std::fs::File::open(path)?;
    let mut buf = vec![0u8; HASH_BUF_SIZE];

    let actual_hex = match spec.algo {
        ChecksumAlgo::Sha256 => {
            let mut hasher = Sha256::new();
            loop {
                let n = file.read(&mut buf)?;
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
                let n = file.read(&mut buf)?;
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
