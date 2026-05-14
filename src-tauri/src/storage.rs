use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Memo {
    pub id: String,
    pub text: String,
    pub raw_transcript: String,
    /// Filename only, under `audio/`
    pub audio_file: Option<String>,
    /// `YYYY-MM-DD` or null
    pub deadline: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub deleted_at: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct MemoStore {
    pub memos: Vec<Memo>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    /// When set, memos + audio live here (e.g. Box sync folder)
    pub custom_data_dir: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            custom_data_dir: None,
        }
    }
}

pub fn config_file_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("KashikoMemo")
        .join("config.json")
}

pub fn resolved_data_dir(config: &AppConfig) -> PathBuf {
    if let Some(ref p) = config.custom_data_dir {
        PathBuf::from(p)
    } else {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("KashikoMemo")
            .join("data")
    }
}

pub fn ensure_dir(p: &Path) -> Result<(), String> {
    fs::create_dir_all(p).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn load_config() -> AppConfig {
    let path = config_file_path();
    if let Ok(bytes) = fs::read(&path) {
        if let Ok(c) = serde_json::from_slice::<AppConfig>(&bytes) {
            return c;
        }
    }
    AppConfig::default()
}

pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    let path = config_file_path();
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(path, json).map_err(|e| e.to_string())?;
    Ok(())
}

fn store_path(data_dir: &Path) -> PathBuf {
    data_dir.join("memos.json")
}

pub fn load_store(data_dir: &Path) -> Result<MemoStore, String> {
    let path = store_path(data_dir);
    if !path.exists() {
        return Ok(MemoStore::default());
    }
    let bytes = fs::read(&path).map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

pub fn save_store(data_dir: &Path, store: &MemoStore) -> Result<(), String> {
    ensure_dir(data_dir)?;
    let path = store_path(data_dir);
    let json = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
    fs::write(path, json).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn audio_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("audio")
}

/// Permanently removes trashed memos older than 30 days (by `deletedAt`).
pub fn purge_expired_trash(data_dir: &Path) -> Result<(), String> {
    let mut store = load_store(data_dir)?;
    let cutoff = Utc::now() - Duration::days(30);
    let audio_base = audio_dir(data_dir);
    let before = store.memos.len();

    store.memos.retain(|m| {
        if let Some(del) = &m.deleted_at {
            if let Ok(dt) = DateTime::parse_from_rfc3339(del) {
                if dt.with_timezone(&Utc) < cutoff {
                    if let Some(f) = &m.audio_file {
                        let _ = fs::remove_file(audio_base.join(f));
                    }
                    return false;
                }
            }
        }
        true
    });

    if store.memos.len() != before {
        save_store(data_dir, &store)?;
    }
    Ok(())
}

pub fn next_updated_at() -> String {
    Utc::now().to_rfc3339()
}
