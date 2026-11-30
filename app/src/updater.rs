//! Updates from GitHub Releases (`latest.json`, signed with the project's
//! own updater key, independent of Apple signing).
//!
//! Checks quietly 30 s after launch and then daily. It never installs on its
//! own: the menu item turns into "Update available … Install and Restart".

use std::time::Duration;

use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::{AppState, handles};

pub const IDLE_TEXT: &str = "Check for Updates…";

/// Start the background schedule.
pub fn start(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        loop {
            check(app.clone(), false).await;
            tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
        }
    });
}

fn set_text(app: &AppHandle, text: &str) {
    if let Some(h) = handles(app) {
        let _ = h.update.set_text(text);
    }
}

/// The menu item was clicked: install a found update, or check now.
pub fn clicked(app: &AppHandle) {
    let pending = app.state::<AppState>().update.lock().unwrap().clone();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        match pending {
            Some(u) => install(app, u).await,
            None => check(app, true).await,
        }
    });
}

async fn check(app: AppHandle, manual: bool) {
    if manual {
        set_text(&app, "Checking for updates…");
    }
    let result = async { app.updater()?.check().await }.await;
    match result {
        Ok(Some(u)) => {
            tracing::info!("update available: {} -> {}", u.current_version, u.version);
            set_text(
                &app,
                &format!("Update available: v{} — Install and Restart", u.version),
            );
            *app.state::<AppState>().update.lock().unwrap() = Some(u);
        }
        Ok(None) => {
            if manual {
                flash(&app, "You're up to date").await;
            }
        }
        Err(e) => {
            tracing::info!("update check failed: {e}");
            if manual {
                flash(&app, "Couldn't check for updates").await;
            }
        }
    }
}

/// Show a message in the item for a few seconds, then restore it.
async fn flash(app: &AppHandle, text: &str) {
    set_text(app, text);
    tokio::time::sleep(Duration::from_secs(4)).await;
    set_text(app, IDLE_TEXT);
}

async fn install(app: AppHandle, u: Update) {
    set_text(&app, "Downloading update…");
    let mut done: u64 = 0;
    let progress_app = app.clone();
    let result = u
        .download_and_install(
            move |chunk, total| {
                done += chunk as u64;
                if let Some(t) = total.filter(|t| *t > 0) {
                    let pct = (done * 100 / t).min(100);
                    set_text(&progress_app, &format!("Downloading update… {pct}%"));
                }
            },
            || {},
        )
        .await;
    match result {
        Ok(()) => {
            tracing::info!("update installed; restarting");
            app.restart();
        }
        Err(e) => {
            tracing::warn!("update failed: {e}");
            *app.state::<AppState>().update.lock().unwrap() = None;
            flash(&app, "Update failed — try again later").await;
        }
    }
}
