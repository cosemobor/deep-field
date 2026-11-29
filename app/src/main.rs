//! NASA Wallpapers (unofficial): the menu-bar app.
//!
//! * Menu-bar only (no Dock icon), one copy at a time, launches at login.
//! * A worker thread owns the [`engine::Engine`] and checks the schedule every
//!   minute; all network work happens there.
//! * AppKit calls (screens, setting the wallpaper) must run on the main
//!   thread, so the worker uses [`MainThreadSetter`], which forwards each
//!   call to the main thread and waits for the answer.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{Local, Timelike, Utc};
use display::{Layout, MonitorId};
use engine::{Engine, Manual, Options, Outcome, Request, State};
use scheduler::Frequency;
use store::{MonitorMode, Store};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::TrayIconBuilder;
use tauri::{ActivationPolicy, AppHandle, Manager, RunEvent, Wry};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_opener::OpenerExt;
use wallpaper::{Scaling, WallpaperError, WallpaperSetter};

mod library;
mod settings;
mod updater;

const DISCLAIMER: &str = "Imagery from NASA. Not affiliated with or endorsed by NASA.";
const MAX_TITLE: usize = 60;

/// What the worker can be asked to do.
pub(crate) enum Cmd {
    /// Check the schedule (also sent after a settings change).
    Tick,
    Next,
    Random,
    /// Set a specific Library image (all screens, or one), then reply.
    SetImage {
        id: String,
        monitor: Option<String>,
        reply: mpsc::Sender<Result<(), String>>,
    },
    /// The Mac woke: check once the network is likely back.
    Wake,
    /// Screens were added, removed or rearranged: check once they settle.
    Screens,
    /// Switched desktop (Space): update what the menu says is showing.
    Refresh,
}

/// Menu items that change at runtime. Cheap to clone (shared handles).
#[derive(Clone)]
struct Handles {
    now: MenuItem<Wry>,
    about: MenuItem<Wry>,
    next: MenuItem<Wry>,
    random: MenuItem<Wry>,
    freq: Vec<(Frequency, CheckMenuItem<Wry>)>,
    modes: Vec<(MonitorMode, CheckMenuItem<Wry>)>,
    cats: Vec<(String, CheckMenuItem<Wry>)>,
    login: CheckMenuItem<Wry>,
    update: MenuItem<Wry>,
}

pub(crate) struct AppState {
    tx: Mutex<Sender<Cmd>>,
    handles: Mutex<Option<Handles>>,
    about_url: Mutex<Option<String>>,
    /// An update found by the last check, ready to install.
    update: Mutex<Option<tauri_plugin_updater::Update>>,
    store: Store,
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let store = Store::open_default().expect("cannot open the app's data folder");
    let first_run = !store.root().join("settings.toml").exists();
    // Run from the disk image or a quarantined Downloads copy: launch at
    // login and updates won't work there, so ask to move it first.
    let misplaced = !cfg!(debug_assertions)
        && std::env::current_exe().is_ok_and(|p| is_misplaced(&p.to_string_lossy()));
    let (tx, rx) = mpsc::channel::<Cmd>();
    let rx = Arc::new(Mutex::new(Some(rx)));

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // Opened again while running: show Settings (or the Library).
            if args.iter().any(|a| a == "--library") {
                library::open(app);
            } else {
                settings::open(app, false);
            }
        }))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            None::<Vec<&str>>,
        ))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(AppState {
            tx: Mutex::new(tx),
            handles: Mutex::new(None),
            about_url: Mutex::new(None),
            update: Mutex::new(None),
            store: store.clone(),
        })
        .invoke_handler(tauri::generate_handler![
            settings::get_view,
            settings::save_settings,
            settings::set_login,
            settings::clear_downloads,
            settings::open_link,
            settings::quit_app,
            library::library_screens,
            library::library_categories,
            library::library_collection,
            library::library_search,
            library::library_missions,
            library::library_dims,
            library::library_set,
            library::library_focus,
        ])
        .manage(library::LibraryState::new().expect("cannot start the HTTP client"))
        .setup(move |app| {
            app.set_activation_policy(ActivationPolicy::Accessory);
            if misplaced {
                settings::open_page(app.handle(), "index.html?move=1");
                return Ok(());
            }
            if first_run {
                // Launch at login is on by default (disclosed in the menu).
                let _ = app.autolaunch().enable();
                let _ = store.save_settings(&store.settings().unwrap_or_default());
            }
            build_tray(app.handle())?;
            observe_system(app.handle());
            updater::start(app.handle());
            if first_run {
                settings::open(app.handle(), true);
            }
            let rx = rx.lock().unwrap().take().expect("setup runs once");
            let handle = app.handle().clone();
            std::thread::Builder::new()
                .name("engine".into())
                .spawn(move || worker(handle, rx))?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build the app");

    app.run(move |_app, event| {
        // Menu-bar app: closing windows never quits; only the Quit item does.
        // (Except the "move me to Applications" window: closing it quits.)
        if let RunEvent::ExitRequested {
            code: None, api, ..
        } = event
            && !misplaced
        {
            api.prevent_exit();
        }
    });
}

/// Running from somewhere macOS won't let it stay: a mounted disk image or
/// a translocated (quarantined, unmoved) copy.
fn is_misplaced(exe: &str) -> bool {
    exe.contains("/AppTranslocation/") || exe.starts_with("/Volumes/")
}

// ---------- menu ----------

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let state = app.state::<AppState>();
    let settings = state.store.settings().unwrap_or_default();

    let now = MenuItem::with_id(app, "now", "Fetching today's image…", false, None::<&str>)?;
    let about = MenuItem::with_id(app, "about", "About this image", false, None::<&str>)?;
    let next = MenuItem::with_id(app, "next", "Next image", true, None::<&str>)?;
    let random = MenuItem::with_id(app, "random", "Random image", true, None::<&str>)?;
    let browse = MenuItem::with_id(app, "library", "Browse Library…", true, Some("CmdOrCtrl+L"))?;

    let freq_items = [
        (Frequency::Off, "Off (manual only)"),
        (Frequency::Hourly, "Hourly"),
        (Frequency::Every3h, "Every 3 hours"),
        (Frequency::Daily, "Daily"),
    ];
    let mut freq = Vec::new();
    for (f, label) in freq_items {
        let item = CheckMenuItem::with_id(
            app,
            format!("freq:{}", enum_id(&f)),
            label,
            true,
            settings.frequency == f,
            None::<&str>,
        )?;
        freq.push((f, item));
    }
    let freq_menu = Submenu::with_items(
        app,
        "Change wallpaper",
        true,
        &freq
            .iter()
            .map(|(_, i)| i as &dyn tauri::menu::IsMenuItem<Wry>)
            .collect::<Vec<_>>(),
    )?;

    let mode_items = [
        (MonitorMode::Same, "Same image on every screen"),
        (MonitorMode::PerMonitor, "Different image on each screen"),
        (MonitorMode::Span, "One image across all screens"),
    ];
    let mut modes = Vec::new();
    for (m, label) in mode_items {
        let item = CheckMenuItem::with_id(
            app,
            format!("mode:{}", enum_id(&m)),
            label,
            true,
            settings.monitor_mode == m,
            None::<&str>,
        )?;
        modes.push((m, item));
    }
    let mode_menu = Submenu::with_items(
        app,
        "Screens",
        true,
        &modes
            .iter()
            .map(|(_, i)| i as &dyn tauri::menu::IsMenuItem<Wry>)
            .collect::<Vec<_>>(),
    )?;

    let catalogue = engine::fetch::cached_catalogue(&state.store);
    let mut cats = Vec::new();
    for c in &catalogue.categories {
        let on = settings.categories.is_empty() || settings.categories.contains(&c.id);
        let item = CheckMenuItem::with_id(
            app,
            format!("cat:{}", c.id),
            &c.name,
            true,
            on,
            None::<&str>,
        )?;
        cats.push((c.id.clone(), item));
    }
    let cat_menu = Submenu::with_items(
        app,
        "Categories",
        true,
        &cats
            .iter()
            .map(|(_, i)| i as &dyn tauri::menu::IsMenuItem<Wry>)
            .collect::<Vec<_>>(),
    )?;

    let login = CheckMenuItem::with_id(
        app,
        "login",
        "Launch at login",
        true,
        app.autolaunch().is_enabled().unwrap_or(false),
        None::<&str>,
    )?;
    let open_settings = MenuItem::with_id(app, "settings", "Settings…", true, Some("CmdOrCtrl+,"))?;
    let update = MenuItem::with_id(app, "update", updater::IDLE_TEXT, true, None::<&str>)?;
    let spaces = MenuItem::with_id(
        app,
        "spaces",
        "Changes apply to the desktop you're on",
        false,
        None::<&str>,
    )?;
    let disclaimer = MenuItem::with_id(app, "disclaimer", DISCLAIMER, false, None::<&str>)?;
    let version = MenuItem::with_id(
        app,
        "version",
        format!(
            "NASA Wallpapers (unofficial) v{}",
            app.package_info().version
        ),
        false,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(
        app,
        "quit",
        "Quit NASA Wallpapers",
        true,
        Some("CmdOrCtrl+Q"),
    )?;
    let sep = || PredefinedMenuItem::separator(app);

    let menu = Menu::with_items(
        app,
        &[
            &now,
            &about,
            &sep()?,
            &next,
            &random,
            &browse,
            &sep()?,
            &freq_menu,
            &cat_menu,
            &mode_menu,
            &login,
            &open_settings,
            &spaces,
            &sep()?,
            &version,
            &update,
            &disclaimer,
            &quit,
        ],
    )?;

    TrayIconBuilder::with_id("main")
        .icon_templated(tauri::image::Image::from_bytes(include_bytes!(
            "../icons/tray-template.png"
        ))?)
        .tooltip("NASA Wallpapers")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| on_menu(app, event.id.as_ref()))
        .build(app)?;

    *state.handles.lock().unwrap() = Some(Handles {
        now,
        about,
        next,
        random,
        freq,
        modes,
        cats,
        login,
        update,
    });
    Ok(())
}

fn on_menu(app: &AppHandle, id: &str) {
    let state = app.state::<AppState>();
    let send = |c: Cmd| {
        let _ = state.tx.lock().unwrap().send(c);
    };
    match id {
        "next" => send(Cmd::Next),
        "settings" => settings::open(app, false),
        "library" => library::open(app),
        "update" => updater::clicked(app),
        "random" => send(Cmd::Random),
        "about" => {
            if let Some(url) = state.about_url.lock().unwrap().clone() {
                let _ = app.opener().open_url(url, None::<&str>);
            }
        }
        "login" => {
            let al = app.autolaunch();
            let on = al.is_enabled().unwrap_or(false);
            let _ = if on { al.disable() } else { al.enable() };
            sync_login_check(app, al.is_enabled().unwrap_or(!on));
        }
        "quit" => app.exit(0),
        other => {
            if let Some(f) = other.strip_prefix("freq:") {
                update_settings(app, |s| {
                    if let Some(v) = from_id(f) {
                        s.frequency = v;
                    }
                });
            } else if let Some(m) = other.strip_prefix("mode:") {
                update_settings(app, |s| {
                    if let Some(v) = from_id(m) {
                        s.monitor_mode = v;
                    }
                });
            } else if let Some(c) = other.strip_prefix("cat:") {
                let all: Vec<String> = handles(app)
                    .map(|h| h.cats.iter().map(|(id, _)| id.clone()).collect())
                    .unwrap_or_default();
                update_settings(app, |s| {
                    let mut on: Vec<String> = if s.categories.is_empty() {
                        all.clone()
                    } else {
                        s.categories.clone()
                    };
                    if let Some(i) = on.iter().position(|x| x == c) {
                        if on.len() > 1 {
                            on.remove(i); // at least one category stays on
                        }
                    } else {
                        on.push(c.to_owned());
                    }
                    on.sort();
                    s.categories = if on.len() == all.len() {
                        Vec::new()
                    } else {
                        on
                    };
                });
            }
        }
    }
}

/// Change settings, refresh the check marks and let the worker re-apply.
pub(crate) fn update_settings(app: &AppHandle, f: impl FnOnce(&mut store::Settings)) {
    let state = app.state::<AppState>();
    let mut s = state.store.settings().unwrap_or_default();
    f(&mut s);
    if let Err(e) = state.store.save_settings(&s) {
        tracing::error!("saving settings: {e}");
    }
    if let Some(h) = handles(app) {
        for (v, item) in &h.freq {
            let _ = item.set_checked(*v == s.frequency);
        }
        for (v, item) in &h.modes {
            let _ = item.set_checked(*v == s.monitor_mode);
        }
        for (id, item) in &h.cats {
            let _ = item.set_checked(s.categories.is_empty() || s.categories.contains(id));
        }
    }
    let _ = state.tx.lock().unwrap().send(Cmd::Tick);
}

fn enum_id<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn from_id<T: serde::de::DeserializeOwned>(id: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(id.to_owned())).ok()
}

/// Menu text: one line, `&` escaped, truncated.
fn menu_text(s: &str) -> String {
    let one_line = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let t: String = if one_line.chars().count() > MAX_TITLE {
        one_line.chars().take(MAX_TITLE - 1).collect::<String>() + "…"
    } else {
        one_line
    };
    t.replace('&', "&&")
}

// ---------- worker ----------

fn worker(app: AppHandle, rx: Receiver<Cmd>) {
    let state = app.state::<AppState>();
    let engine = match Engine::new(state.store.clone()) {
        Ok(e) => e,
        Err(e) => {
            tracing::error!("cannot start: {e:#}");
            return;
        }
    };
    let setter = MainThreadSetter { app: app.clone() };
    refresh_now_showing(&app, &setter, None);
    let mut cmd = Some(Cmd::Tick); // check right away at launch
    // A check due soon after a system event.
    let mut soon: Option<Instant> = None;
    loop {
        match cmd.take() {
            Some(Cmd::Wake) => soon = Some(Instant::now() + Duration::from_secs(5)),
            Some(Cmd::Screens) => soon = Some(Instant::now() + Duration::from_millis(1500)),
            Some(Cmd::Refresh) => refresh_now_showing(&app, &setter, None),
            Some(c) => run_once(&app, &engine, &setter, c),
            None => {}
        }

        // Wait for a menu action, a pending system check or the next minute.
        let secs = 60 - u64::from(Local::now().second()).min(59);
        let mut wait = Duration::from_secs(secs);
        if let Some(t) = soon {
            wait = wait.min(t.saturating_duration_since(Instant::now()));
        }
        cmd = match rx.recv_timeout(wait) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => {
                soon = None;
                Some(Cmd::Tick)
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
    }
}

/// Handle one Tick/Next/Random.
fn run_once(app: &AppHandle, engine: &Engine, setter: &MainThreadSetter, cmd: Cmd) {
    let state = app.state::<AppState>();
    let mut reply = None;
    let (req, busy) = match cmd {
        Cmd::SetImage {
            id,
            monitor,
            reply: r,
        } => {
            reply = Some(r);
            (Request::Manual(Manual::Image { id, monitor }), true)
        }
        Cmd::Next => {
            let step = match State::load(&state.store).manual.map(|m| m.manual) {
                Some(Manual::Next { step }) => step + 1,
                _ => 1,
            };
            (Request::Manual(Manual::Next { step }), true)
        }
        Cmd::Random => {
            // Use the seed whose image is already downloaded, if any.
            let seed = State::load(&state.store)
                .random_seed
                .unwrap_or_else(|| Utc::now().timestamp_nanos_opt().unwrap_or_default() as u64);
            (Request::Manual(Manual::Random { seed }), true)
        }
        _ => (Request::Scheduled, false),
    };
    set_busy(app, busy);
    let mut applied = false;
    let mut result: Result<(), String> = Ok(());
    let problem = match engine.run(setter, req, &Options::default()) {
        Ok(Outcome::Applied(_)) => {
            applied = true;
            None
        }
        Ok(Outcome::Skipped(why)) => {
            tracing::debug!("{why}");
            result = Err(why);
            None
        }
        Ok(Outcome::Deferred(why)) => {
            tracing::warn!("{why}");
            result = Err(why);
            Some("Offline — showing the last image")
        }
        Err(e) => {
            tracing::error!("{e:#}");
            result = Err(format!("{e:#}"));
            Some("Couldn't change the wallpaper")
        }
    };
    if let Some(r) = reply {
        let _ = r.send(result);
    }
    set_busy(app, false);
    refresh_now_showing(app, setter, problem);
    // Download the next Next/Random images now, so those presses are instant.
    if (applied || State::load(&state.store).random_seed.is_none())
        && let Err(e) = engine.prepare(setter)
    {
        tracing::info!("could not get the next image ready: {e:#}");
    }
}

/// Wake and screen changes nudge the worker (main thread only).
#[cfg(not(target_os = "macos"))]
fn observe_system(_app: &AppHandle) {}

/// Wake and screen changes nudge the worker (main thread only).
#[cfg(target_os = "macos")]
fn observe_system(app: &AppHandle) {
    let tx = app.state::<AppState>().tx.lock().unwrap().clone();
    let r = wallpaper::observe::observe(move |e| {
        let _ = tx.send(match e {
            wallpaper::observe::SystemEvent::Wake => Cmd::Wake,
            wallpaper::observe::SystemEvent::ScreensChanged => Cmd::Screens,
            wallpaper::observe::SystemEvent::SpaceChanged => Cmd::Refresh,
        });
    });
    if let Err(e) = r {
        tracing::warn!("cannot watch for wake and screen changes: {e}");
    }
}

/// Keep the menu's "Launch at login" tick in step.
pub(crate) fn sync_login_check(app: &AppHandle, on: bool) {
    if let Some(h) = handles(app) {
        let _ = h.login.set_checked(on);
    }
}

/// A copy of the menu handles. Never hold the mutex while touching menu
/// items: from the worker, menu calls wait for the main thread, and a menu
/// click on the main thread may be waiting for this mutex (a deadlock).
pub(crate) fn handles(app: &AppHandle) -> Option<Handles> {
    app.state::<AppState>().handles.lock().unwrap().clone()
}

fn set_busy(app: &AppHandle, busy: bool) {
    if let Some(h) = handles(app) {
        let _ = h.next.set_enabled(!busy);
        let _ = h.random.set_enabled(!busy);
        if busy {
            let _ = h.now.set_text("Changing…");
        }
    }
}

/// Update "Now showing" and "About this image" from the last change.
fn refresh_now_showing(app: &AppHandle, setter: &MainThreadSetter, problem: Option<&str>) {
    let state = app.state::<AppState>();
    let store = &state.store;
    let history = store.history().unwrap_or_default();
    // What this desktop (Space) actually shows, screen by screen.
    let current: Vec<PathBuf> = setter
        .layout()
        .map(|l| {
            l.ranked()
                .into_iter()
                .filter_map(|m| setter.current(&m.id).ok().flatten())
                .collect()
        })
        .unwrap_or_default();
    let credits: Vec<sources::Credit> = engine::images_showing(&history, &current)
        .iter()
        .filter_map(|id| store.credit(id).ok().flatten())
        .collect();
    let text = match (credits.first(), problem) {
        (_, Some(p)) => p.to_owned(),
        (Some(c), None) => {
            let more = if credits.len() > 1 {
                format!(" (+{} more)", credits.len() - 1)
            } else {
                String::new()
            };
            menu_text(&format!("{} — {}{more}", c.title, c.credit))
        }
        (None, None) if history.is_empty() => "Fetching today's image…".to_owned(),
        (None, None) => "This desktop isn't showing a NASA image".to_owned(),
    };
    *state.about_url.lock().unwrap() = credits.first().map(|c| c.source_url.to_string());
    if let Some(h) = handles(app) {
        let _ = h.now.set_text(text);
        let _ = h.about.set_enabled(!credits.is_empty());
    }
}

// ---------- main-thread bridge ----------

/// A [`WallpaperSetter`] usable from any thread: each call runs on the main
/// thread (where AppKit requires it) and the worker waits for the result.
struct MainThreadSetter {
    app: AppHandle,
}

impl MainThreadSetter {
    fn on_main<T: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn WallpaperSetter) -> Result<T, WallpaperError> + Send + 'static,
    ) -> Result<T, WallpaperError> {
        let (tx, rx) = mpsc::channel();
        self.app
            .run_on_main_thread(move || {
                let r = wallpaper::platform_setter().and_then(|s| f(s.as_ref()));
                let _ = tx.send(r);
            })
            .map_err(|e| WallpaperError::Platform(e.to_string()))?;
        rx.recv()
            .map_err(|_| WallpaperError::Platform("the app is shutting down".into()))?
    }
}

impl WallpaperSetter for MainThreadSetter {
    fn layout(&self) -> Result<Layout, WallpaperError> {
        self.on_main(|s| s.layout())
    }

    fn set(
        &self,
        monitor: &MonitorId,
        image: &Path,
        scaling: Scaling,
    ) -> Result<(), WallpaperError> {
        let (m, p) = (monitor.clone(), image.to_owned());
        self.on_main(move |s| s.set(&m, &p, scaling))
    }

    fn current(&self, monitor: &MonitorId) -> Result<Option<PathBuf>, WallpaperError> {
        let m = monitor.clone();
        self.on_main(move |s| s.current(&m))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_text_escapes_and_truncates() {
        assert_eq!(menu_text("Sun & Moon"), "Sun && Moon");
        assert_eq!(menu_text("  a \n b\t c "), "a b c");
        let long = "x".repeat(200);
        let t = menu_text(&long);
        assert_eq!(t.chars().count(), MAX_TITLE);
        assert!(t.ends_with('…'));
    }

    #[test]
    fn enum_ids_round_trip() {
        for f in [
            Frequency::Off,
            Frequency::Hourly,
            Frequency::Every3h,
            Frequency::Daily,
        ] {
            assert_eq!(from_id::<Frequency>(&enum_id(&f)), Some(f));
        }
        for m in [
            MonitorMode::Same,
            MonitorMode::PerMonitor,
            MonitorMode::Span,
        ] {
            assert_eq!(from_id::<MonitorMode>(&enum_id(&m)), Some(m));
        }
    }

    #[test]
    fn running_from_the_disk_image_or_translocated_is_misplaced() {
        assert!(is_misplaced(
            "/Volumes/NASA Wallpapers/NASA Wallpapers.app/Contents/MacOS/nasa-wallpapers"
        ));
        assert!(is_misplaced(
            "/private/var/folders/x/AppTranslocation/ABC/d/NASA Wallpapers.app/Contents/MacOS/nasa-wallpapers"
        ));
        assert!(!is_misplaced(
            "/Applications/NASA Wallpapers.app/Contents/MacOS/nasa-wallpapers"
        ));
    }
}
