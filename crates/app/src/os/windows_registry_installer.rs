use anyhow::{Context, Result};
use idm_core::ipc::protocol_schema::NATIVE_HOST_NAME;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

const CHROME_NM_KEY: &str = r"Software\Google\Chrome\NativeMessagingHosts";
const EDGE_NM_KEY: &str = r"Software\Microsoft\Edge\NativeMessagingHosts";
const WINDOWS_RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "IdmApp";
pub const DEFAULT_EXTENSION_ID: &str = "lakjkaofjacajfejicacfdfpdfgklhaa";
pub const DEFAULT_ALLOWED_ORIGIN: &str = "chrome-extension://lakjkaofjacajfejicacfdfpdfgklhaa/";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativeMessagingManifest {
    pub name: String,
    pub description: String,
    pub path: String,
    #[serde(rename = "type")]
    pub host_type: String,
    pub allowed_origins: Vec<String>,
}

pub const NATIVE_HOST_BINARY_NAME: &str = "idm-native-host.exe";

pub fn ensure_native_host_registered(host_exe_path: &Path, extension_ids: &[&str]) -> Result<()> {
    let resolved_exe = if host_exe_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.eq_ignore_ascii_case("native-host.exe"))
        .unwrap_or(false)
    {
        host_exe_path.with_file_name(NATIVE_HOST_BINARY_NAME)
    } else {
        host_exe_path.to_path_buf()
    };
    let manifest_dir = resolved_exe.parent().unwrap_or_else(|| Path::new("."));
    let manifest_path = manifest_dir.join(format!("{NATIVE_HOST_NAME}.json"));

    let mut origins = read_existing_origins(&manifest_path);
    push_unique_origin(&mut origins, DEFAULT_ALLOWED_ORIGIN);

    for id in extension_ids {
        if let Some(norm) = normalize_origin(id) {
            push_unique_origin(&mut origins, &norm);
        }
    }

    let manifest = NativeMessagingManifest {
        name: NATIVE_HOST_NAME.to_string(),
        description: "IDM Native Messaging Host Bridge".to_string(),
        path: resolved_exe.to_string_lossy().to_string(),
        host_type: "stdio".to_string(),
        allowed_origins: origins,
    };

    let json_bytes = serde_json::to_vec_pretty(&manifest)?;
    fs::write(&manifest_path, json_bytes).context("Failed to write native host manifest JSON")?;

    let manifest_path_str = manifest_path.to_string_lossy().to_string();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);

    for base_key in [CHROME_NM_KEY, EDGE_NM_KEY] {
        let subkey_path = format!(r"{base_key}\{NATIVE_HOST_NAME}");
        let (key, _) = hkcu
            .create_subkey(&subkey_path)
            .with_context(|| format!("Failed to create HKCU\\{subkey_path}"))?;
        key.set_value("", &manifest_path_str)?;
    }

    Ok(())
}

fn read_existing_origins(manifest_path: &Path) -> Vec<String> {
    let Ok(bytes) = fs::read(manifest_path) else {
        return Vec::new();
    };
    let Ok(existing) = serde_json::from_slice::<NativeMessagingManifest>(&bytes) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for raw in existing.allowed_origins {
        if let Some(norm) = normalize_origin(&raw) {
            push_unique_origin(&mut out, &norm);
        }
    }
    out
}

fn normalize_origin(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "*" || trimmed == "chrome-extension://*" {
        return None;
    }
    if trimmed.starts_with("chrome-extension://") {
        Some(format!("{trimmed}/"))
    } else {
        Some(format!("chrome-extension://{trimmed}/"))
    }
}

fn push_unique_origin(list: &mut Vec<String>, origin: &str) {
    if !list.iter().any(|existing| existing.eq_ignore_ascii_case(origin)) {
        list.push(origin.to_string());
    }
}

pub fn set_start_with_windows(enabled: bool) -> Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (run_key, _) = hkcu
        .create_subkey(WINDOWS_RUN_KEY)
        .context("Failed to open HKCU\\...\\Run")?;
    if enabled {
        let exe = std::env::current_exe().context("Failed to resolve current_exe")?;
        let cmd = format!("\"{}\" --tray", exe.to_string_lossy());
        run_key.set_value(RUN_VALUE_NAME, &cmd)?;
    } else {
        let _ = run_key.delete_value(RUN_VALUE_NAME);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_manifest_points_to_idm_native_host_exe() {
        let release_exe = std::env::current_dir()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("target")
            .join("release")
            .join("native-host.exe");
        ensure_native_host_registered(&release_exe, &[DEFAULT_EXTENSION_ID]).unwrap();
        let manifest_path = release_exe.with_file_name("com.idm.native_host.json");
        let raw = fs::read_to_string(&manifest_path).unwrap();
        let parsed: NativeMessagingManifest = serde_json::from_str(&raw).unwrap();
        assert!(parsed.path.ends_with("idm-native-host.exe"));
    }
}
