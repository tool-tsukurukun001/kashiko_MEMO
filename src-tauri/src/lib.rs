mod storage;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod vosk_stt;

use base64::{engine::general_purpose::STANDARD as B64_STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use storage::{
    audio_dir, ensure_dir, load_config, load_store, next_updated_at, purge_expired_trash,
    resolved_data_dir, save_config, save_store, Memo,
};
use tauri::menu::{Menu, MenuItem};
use tauri::{Emitter, Manager};
use uuid::Uuid;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DataDirInfo {
    custom_data_dir: Option<String>,
    resolved_data_dir: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewMemoInput {
    /// Standard base64 (RFC 4648). Safer across Tauri IPC than huge JSON byte arrays.
    audio_base64: String,
    /// File suffix, e.g. `wav`.
    audio_extension: Option<String>,
    text: String,
    raw_transcript: String,
    deadline: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MemoPatch {
    text: Option<String>,
    raw_transcript: Option<String>,
    /// When true, clears the deadline (moves memo to the right column).
    clear_deadline: Option<bool>,
    /// When set (YYYY-MM-DD), updates the deadline.
    deadline: Option<String>,
}

#[tauri::command]
fn get_data_dir_info() -> Result<DataDirInfo, String> {
    let cfg = load_config();
    let resolved = resolved_data_dir(&cfg);
    Ok(DataDirInfo {
        custom_data_dir: cfg.custom_data_dir.clone(),
        resolved_data_dir: resolved.to_string_lossy().to_string(),
    })
}

#[tauri::command]
fn set_custom_data_directory(path: Option<String>) -> Result<DataDirInfo, String> {
    let mut cfg = load_config();
    cfg.custom_data_dir = path;
    save_config(&cfg)?;
    let root = resolved_data_dir(&cfg);
    ensure_dir(&root)?;
    ensure_dir(&audio_dir(&root))?;
    save_store(&root, &load_store(&root)?)?;
    let _ = purge_expired_trash(&root);
    get_data_dir_info()
}

#[tauri::command]
fn list_memos(include_trash: Option<bool>) -> Result<Vec<Memo>, String> {
    let include_trash = include_trash.unwrap_or(false);
    let cfg = load_config();
    let root = resolved_data_dir(&cfg);
    let store = load_store(&root)?;
    Ok(store
        .memos
        .into_iter()
        .filter(|m| include_trash || m.deleted_at.is_none())
        .collect())
}

/// 録音 WAV（base64）からオフライン音声認識。**WebView2 ではブラウザの音声認識が空になりがち**なので、Rust+Vosk で処理します。
#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[tauri::command]
fn transcribe_audio_wav_base64(audio_base64: String) -> Result<String, String> {
    vosk_stt::transcribe_wav_base64(&audio_base64)
}

/// アプリ起動時などに呼ぶと、初録音での固まりを減らせます。
#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[tauri::command]
fn prefetch_vosk_model() -> Result<(), String> {
    vosk_stt::prefetch_model()
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[tauri::command]
fn transcribe_audio_wav_base64(_audio_base64: String) -> Result<String, String> {
    Err("このプラットフォームでは音声自動入力は未対応です。".to_string())
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[tauri::command]
fn prefetch_vosk_model() -> Result<(), String> {
    Ok(())
}

fn sanitize_audio_ext(raw: Option<String>) -> String {
    let s = raw.unwrap_or_else(|| "wav".to_string());
    if s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && !s.is_empty()
        && s.len() <= 8
    {
        s
    } else {
        "wav".to_string()
    }
}

#[tauri::command]
fn save_new_memo(input: NewMemoInput) -> Result<Memo, String> {
    let cfg = load_config();
    let root = resolved_data_dir(&cfg);
    ensure_dir(&root)?;
    let a_dir = audio_dir(&root);
    ensure_dir(&a_dir)?;

    let trimmed = input.audio_base64.trim();
    let decoded = if trimmed.is_empty() {
        Vec::new()
    } else {
        B64_STANDARD.decode(trimmed).map_err(|e| {
            format!("音声データ(base64)の復号に失敗しました ({e}).")
        })?
    };

    let id = Uuid::new_v4().to_string();
    let ext = sanitize_audio_ext(input.audio_extension);
    let audio_name = format!("{id}.{ext}");
    let audio_path = a_dir.join(&audio_name);
    fs_write_bytes(&audio_path, &decoded)?;

    let now = next_updated_at();
    let memo = Memo {
        id: id.clone(),
        text: input.text,
        raw_transcript: input.raw_transcript,
        audio_file: Some(audio_name),
        deadline: input.deadline,
        created_at: now.clone(),
        updated_at: now,
        deleted_at: None,
    };

    let mut store = load_store(&root)?;
    store.memos.push(memo.clone());
    save_store(&root, &store)?;
    Ok(memo)
}

#[tauri::command]
fn update_memo(id: String, patch: MemoPatch) -> Result<Memo, String> {
    let cfg = load_config();
    let root = resolved_data_dir(&cfg);
    let mut store = load_store(&root)?;
    let pos = store
        .memos
        .iter()
        .position(|m| m.id == id)
        .ok_or_else(|| "memo not found".to_string())?;
    let m = &mut store.memos[pos];
    if let Some(t) = patch.text {
        m.text = t;
    }
    if let Some(rt) = patch.raw_transcript {
        m.raw_transcript = rt;
    }
    if patch.clear_deadline == Some(true) {
        m.deadline = None;
    } else if let Some(d) = patch.deadline {
        if !d.trim().is_empty() {
            m.deadline = Some(d.trim().to_string());
        }
    }
    m.updated_at = next_updated_at();
    let updated = m.clone();
    save_store(&root, &store)?;
    Ok(updated)
}

#[tauri::command]
fn move_to_trash(id: String) -> Result<(), String> {
    let cfg = load_config();
    let root = resolved_data_dir(&cfg);
    let mut store = load_store(&root)?;
    let m = store
        .memos
        .iter_mut()
        .find(|m| m.id == id)
        .ok_or_else(|| "memo not found".to_string())?;
    m.deleted_at = Some(next_updated_at());
    m.updated_at = next_updated_at();
    save_store(&root, &store)?;
    Ok(())
}

#[tauri::command]
fn restore_memo(id: String) -> Result<(), String> {
    let cfg = load_config();
    let root = resolved_data_dir(&cfg);
    let mut store = load_store(&root)?;
    let m = store
        .memos
        .iter_mut()
        .find(|m| m.id == id)
        .ok_or_else(|| "memo not found".to_string())?;
    m.deleted_at = None;
    m.updated_at = next_updated_at();
    save_store(&root, &store)?;
    Ok(())
}

#[tauri::command]
fn delete_forever(id: String) -> Result<(), String> {
    let cfg = load_config();
    let root = resolved_data_dir(&cfg);
    let mut store = load_store(&root)?;
    let pos = store
        .memos
        .iter()
        .position(|m| m.id == id)
        .ok_or_else(|| "memo not found".to_string())?;
    let m = store.memos.remove(pos);
    if let Some(f) = m.audio_file {
        let _ = std::fs::remove_file(audio_dir(&root).join(f));
    }
    save_store(&root, &store)?;
    Ok(())
}

fn audio_path_buf_for_memo_id(id: &str) -> Result<PathBuf, String> {
    let cfg = load_config();
    let root = resolved_data_dir(&cfg);
    let store = load_store(&root)?;
    let memo = store
        .memos
        .iter()
        .find(|m| m.id == id)
        .ok_or_else(|| "memo not found".to_string())?;
    let name = memo
        .audio_file
        .as_ref()
        .ok_or_else(|| "no audio".to_string())?;
    Ok(audio_dir(&root).join(name))
}

#[tauri::command]
fn resolve_audio_path(id: String) -> Result<String, String> {
    audio_path_buf_for_memo_id(&id).map(|p| p.to_string_lossy().to_string())
}

/// 音声ファイル全文を返す（WebView が `convertFileSrc` でメタ読めないときの再生用）。
#[tauri::command]
fn read_memo_audio_base64(id: String) -> Result<String, String> {
    let path = audio_path_buf_for_memo_id(&id)?;
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    Ok(B64_STANDARD.encode(bytes))
}

#[tauri::command]
fn open_data_folder(app: tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let cfg = load_config();
    let root = resolved_data_dir(&cfg);
    ensure_dir(&root)?;
    app.opener()
        .open_path(root.to_string_lossy().to_string(), Option::<&str>::None)
        .map_err(|e| e.to_string())
}

fn fs_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(p) = path.parent() {
        ensure_dir(p)?;
    }
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .setup(|app| {
            let cfg = load_config();
            let root = resolved_data_dir(&cfg);
            let _ = ensure_dir(&root);
            let _ = ensure_dir(&audio_dir(&root));
            let _ = purge_expired_trash(&root);

            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            {
                use tauri_plugin_global_shortcut::{Builder as ShortcutBuilder, ShortcutState};
                use tauri::tray::TrayIconBuilder;

                let plugin_res = ShortcutBuilder::new()
                    .with_shortcuts(["ctrl+shift+m"])
                    .map(|b| {
                        b.with_handler(|app, _shortcut, event| {
                            if event.state == ShortcutState::Pressed {
                                let _ = app.emit("recording-toggle", ());
                            }
                        })
                        .build()
                    });
                match plugin_res {
                    Ok(plugin) => {
                        if let Err(e) = app.handle().plugin(plugin) {
                            eprintln!(
                                "グローバルショートカットの有効化に失敗しました（{e}）。上部のボタンで録音できます。"
                            );
                        }
                    }
                    Err(e) => eprintln!(
                        "Ctrl+Shift+M は他のアプリが使用中のため登録できません（{e}）。上部のボタンで録音できます。"
                    ),
                }

                let show_i = MenuItem::with_id(app, "show", "ウィンドウを表示", true, None::<&str>)?;
                let quit_i = MenuItem::with_id(app, "quit", "終了", true, None::<&str>)?;
                let menu = Menu::with_items(app, &[&show_i, &quit_i])?;

                let icon = app
                    .default_window_icon()
                    .cloned()
                    .expect("default window icon missing");

                TrayIconBuilder::with_id("tray")
                    .icon(icon)
                    .menu(&menu)
                    .show_menu_on_left_click(true)
                    .on_menu_event(move |app, event| {
                        match event.id.as_ref() {
                            "quit" => {
                                app.exit(0);
                            }
                            "show" => {
                                if let Some(w) = app.get_webview_window("main") {
                                    let _ = w.show();
                                    let _ = w.set_focus();
                                }
                            }
                            _ => {}
                        }
                    })
                    .build(app)?;
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_data_dir_info,
            set_custom_data_directory,
            list_memos,
            transcribe_audio_wav_base64,
            prefetch_vosk_model,
            save_new_memo,
            update_memo,
            move_to_trash,
            restore_memo,
            delete_forever,
            resolve_audio_path,
            read_memo_audio_base64,
            open_data_folder,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
