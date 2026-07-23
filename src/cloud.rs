//! Cloud backup/restore against the same MongoDB REST backend the RN app used.
//! Endpoints (base URL from `setting.json`):
//!   POST /api/notes/           { uuid, agent, content, device }
//!   GET  /api/notes/           -> [ { uuid, device, updt }, ... ]
//!   GET  /api/notes/{uuid}     -> { content }   (content = JSON array of BackupRow)

use std::time::Duration;

use crate::models::{BackupContent, BackupMeta, BackupRow};

fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_else(|_| reqwest::blocking::Client::new())
}

/// A device identifier roughly analogous to `${buildId}(${uniqueId})`.
pub fn device_id() -> String {
    let host = whoami::fallible::hostname().unwrap_or_else(|_| "unknown-host".to_string());
    format!("{}({})", whoami::distro(), host)
}

/// A user-agent-ish string.
pub fn user_agent() -> String {
    format!(
        "MyNote-Rust/{} ({})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS
    )
}

/// Back up all rows to the cloud.
pub fn backup(base_url: &str, rows: &[BackupRow]) -> Result<(), String> {
    let uuid = uuid::Uuid::new_v4().to_string();
    let content = serde_json::to_string(rows).map_err(|e| e.to_string())?;

    let body = serde_json::json!({
        "uuid": uuid,
        "agent": user_agent(),
        "content": content,
        "device": device_id(),
    });

    let url = format!("{}/api/notes/", base_url.trim_end_matches('/'));
    let resp = client()
        .post(url)
        .json(&body)
        .send()
        .map_err(|e| e.to_string())?;

    if resp.status().is_success() {
        Ok(())
    } else {
        Err(format!("HTTP {}", resp.status()))
    }
}

/// List available backups, newest first.
pub fn list_backups(base_url: &str) -> Result<Vec<BackupMeta>, String> {
    let url = format!("{}/api/notes/", base_url.trim_end_matches('/'));
    let resp = client().get(url).send().map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let mut list: Vec<BackupMeta> = resp.json().map_err(|e| e.to_string())?;
    list.sort_by(|a, b| b.updt.cmp(&a.updt));
    Ok(list)
}

/// Fetch and parse a single backup's rows.
pub fn get_backup(base_url: &str, uuid: &str) -> Result<Vec<BackupRow>, String> {
    let url = format!("{}/api/notes/{}", base_url.trim_end_matches('/'), uuid);
    let resp = client().get(url).send().map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let wrapper: BackupContent = resp.json().map_err(|e| e.to_string())?;
    let rows: Vec<BackupRow> = serde_json::from_str(&wrapper.content).map_err(|e| e.to_string())?;
    Ok(rows)
}
