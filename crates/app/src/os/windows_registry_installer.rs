use anyhow::{Context, Result};
use idm_core::ipc::protocol_schema::NATIVE_HOST_NAME;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

const CHROME_NM_KEY: &str = r"Software\Google\Chrome\NativeMessagingHosts";
const EDGE_NM_KEY: &str = r"Software\Microsoft\Edge\NativeMessagingHosts";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativeMessagingManifest {
    pub name: String,
    pub description: String,
    pub path: String,
    #[serde(rename = "type")]
    pub host_type: String,
    pub allowed_origins: Vec<String>,
}

pub fn ensure_native_host_registered(host_exe_path: &Path, extension_ids: &[&str]) -> Result<()> {
    let origins: Vec<String> = extension_ids
        .iter()
        .map(|id| {
            let trimmed = id.trim().trim_end_matches('/');
            if trimmed.starts_with("chrome-extension://") {
                format!("{trimmed}/")
            } else {
                format!("chrome-extension://{trimmed}/")
            }
        })
        .collect();

    let manifest = NativeMessagingManifest {
        name: NATIVE_HOST_NAME.to_string(),
        description: "IDM Native Messaging Host Bridge".to_string(),
        path: host_exe_path.to_string_lossy().to_string(),
        host_type: "stdio".to_string(),
        allowed_origins: origins,
    };

    let manifest_dir = host_exe_path
        .parent()
        .unwrap_or_else(|| Path::new("."));
    let manifest_path = manifest_dir.join(format!("{NATIVE_HOST_NAME}.json"));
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
