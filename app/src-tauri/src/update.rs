//! Software update, and the only code in Zenbu that goes online.
//!
//! It asks GitHub for the newest release when the user chooses the menu item, or
//! once a day after they have turned that on. Nothing about the user is sent. The
//! updater refuses a download that is not signed with our key (`pubkey` in
//! tauri.conf.json).

use std::path::PathBuf;
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

/// Automatic checks are on while this file exists.
fn marker(app: &AppHandle) -> PathBuf {
    app.state::<crate::App>().config.data_dir.join("auto-update")
}

pub fn is_automatic(app: &AppHandle) -> bool {
    marker(app).exists()
}

pub fn set_automatic(app: &AppHandle, on: bool) -> std::io::Result<()> {
    let file = marker(app);
    if on {
        std::fs::create_dir_all(file.parent().unwrap())?;
        std::fs::write(file, "")
    } else {
        std::fs::remove_file(file)
    }
}

async fn newest(app: &AppHandle) -> Result<Option<Update>, String> {
    let updater = app.updater().map_err(|e| e.to_string())?;
    match tokio::time::timeout(Duration::from_secs(20), updater.check()).await {
        Ok(r) => r.map_err(|e| format!("更新を確認できませんでした: {e}")),
        Err(_) => Err("更新を確認できませんでした: 応答がありません".into()),
    }
}

#[tauri::command(async)]
pub fn auto_update(app: AppHandle) -> bool {
    is_automatic(&app)
}

/// The newer version, if there is one.
#[tauri::command]
pub async fn update_check(app: AppHandle) -> Result<Option<String>, String> {
    Ok(newest(&app).await?.map(|u| u.version))
}

/// Downloads, verifies and installs the newest version, then reopens the app.
#[tauri::command]
pub async fn update_install(app: AppHandle) -> Result<(), String> {
    let Some(update) = newest(&app).await? else { return Ok(()) };
    update.download_and_install(|_, _| {}, || {}).await.map_err(|e| format!("更新できませんでした: {e}"))?;
    app.request_restart(); // Runs the normal exit path, which saves the index.
    Ok(())
}
