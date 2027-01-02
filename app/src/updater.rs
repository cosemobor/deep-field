//! Updates from GitHub Releases (`latest.json`, signed with the project's
//! own updater key, independent of Apple signing).
//!
//! Checks quietly 30 s after launch and then daily, and never installs on
//! its own. When an update is found, an "Update available … Install and
//! Restart" item appears in the menu, and Settings shows it too.

use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Manager};
use tauri_plugin_updater::UpdaterExt;
use url::Url;

use crate::{AppState, handles, window};

/// Overall timeout for checking `latest.json` and downloading an update archive.
const UPDATE_TIMEOUT: Duration = Duration::from_secs(300);

/// Hard upper bound for a downloaded update archive before signature
/// verification (Deep Field's macOS bundle is ~10–15 MB).
const MAX_UPDATE_BYTES: u64 = 256 * 1024 * 1024;

/// Only allow update archives hosted on this project's GitHub Releases.
fn update_url_allowed(u: &Url) -> bool {
    u.scheme() == "https"
        && u.username().is_empty()
        && u.password().is_none()
        && u.host_str() == Some("github.com")
        && u.path()
            .starts_with("/cosemobor/deep-field/releases/download/")
}

/// Start the background schedule.
pub fn start(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        loop {
            if let Err(e) = check_now(&app).await {
                tracing::info!("update check failed: {e}");
            }
            tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
        }
    });
}

/// Check now; remember and announce an update if there is one.
pub async fn check_now(app: &AppHandle) -> Result<Option<String>, String> {
    let found = app
        .updater_builder()
        .timeout(UPDATE_TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| e.to_string())?;
    let Some(u) = found else {
        return Ok(None);
    };
    if !update_url_allowed(&u.download_url) {
        tracing::warn!("ignoring update with untrusted download URL");
        return Err("Update download URL is not from this project's GitHub Releases.".into());
    }
    let version = u.version.clone();
    tracing::info!("update available: {} -> {}", u.current_version, version);
    *app.state::<AppState>().update.lock().unwrap() = Some(u);
    show_in_menu(
        app,
        &format!("Update available: v{version} — Install and Restart"),
    );
    window::changed(app);
    Ok(Some(version))
}

/// Put (or relabel) the update item just above Quit.
fn show_in_menu(app: &AppHandle, text: &str) {
    let Some(h) = handles(app) else { return };
    let _ = h.update.set_text(text);
    let present = h
        .menu
        .items()
        .map(|items| items.iter().any(|i| i.id() == h.update.id()))
        .unwrap_or(false);
    if !present {
        let len = h.menu.items().map(|i| i.len()).unwrap_or(0);
        let _ = h.menu.insert(&h.update, len.saturating_sub(1));
    }
}

/// The menu item was clicked.
pub fn clicked(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = install_found(&app).await {
            tracing::warn!("update failed: {e}");
        }
    });
}

/// Download and install the update found by the last check, then restart.
pub async fn install_found(app: &AppHandle) -> Result<(), String> {
    let Some(u) = app.state::<AppState>().update.lock().unwrap().clone() else {
        return Err("No update to install.".into());
    };
    if !update_url_allowed(&u.download_url) {
        return Err("Update download URL is not from this project's GitHub Releases.".into());
    }
    show_in_menu(app, "Downloading update…");
    let cancel = Arc::new(tokio::sync::Notify::new());
    let cancel_cb = cancel.clone();
    let mut done: u64 = 0;
    let progress_app = app.clone();
    let download_fut = u.download_and_install(
        move |chunk, total| {
            done = done.saturating_add(chunk as u64);
            if done > MAX_UPDATE_BYTES || total.is_some_and(|t| t > MAX_UPDATE_BYTES) {
                cancel_cb.notify_one();
                return;
            }
            if let Some(t) = total.filter(|t| *t > 0) {
                let pct = (done * 100 / t).min(100);
                show_in_menu(&progress_app, &format!("Downloading update… {pct}%"));
            }
        },
        || {},
    );
    let result = tokio::select! {
        biased;
        _ = cancel.notified() => Err("update archive exceeded size limit".to_owned()),
        r = download_fut => r.map_err(|e| e.to_string()),
    };
    match result {
        Ok(()) => {
            tracing::info!("update installed; restarting");
            app.restart();
        }
        Err(e) => {
            show_in_menu(
                app,
                &format!("Update available: v{} — Install and Restart", u.version),
            );
            Err(format!("The update didn't install ({e}). Try again later."))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_project_release_download_urls_are_allowed() {
        let ok = |s: &str| update_url_allowed(&Url::parse(s).unwrap());
        assert!(ok(
            "https://github.com/cosemobor/deep-field/releases/download/v0.2.0/Deep.Field.app.tar.gz"
        ));
        assert!(!ok(
            "http://github.com/cosemobor/deep-field/releases/download/v0.2.0/Deep.Field.app.tar.gz"
        ));
        assert!(!ok(
            "https://user:pass@github.com/cosemobor/deep-field/releases/download/v0.2.0/x.tar.gz"
        ));
        assert!(!ok(
            "https://github.com/other/deep-field/releases/download/v0.2.0/x.tar.gz"
        ));
        assert!(!ok(
            "https://github.com/cosemobor/deep-field/archive/refs/heads/main.zip"
        ));
        assert!(!ok("https://example.com/Deep.Field.app.tar.gz"));
        assert!(!ok("https://127.0.0.1/x.tar.gz"));
    }
}
