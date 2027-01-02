//! Commands for the main window: settings, and what each screen shows.
//!
//! The synchronous commands run on the main thread, where AppKit calls
//! (reading the screens and what each one shows) are allowed.

use imaging::FitMode;
use scheduler::Frequency;
use serde::{Deserialize, Serialize};
use store::{DailySource, MonitorMode};
use tauri::{AppHandle, Manager};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_opener::OpenerExt;

use crate::{AppState, Cmd, update_settings, window};

fn default_true() -> bool {
    true
}

/// The settings the window edits.
#[derive(Debug, Serialize, Deserialize)]
pub struct Editable {
    frequency: Frequency,
    monitor_mode: MonitorMode,
    daily_source: DailySource,
    fit: FitMode,
    /// Only pick images that fill connected screens sharply during automatic rotation.
    #[serde(default = "default_true")]
    sharp_only: bool,
    /// The categories / folders that are on (never empty).
    categories: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Category {
    id: String,
    name: String,
    count: usize,
    custom: bool,
}

#[derive(Debug, Serialize)]
pub struct Screen {
    label: String,
    width: u32,
    height: u32,
    /// Selected-folder images that fill this screen without enlarging.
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
    /// A newer app version ready to install, if the last check found one.
    update: Option<String>,
    /// Active curated catalogue version.
    catalogue_version: u32,
    /// Unique curated images in the active catalogue.
    catalogue_count: usize,
    /// A newer signed over-the-air catalogue staged on disk and ready on restart.
    catalogue_update: Option<engine::fetch::CatalogueUpdate>,
}

fn view(app: &AppHandle) -> Result<View, String> {
    let state = app.state::<AppState>();
    let s = state.store.settings().map_err(|e| e.to_string())?;
    let base = engine::fetch::base_catalogue(&state.store);
    let catalogue = engine::fetch::cached_catalogue(&state.store);
    let mut categories: Vec<Category> = base
        .categories
        .iter()
        .map(|c| Category {
            id: c.id.clone(),
            name: c.name.clone(),
            count: c.items.len(),
            custom: false,
        })
        .collect();
    for f in state.store.folders() {
        categories.push(Category {
            id: f.id,
            name: f.name,
            count: f.items.len(),
            custom: true,
        });
    }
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
    let catalogue_update = state
        .catalogue_update
        .lock()
        .unwrap()
        .clone()
        .or_else(|| engine::fetch::staged_catalogue_update(&state.store));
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
            sharp_only: s.sharp_only,
            categories: on,
        },
        categories,
        screens,
        login: app.autolaunch().is_enabled().unwrap_or(false),
        version: app.package_info().version.to_string(),
        downloads_mb: dir_size(&state.store.originals_dir()) / 1_000_000,
        update: state
            .update
            .lock()
            .unwrap()
            .as_ref()
            .map(|u| u.version.clone()),
        catalogue_version: base.version,
        catalogue_count: engine::fetch::unique_item_count(&base),
        catalogue_update,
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
    tracing::debug!("window loaded its settings");
    view(&app)
}

#[tauri::command]
pub fn save_settings(app: AppHandle, settings: Editable) -> Result<View, String> {
    if settings.categories.is_empty() {
        return Err("Choose at least one folder.".into());
    }
    let state = app.state::<AppState>();
    let mut all: Vec<String> = engine::fetch::base_catalogue(&state.store)
        .categories
        .iter()
        .map(|c| c.id.clone())
        .collect();
    for f in state.store.folders() {
        if !all.contains(&f.id) {
            all.push(f.id);
        }
    }
    let mut cats: Vec<String> = settings
        .categories
        .into_iter()
        .filter(|c| all.contains(c))
        .collect();
    cats.sort();
    cats.dedup();
    if cats.is_empty() {
        return Err("Choose at least one folder.".into());
    }
    let cats = if cats.len() == all.len() {
        Vec::new() // all, including folders added later
    } else {
        cats
    };
    update_settings(&app, |s| {
        s.frequency = settings.frequency;
        s.monitor_mode = settings.monitor_mode;
        s.daily_source = settings.daily_source;
        s.fit = settings.fit;
        s.sharp_only = settings.sharp_only;
        s.categories = cats;
    });
    view(&app)
}

/// Start rotating wallpapers exclusively from one folder (curated or custom,
/// or `""` for all folders), immediately applying a sharp image from it.
#[tauri::command]
pub fn rotate_folder(
    app: AppHandle,
    folder_id: String,
    frequency: Option<Frequency>,
) -> Result<View, String> {
    let state = app.state::<AppState>();
    let current = state.store.settings().map_err(|e| e.to_string())?;
    let cats = if folder_id.is_empty() {
        Vec::new()
    } else {
        let base = engine::fetch::base_catalogue(&state.store);
        let folders = state.store.folders();
        let valid_builtin = base.categories.iter().any(|c| c.id == folder_id);
        let custom = folders.iter().find(|f| f.id == folder_id);
        if !valid_builtin && custom.is_none() {
            return Err("That folder no longer exists.".into());
        }
        if let Some(f) = custom
            && f.items.is_empty()
        {
            return Err("Add at least one image to this folder before rotating it.".into());
        }
        vec![folder_id.clone()]
    };

    // Guard against rotating a folder with zero sharp images when sharp_only is active.
    if current.sharp_only && current.monitor_mode != MonitorMode::Span {
        let cat = engine::fetch::cached_catalogue(&state.store);
        let pool = cat.order(&cats);
        if let Ok(layout) = wallpaper::platform_setter().and_then(|w| w.layout())
            && !layout.monitors.is_empty()
        {
            let jobs = engine::jobs(&layout, current.monitor_mode);
            let any_empty = jobs.iter().any(|job| {
                let t = engine::targets(job, &layout);
                !pool
                    .iter()
                    .any(|it| engine::suits((it.width, it.height), &t))
            });
            if any_empty {
                return Err(
                    "None of the images in this folder are sharp on your connected screens. Add higher-resolution images or turn off \"Sharp images only\"."
                        .into(),
                );
            }
        }
    }

    update_settings(&app, |s| {
        s.categories = cats;
        s.daily_source = DailySource::Catalogue;
        if let Some(f) = frequency {
            s.frequency = f;
        } else if s.frequency == Frequency::Off {
            s.frequency = Frequency::Hourly;
        }
    });
    let _ = state.tx.try_send(Cmd::RotateNow);
    view(&app)
}

#[tauri::command]
pub fn set_login(app: AppHandle, on: bool) -> Result<bool, String> {
    let al = app.autolaunch();
    if on { al.enable() } else { al.disable() }.map_err(|e| e.to_string())?;
    Ok(al.is_enabled().unwrap_or(on))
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

/// Open a web link in the browser: NASA pages and this project's GitHub only.
#[tauri::command]
pub fn open_link(app: AppHandle, url: String) -> Result<(), String> {
    let Some(allowed) = link_allowed(&url) else {
        return Err("only NASA and project links".into());
    };
    app.opener()
        .open_url(allowed.as_str(), None::<&str>)
        .map_err(|e| e.to_string())
}

fn link_allowed(url: &str) -> Option<url::Url> {
    let u = url::Url::parse(url).ok()?;
    let ok = sources::validate::is_nasa_url(&u)
        || (u.scheme() == "https"
            && u.username().is_empty()
            && u.password().is_none()
            && u.host_str() == Some("github.com")
            && (u.path() == "/cosemobor/deep-field"
                || u.path().starts_with("/cosemobor/deep-field/")));
    ok.then_some(u)
}

#[tauri::command]
pub fn quit_app(app: AppHandle) {
    app.exit(0);
}

// ---------- Now showing and History ----------

/// An image as the window lists it.
#[derive(Debug, Clone, Serialize)]
pub struct ImageInfo {
    id: String,
    title: String,
    credit: String,
    page: String,
    thumb: Option<String>,
    folders: Vec<String>,
}

/// Address of a saved History thumbnail (served by the `thumb` scheme).
pub fn thumb_url(id: &str) -> String {
    let enc: String = id
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    if cfg!(windows) {
        format!("http://thumb.localhost/{enc}")
    } else {
        format!("thumb://localhost/{enc}")
    }
}

fn image_info(store: &store::Store, id: &str) -> Option<ImageInfo> {
    let c = store.credit(id).ok().flatten()?;
    let folders: Vec<String> = store
        .folders()
        .into_iter()
        .filter(|f| f.items.iter().any(|it| it.nasa_id == id))
        .map(|f| f.id)
        .collect();
    Some(ImageInfo {
        id: id.to_owned(),
        title: c.title,
        credit: c.credit,
        page: c.source_url.to_string(),
        thumb: store.thumb_path(id).exists().then(|| thumb_url(id)),
        folders,
    })
}

#[derive(Debug, Serialize)]
pub struct ScreenShowing {
    id: String,
    label: String,
    width: u32,
    height: u32,
    image: Option<ImageInfo>,
}

/// What each screen of the desktop you're on is showing.
#[tauri::command]
pub fn now_showing(app: AppHandle) -> Vec<ScreenShowing> {
    let state = app.state::<AppState>();
    let Ok(setter) = wallpaper::platform_setter() else {
        return Vec::new();
    };
    let Ok(layout) = setter.layout() else {
        return Vec::new();
    };
    let history = state.store.history().unwrap_or_default();
    layout
        .ranked()
        .into_iter()
        .enumerate()
        .map(|(i, m)| {
            let current: Vec<std::path::PathBuf> =
                setter.current(&m.id).ok().flatten().into_iter().collect();
            let image = engine::images_showing(&history, &current)
                .first()
                .and_then(|id| image_info(&state.store, id));
            ScreenShowing {
                id: m.id.clone(),
                label: if m.is_primary {
                    "Main screen".into()
                } else {
                    format!("Screen {}", i + 1)
                },
                width: m.px_size.0,
                height: m.px_size.1,
                image,
            }
        })
        .collect()
}

#[tauri::command]
pub fn next_image(app: AppHandle) {
    let _ = app.state::<AppState>().tx.try_send(Cmd::Next);
}

#[tauri::command]
pub fn random_image(app: AppHandle) {
    let _ = app.state::<AppState>().tx.try_send(Cmd::Random);
}

/// Look for an app update now: the new version, if any.
#[tauri::command]
pub async fn check_updates(app: AppHandle) -> Result<Option<String>, String> {
    crate::updater::check_now(&app).await
}

/// Download and install the found app update, then restart.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<(), String> {
    crate::updater::install_found(&app).await
}

/// Check GitHub for a newer signed catalogue and stage it for restart.
#[tauri::command]
pub async fn check_catalogue_update(
    app: AppHandle,
) -> Result<Option<engine::fetch::CatalogueUpdate>, String> {
    crate::updater::check_catalogue_now(&app).await
}

/// Promote a staged over-the-air catalogue and restart Deep Field to activate it.
#[tauri::command]
pub fn restart_to_update_catalogue(app: AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let has_staged = state.catalogue_update.lock().unwrap().is_some()
        || engine::fetch::staged_catalogue_update(&state.store).is_some();
    if !has_staged {
        return Err("No collection update is ready to install.".into());
    }
    crate::updater::restart_for_catalogue(&app);
    Ok(())
}

/// Show a section of the window (used by links inside it).
#[tauri::command]
pub fn show_view(app: AppHandle, view: String) -> Result<(), String> {
    if !matches!(view.as_str(), "collection" | "settings") {
        return Err(format!("unknown view: {view}"));
    }
    window::open(&app, &view);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_urls_escape_ids() {
        assert!(thumb_url("PIA12345").ends_with("/PIA12345"));
        assert!(thumb_url("iotd:a b/c").ends_with("/iotd%3Aa%20b%2Fc"));
    }

    #[test]
    fn only_nasa_and_project_links_open() {
        assert_eq!(
            link_allowed("https://images.nasa.gov/details/PIA12345")
                .unwrap()
                .as_str(),
            "https://images.nasa.gov/details/PIA12345"
        );
        assert!(link_allowed("https://www.nasa.gov/image-detail/x/").is_some());
        assert!(link_allowed("https://github.com/cosemobor/deep-field/issues").is_some());
        // Normalized serialization removes backslashes so raw strings never bypass the allowlist.
        assert_eq!(
            link_allowed("https://www.nasa.gov\\@evil.com/")
                .unwrap()
                .as_str(),
            "https://www.nasa.gov/@evil.com/"
        );
        assert!(link_allowed("https://user:pass@www.nasa.gov/").is_none());
        assert!(link_allowed("https://user@github.com/cosemobor/deep-field").is_none());
        assert!(link_allowed("https://github.com/someone-else/repo").is_none());
        assert!(link_allowed("https://github.com/cosemobor/deep-field-evil").is_none());
        assert!(link_allowed("https://example.com/").is_none());
        assert!(link_allowed("http://www.nasa.gov/").is_none());
        assert!(link_allowed("file:///etc/passwd").is_none());
        assert!(link_allowed("not a url").is_none());
    }
}
