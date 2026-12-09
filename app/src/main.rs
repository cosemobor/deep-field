//! Deep Field: wallpapers from NASA imagery (unofficial). The menu-bar app
//! (on Windows, the system-tray app).
//!
//! * Lives in the menu bar (a Dock icon only while its window is open), one
//!   copy at a time, launches at login. On Windows it lives in the tray:
//!   left-click opens the window, right-click shows the menu.
//! * The menu has quick actions; everything else is in the main window
//!   ([`window`]).
//! * A worker thread owns the [`engine::Engine`] and checks the schedule every
//!   minute; all network work happens there.
//! * AppKit calls (screens, setting the wallpaper) must run on the main
//!   thread, so the worker uses [`MainThreadSetter`], which forwards each
//!   call to the main thread and waits for the answer. (Windows doesn't need
//!   that, but the same path keeps one code path for both.)

// No console window behind the app on Windows (release builds).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{Local, Timelike, Utc};
use display::{Layout, MonitorId};
use engine::{Engine, Manual, Options, Outcome, Request, State};
use scheduler::Frequency;
use store::Store;
#[cfg(target_os = "macos")]
use tauri::ActivationPolicy;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, RunEvent, Wry};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use wallpaper::{Scaling, WallpaperError, WallpaperSetter};

mod library;
mod settings;
mod updater;
mod window;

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
pub(crate) struct Handles {
    menu: Menu<Wry>,
    now: MenuItem<Wry>,
    next: MenuItem<Wry>,
    random: MenuItem<Wry>,
    freq: Vec<(Frequency, CheckMenuItem<Wry>)>,
    freq_menu: Submenu<Wry>,
    /// Added above Quit only when an update is available.
    update: MenuItem<Wry>,
}

pub(crate) struct AppState {
    tx: Mutex<Sender<Cmd>>,
    handles: Mutex<Option<Handles>>,
    /// An update found by the last check, ready to install.
    update: Mutex<Option<tauri_plugin_updater::Update>>,
    store: Store,
}

/// Passed by the login item on Windows: started at sign-in, so never open a window.
const MINIMIZED: &str = "--minimized";

fn main() {
    // Windows: physical-pixel monitor sizes (no-op elsewhere).
    wallpaper::prepare_process();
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
    let at_login = std::env::args().any(|a| a == MINIMIZED);
    let (tx, rx) = mpsc::channel::<Cmd>();
    let rx = Arc::new(Mutex::new(Some(rx)));

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // Opened again while running: show the window.
            window::open(app, "collection");
        }))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            login_args(),
        ))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(AppState {
            tx: Mutex::new(tx),
            handles: Mutex::new(None),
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
            settings::now_showing,
            settings::next_image,
            settings::random_image,
            settings::check_updates,
            settings::install_update,
            settings::show_view,
            library::library_screens,
            library::library_categories,
            library::library_collection,
            library::library_search,
            library::library_missions,
            library::library_dims,
            library::library_set,
            library::library_focus,
            library::library_add_pick,
            library::library_remove_pick,
        ])
        .manage(library::LibraryState::new().expect("cannot start the HTTP client"))
        .register_uri_scheme_protocol("thumb", |ctx, req| {
            // History thumbnails: thumb://localhost/<image id>
            let id = percent_decode(req.uri().path().trim_start_matches('/'));
            let path = ctx.app_handle().state::<AppState>().store.thumb_path(&id);
            let resp = tauri::http::Response::builder();
            match std::fs::read(path) {
                Ok(bytes) => resp
                    .header("Content-Type", "image/jpeg")
                    .header("Cache-Control", "max-age=3600")
                    .body(bytes),
                Err(_) => resp.status(404).body(Vec::new()),
            }
            .expect("valid response")
        })
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(ActivationPolicy::Accessory);
            if misplaced {
                window::open_move(app.handle());
                return Ok(());
            }
            if first_run {
                // Launch at login is on by default (disclosed in the menu).
                let _ = app.autolaunch().enable();
                let _ = store.save_settings(&store.settings().unwrap_or_default());
            } else if cfg!(windows) && app.autolaunch().is_enabled().unwrap_or(false) {
                // The Run key stores the exe path: rewrite it in case an
                // update or reinstall moved the app.
                let _ = app.autolaunch().enable();
            }
            build_tray(app.handle())?;
            observe_system(app.handle());
            updater::start(app.handle());
            if first_run && !at_login {
                window::open_welcome(app.handle());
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

/// Arguments the login item starts the app with.
fn login_args() -> Option<Vec<&'static str>> {
    cfg!(windows).then(|| vec![MINIMIZED])
}

/// Running from somewhere macOS won't let it stay: a mounted disk image or
/// a translocated (quarantined, unmoved) copy.
fn is_misplaced(exe: &str) -> bool {
    exe.contains("/AppTranslocation/") || exe.starts_with("/Volumes/")
}

/// Decode %XX escapes in a URL path segment.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && i + 3 <= b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------- menu ----------

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let state = app.state::<AppState>();
    let settings = state.store.settings().unwrap_or_default();

    let now = MenuItem::with_id(app, "now", "Fetching today's image…", false, None::<&str>)?;
    let next = MenuItem::with_id(app, "next", "Next image", true, None::<&str>)?;
    let random = MenuItem::with_id(app, "random", "Random image", true, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", "Browse images…", true, None::<&str>)?;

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
        freq_label(settings.frequency),
        true,
        &freq
            .iter()
            .map(|(_, i)| i as &dyn tauri::menu::IsMenuItem<Wry>)
            .collect::<Vec<_>>(),
    )?;
    let update = MenuItem::with_id(app, "update", "Update available", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit Deep Field", true, None::<&str>)?;
    let sep = || PredefinedMenuItem::separator(app);

    let menu = Menu::with_items(
        app,
        &[
            &now,
            &next,
            &random,
            &open,
            &sep()?,
            &freq_menu,
            &sep()?,
            &quit,
        ],
    )?;

    let tray = TrayIconBuilder::with_id(TRAY)
        .tooltip("Deep Field")
        .menu(&menu)
        .on_menu_event(|app, event| on_menu(app, event.id.as_ref()));
    // macOS: a template image (the menu bar tints it) and the menu on click.
    #[cfg(not(windows))]
    let tray = tray
        .icon_templated(tauri::image::Image::from_bytes(include_bytes!(
            "../icons/tray-template.png"
        ))?)
        .show_menu_on_left_click(true);
    // Windows: an icon to suit the taskbar's theme; left-click opens the
    // window, right-click shows the menu (Windows' own convention).
    #[cfg(windows)]
    let tray = tray
        .icon(tray_icon()?)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Left,
                button_state: tauri::tray::MouseButtonState::Up,
                ..
            } = event
            {
                window::open(tray.app_handle(), "collection");
            }
        });
    tray.build(app)?;

    *state.handles.lock().unwrap() = Some(Handles {
        menu,
        now,
        next,
        random,
        freq,
        freq_menu,
        update,
    });
    Ok(())
}

const TRAY: &str = "main";

/// The tray icon for the taskbar's current theme: dark on a light taskbar,
/// white on a dark one.
#[cfg(windows)]
fn tray_icon() -> tauri::Result<tauri::image::Image<'static>> {
    tauri::image::Image::from_bytes(if wallpaper::observe::taskbar_is_light() {
        include_bytes!("../icons/tray-dark.png")
    } else {
        include_bytes!("../icons/tray-light.png")
    })
}

/// Light/dark changed: swap the tray icon.
#[cfg(windows)]
fn retheme_tray(app: &AppHandle) {
    if let (Some(tray), Ok(icon)) = (app.tray_by_id(TRAY), tray_icon()) {
        let _ = tray.set_icon(Some(icon));
    }
}

fn on_menu(app: &AppHandle, id: &str) {
    let state = app.state::<AppState>();
    let send = |c: Cmd| {
        let _ = state.tx.lock().unwrap().send(c);
    };
    match id {
        "now" => window::open(app, "collection"),
        "next" => send(Cmd::Next),
        "random" => send(Cmd::Random),
        "open" => window::open(app, "collection"),
        "update" => updater::clicked(app),
        "quit" => app.exit(0),
        other => {
            if let Some(f) = other.strip_prefix("freq:") {
                update_settings(app, |s| {
                    if let Some(v) = from_id(f) {
                        s.frequency = v;
                    }
                });
            }
        }
    }
}

/// Change settings, refresh the menu and window, and let the worker re-apply.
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
        let _ = h.freq_menu.set_text(freq_label(s.frequency));
    }
    window::changed(app);
    let _ = state.tx.lock().unwrap().send(Cmd::Tick);
}

/// The automatic-change submenu's title, showing the current setting.
fn freq_label(f: Frequency) -> &'static str {
    match f {
        Frequency::Off => "Automatic change: Off",
        Frequency::Hourly => "Automatic change: Hourly",
        Frequency::Every3h => "Automatic change: Every 3 hours",
        Frequency::Daily => "Automatic change: Daily",
    }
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
            Some(Cmd::Refresh) => {
                refresh_now_showing(&app, &setter, None);
                window::desktop_changed(&app);
            }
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

/// Wake and screen changes nudge the worker.
#[cfg(not(any(target_os = "macos", windows)))]
fn observe_system(_app: &AppHandle) {}

/// Wake and screen changes nudge the worker (call on the main thread).
#[cfg(any(target_os = "macos", windows))]
fn observe_system(app: &AppHandle) {
    use wallpaper::SystemEvent as E;
    let tx = app.state::<AppState>().tx.lock().unwrap().clone();
    #[cfg(windows)]
    let handle = app.clone();
    let r = wallpaper::observe::observe(move |e| {
        let cmd = match e {
            // An unlock is like a wake: the network may have been away too.
            E::Wake | E::Unlock => Cmd::Wake,
            E::ScreensChanged => Cmd::Screens,
            E::SpaceChanged | E::WallpaperChanged => Cmd::Refresh,
            E::ThemeChanged => {
                #[cfg(windows)]
                retheme_tray(&handle);
                return;
            }
        };
        let _ = tx.send(cmd);
    });
    if let Err(e) = r {
        tracing::warn!("cannot watch for wake and screen changes: {e}");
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

/// Update the menu's "Now showing" line (and tell the window).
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
    if let Some(h) = handles(app) {
        let _ = h.now.set_text(text);
        // Clicking what's showing opens it in the window.
        let _ = h.now.set_enabled(!credits.is_empty());
    }
    window::changed(app);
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
    use store::MonitorMode;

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
    fn percent_decoding() {
        assert_eq!(percent_decode("iotd%3Aa%20b%2Fc"), "iotd:a b/c");
        assert_eq!(percent_decode("PIA1%"), "PIA1%");
        assert_eq!(percent_decode("a%41"), "aA");
        assert_eq!(percent_decode("%é1"), "%é1");
    }

    #[test]
    fn running_from_the_disk_image_or_translocated_is_misplaced() {
        assert!(is_misplaced(
            "/Volumes/Deep Field/Deep Field.app/Contents/MacOS/deep-field"
        ));
        assert!(is_misplaced(
            "/private/var/folders/x/AppTranslocation/ABC/d/Deep Field.app/Contents/MacOS/deep-field"
        ));
        assert!(!is_misplaced(
            "/Applications/Deep Field.app/Contents/MacOS/deep-field"
        ));
    }
}
