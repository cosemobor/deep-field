//! The Settings window: opened from the menu, and once on first run as a
//! welcome. Plain HTML in `dist/`; these commands are its whole API.
//!
//! The commands are synchronous, so Tauri runs them on the main thread,
//! where AppKit calls (reading the screens) are allowed.

use imaging::FitMode;
use scheduler::Frequency;
use serde::{Deserialize, Serialize};
use store::{DailySource, MonitorMode};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_opener::OpenerExt;

use crate::{AppState, update_settings};

const LABEL: &str = "settings";

/// Show the Settings window, creating it if needed.
pub fn open(app: &AppHandle, welcome: bool) {
    open_page(
        app,
        if welcome {
            "index.html?welcome=1"
        } else {
            "index.html"
        },
    );
}

/// Show the window with a given page (if not already open).
pub fn open_page(app: &AppHandle, page: &str) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    match WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App(page.into()))
        .title("NASA Wallpapers")
        .inner_size(560.0, 720.0)
        .min_inner_size(480.0, 480.0)
        .center()
        .focused(true)
        .build()
    {
        Ok(w) => {
            let _ = w.set_focus();
        }
        Err(e) => tracing::error!("cannot open Settings: {e}"),
    }
}

/// The settings the window edits.
#[derive(Debug, Serialize, Deserialize)]
pub struct Editable {
    frequency: Frequency,
    monitor_mode: MonitorMode,
    daily_source: DailySource,
    fit: FitMode,
    /// The categories that are on (never empty).
    categories: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Category {
    id: String,
    name: String,
    count: usize,
}

#[derive(Debug, Serialize)]
pub struct Screen {
    label: String,
    width: u32,
    height: u32,
    /// Selected-category images that fill this screen without enlarging.
    sharp: usize,
}

#[derive(Debug, Serialize)]
pub struct View {
    settings: Editable,
    categories: Vec<Category>,
    screens: Vec<Screen>,
    login: bool,
    version: String,
    downloads_mb: u64,
}

fn view(app: &AppHandle) -> Result<View, String> {
    let state = app.state::<AppState>();
    let s = state.store.settings().map_err(|e| e.to_string())?;
    let catalogue = engine::fetch::cached_catalogue(&state.store);
    let categories: Vec<Category> = catalogue
        .categories
        .iter()
        .map(|c| Category {
            id: c.id.clone(),
            name: c.name.clone(),
            count: c.items.len(),
        })
        .collect();
    let on: Vec<String> = if s.categories.is_empty() {
        categories.iter().map(|c| c.id.clone()).collect()
    } else {
        s.categories.clone()
    };
    let pool = catalogue.order(&s.categories);
    let screens = wallpaper::platform_setter()
        .and_then(|w| w.layout())
        .map(|l| l.ranked().into_iter().cloned().collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(i, m)| Screen {
            label: if m.is_primary {
                "Main screen".into()
            } else {
                format!("Screen {}", i + 1)
            },
            width: m.px_size.0,
            height: m.px_size.1,
            sharp: pool
                .iter()
                .filter(|it| imaging::fills_sharply((it.width, it.height), m.px_size))
                .count(),
        })
        .collect();
    Ok(View {
        settings: Editable {
            frequency: s.frequency,
            monitor_mode: s.monitor_mode,
            // APOD is broken upstream and not offered here.
            daily_source: match s.daily_source {
                DailySource::Catalogue => DailySource::Catalogue,
                _ => DailySource::ImageOfTheDay,
            },
            fit: s.fit,
            categories: on,
        },
        categories,
        screens,
        login: app.autolaunch().is_enabled().unwrap_or(false),
        version: app.package_info().version.to_string(),
        downloads_mb: dir_size(&state.store.originals_dir()) / 1_000_000,
    })
}

fn dir_size(dir: &std::path::Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| e.metadata().ok())
                .filter(|m| m.is_file())
                .map(|m| m.len())
                .sum()
        })
        .unwrap_or(0)
}

#[tauri::command]
pub fn get_view(app: AppHandle) -> Result<View, String> {
    tracing::debug!("Settings window loaded its view");
    view(&app)
}

#[tauri::command]
pub fn save_settings(app: AppHandle, settings: Editable) -> Result<View, String> {
    if settings.categories.is_empty() {
        return Err("Choose at least one category.".into());
    }
    let state = app.state::<AppState>();
    let all: Vec<String> = engine::fetch::cached_catalogue(&state.store)
        .categories
        .iter()
        .map(|c| c.id.clone())
        .collect();
    let mut cats: Vec<String> = settings
        .categories
        .into_iter()
        .filter(|c| all.contains(c))
        .collect();
    cats.sort();
    cats.dedup();
    let cats = if cats.len() == all.len() {
        Vec::new() // all, including categories added later
    } else {
        cats
    };
    update_settings(&app, |s| {
        s.frequency = settings.frequency;
        s.monitor_mode = settings.monitor_mode;
        s.daily_source = settings.daily_source;
        s.fit = settings.fit;
        s.categories = cats;
    });
    view(&app)
}

#[tauri::command]
pub fn set_login(app: AppHandle, on: bool) -> Result<bool, String> {
    let al = app.autolaunch();
    if on { al.enable() } else { al.disable() }.map_err(|e| e.to_string())?;
    let now = al.is_enabled().unwrap_or(on);
    crate::sync_login_check(&app, now);
    Ok(now)
}

/// Delete downloaded originals except what is on screen now.
#[tauri::command]
pub fn clear_downloads(app: AppHandle) -> Result<View, String> {
    let state = app.state::<AppState>();
    let keep: Vec<std::path::PathBuf> = state
        .store
        .last_applied()
        .ok()
        .flatten()
        .map(|_| {
            let history = state.store.history().unwrap_or_default();
            let last = history.last().map(|e| e.applied_at);
            history
                .iter()
                .filter(|e| Some(e.applied_at) == last)
                .flat_map(|e| e.renders.iter().map(|r| r.path.clone()))
                .collect()
        })
        .unwrap_or_default();
    state
        .store
        .prune_originals(&keep)
        .map_err(|e| e.to_string())?;
    view(&app)
}

/// Open a web link in the browser (https only).
#[tauri::command]
pub fn open_link(app: AppHandle, url: String) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("only https links".into());
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn quit_app(app: AppHandle) {
    app.exit(0);
}
