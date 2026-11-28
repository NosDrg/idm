use crate::error::{CoreError, Result};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use tokio::fs::File;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
static CUSTOM_FFMPEG_PATH: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();

pub fn set_custom_ffmpeg_path(path: Option<PathBuf>) {
    let lock = CUSTOM_FFMPEG_PATH.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = lock.write() {
        *guard = path.filter(|p| !p.as_os_str().is_empty());
    }
}

pub fn get_custom_ffmpeg_path() -> Option<PathBuf> {
    CUSTOM_FFMPEG_PATH
        .get()
        .and_then(|l| l.read().ok())
        .and_then(|g| g.clone())
}

pub fn resolve_ffmpeg_binary(custom_override: Option<&Path>) -> Result<PathBuf> {
    if let Some(custom) = custom_override.filter(|p| !p.as_os_str().is_empty()) {
        if custom.is_file() {
            return Ok(custom.to_path_buf());
        }
    }
    if let Some(global_custom) = get_custom_ffmpeg_path() {
        if global_custom.is_file() {
            return Ok(global_custom);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let sibling = exe.with_file_name("ffmpeg.exe");
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("ffmpeg.exe");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(CoreError::MuxingFailed(
        "FFmpeg not found. Place ffmpeg.exe next to idm-app.exe, configure its path in Settings, or add it to system PATH.".into(),
    ))
}

pub fn build_ts_concat_args(concat_list: &Path, output_mp4: &Path) -> Vec<String> {
    vec![
        "-y".into(),
        "-f".into(),
        "concat".into(),
        "-safe".into(),
        "0".into(),
        "-i".into(),
        concat_list.to_string_lossy().to_string(),
        "-c".into(),
        "copy".into(),
        "-bsf:a".into(),
        "aac_adtstoasc".into(),
        "-movflags".into(),
        "+faststart".into(),
        output_mp4.to_string_lossy().to_string(),
    ]
}

pub fn build_stream_remux_args(
    video_input: &Path,
    audio_input: Option<&Path>,
    output_mp4: &Path,
) -> Vec<String> {
    let mut args = vec![
        "-y".into(),
        "-i".into(),
        video_input.to_string_lossy().to_string(),
    ];
    if let Some(audio) = audio_input {
        args.push("-i".into());
        args.push(audio.to_string_lossy().to_string());
    }
    args.extend([
        "-c".into(),
        "copy".into(),
        "-movflags".into(),
        "+faststart".into(),
        output_mp4.to_string_lossy().to_string(),
    ]);
    args
}

pub async fn write_concat_manifest(list_path: &Path, segment_files: &[PathBuf]) -> Result<()> {
    let mut content = String::new();
    for seg in segment_files {
        let normalized = seg.to_string_lossy().replace('\\', "/").replace('\'', "'\\''");
        content.push_str(&format!("file '{normalized}'\n"));
    }
    tokio::fs::write(list_path, content.as_bytes()).await?;
    Ok(())
}

pub async fn concatenate_binary_files(
    init_file: Option<&Path>,
    chunks: &[PathBuf],
    dest: &Path,
) -> Result<()> {
    let mut out = File::create(dest).await?;
    if let Some(init) = init_file {
        let bytes = tokio::fs::read(init).await?;
        out.write_all(&bytes).await?;
    }
    for chunk in chunks {
        let bytes = tokio::fs::read(chunk).await?;
        out.write_all(&bytes).await?;
    }
    out.flush().await?;
    Ok(())
}

pub async fn run_ffmpeg_hidden(ffmpeg_exe: &Path, args: &[String]) -> Result<()> {
    let output = Command::new(ffmpeg_exe)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .await
        .map_err(|e| CoreError::MuxingFailed(format!("Failed to launch FFmpeg: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail: String = stderr
            .lines()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" | ");
        return Err(CoreError::MuxingFailed(format!(
            "FFmpeg exited with {}: {}",
            output.status, tail
        )));
    }
    Ok(())
}
