use anyhow::{Context, Result};
use idm_core::ipc::protocol_schema::{IpcRequest, IpcResponse, NAMED_PIPE_PATH};
use std::io::{self, Read, Write};
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::ClientOptions;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DETACHED_PROCESS: u32 = 0x0000_0008;

pub fn read_native_message() -> Result<Option<IpcRequest>> {
    let mut stdin = io::stdin().lock();
    let mut len_buf = [0u8; 4];
    match stdin.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let msg_len = u32::from_le_bytes(len_buf) as usize;
    if msg_len == 0 || msg_len > 10 * 1024 * 1024 {
        anyhow::bail!("Invalid native message length: {msg_len}");
    }
    let mut payload = vec![0u8; msg_len];
    stdin.read_exact(&mut payload)?;
    let req: IpcRequest = serde_json::from_slice(&payload)?;
    Ok(Some(req))
}

pub fn write_native_message(resp: &IpcResponse) -> Result<()> {
    let bytes = serde_json::to_vec(resp)?;
    let len_bytes = (bytes.len() as u32).to_le_bytes();
    let mut stdout = io::stdout().lock();
    stdout.write_all(&len_bytes)?;
    stdout.write_all(&bytes)?;
    stdout.flush()?;
    Ok(())
}

pub async fn forward_to_named_pipe(req: &IpcRequest) -> Result<IpcResponse> {
    let client = match ClientOptions::new().open(NAMED_PIPE_PATH) {
        Ok(c) => c,
        Err(_) => {
            ensure_main_app_running()?;
            connect_with_retry().await?
        }
    };

    let (reader, mut writer) = tokio::io::split(client);
    let mut payload = serde_json::to_vec(req)?;
    payload.push(b'\n');
    writer.write_all(&payload).await?;
    writer.flush().await?;

    let mut buf_reader = BufReader::new(reader);
    let mut line = String::new();
    buf_reader
        .read_line(&mut line)
        .await
        .context("Failed to read response from named pipe")?;
    let resp: IpcResponse = serde_json::from_str(line.trim())?;
    Ok(resp)
}

async fn connect_with_retry() -> Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    for _ in 0..20 {
        if let Ok(client) = ClientOptions::new().open(NAMED_PIPE_PATH) {
            return Ok(client);
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    anyhow::bail!("Timed out waiting for IDM main app Named Pipe")
}

pub fn ensure_main_app_running() -> Result<()> {
    let current_exe = std::env::current_exe()?;
    let app_exe = current_exe.with_file_name("idm-app.exe");
    if app_exe.exists() {
        Command::new(&app_exe)
            .arg("--tray")
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
            .spawn()
            .context("Failed to auto-launch idm-app.exe")?;
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    while let Some(req) = read_native_message()? {
        let resp = match forward_to_named_pipe(&req).await {
            Ok(r) => r,
            Err(e) => IpcResponse::Error {
                message: e.to_string(),
            },
        };
        write_native_message(&resp)?;
    }
    Ok(())
}
