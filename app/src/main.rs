//! Deep Field: wallpapers from NASA imagery (unofficial). The menu-bar app.
//!
//! * Lives in the menu bar (a Dock icon only while its window is open), one
//!   copy at a time, launches at login.
//! * The menu has quick actions; everything else is in the main window
//!   ([`window`]).
//! * A worker thread owns the [`engine::Engine`] and checks the schedule every
//!   minute; all network work happens there.
//! * AppKit calls (screens, setting the wallpaper) must run on the main
//!   thread, so the worker uses [`MainThreadSetter`], which forwards each
//!   call to the main thread and waits for the answer.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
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
/// Capacity of the worker command queue; bounded so notification bursts cannot
/// grow memory without limit, and senders use `try_send` to never block the
/// main thread.
const CMD_QUEUE_CAPACITY: usize = 64;

/// What the worker can be asked to do.
pub(crate) enum Cmd {
    /// Check the schedule (also sent after a settings change).
    Tick,
    /// Immediately pick and apply the current slot's wallpaper (e.g. after
    /// switching to rotate a specific folder).
    RotateNow,
    Next,
    Random,
    /// Set a specific Library image (all screens, or one), then reply.
    SetImage {
        id: String,
        monitor: Option<String>,
        reply: mpsc::Sender<Result<(), String>>,
    },
    /// The Mac woke: check once the network is likely back.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Wake,
    /// Screens were added, removed or rearranged: check once they settle.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Screens,
    /// A check after a system event: also put our image back on any screen
    /// macOS reset to its own picture.
    Restore,
    /// The first check after a screen change: put our image back regardless.
    Reapply,
    /// Switched desktop (Space): update what the menu says is showing, and
    /// put our image on this desktop if it shows something else.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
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
    /// Added above Quit only when an app binary update is available.
    update: MenuItem<Wry>,
    /// Added above Quit only when an over-the-air catalogue update is staged.
    cat_update: MenuItem<Wry>,
}

pub(crate) struct AppState {
    tx: SyncSender<Cmd>,
    handles: Mutex<Option<Handles>>,
    /// An app update found by the last check, ready to install.
    update: Mutex<Option<tauri_plugin_updater::Update>>,
    /// A newer signed catalogue staged on disk, ready to activate on restart.
    catalogue_update: Mutex<Option<engine::fetch::CatalogueUpdate>>,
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
    if let Some(v) = engine::fetch::apply_staged_catalogue(&store) {
        tracing::info!("activated over-the-air catalogue v{v}");
    }
    let first_run = !store.root().join("settings.toml").exists();
    // Run from the disk image or a quarantined Downloads copy: launch at
    // login and updates won't work there, so ask to move it first.
    let misplaced = !cfg!(debug_assertions)
        && std::env::current_exe().is_ok_and(|p| is_misplaced(&p.to_string_lossy()));
    let (tx, rx) = mpsc::sync_channel::<Cmd>(CMD_QUEUE_CAPACITY);
    let rx = Arc::new(Mutex::new(Some(rx)));

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // Opened again while running: show the window.
            window::open(app, "collection");
        }))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            None::<Vec<&str>>,
        ))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(AppState {
            tx,
            handles: Mutex::new(None),
            update: Mutex::new(None),
            catalogue_update: Mutex::new(None),
            store: store.clone(),
        })
        .invoke_handler(tauri::generate_handler![
            settings::get_view,
            settings::save_settings,
            settings::rotate_folder,
            settings::set_login,
            settings::clear_downloads,
            settings::open_link,
            settings::quit_app,
            settings::now_showing,
            settings::next_image,
            settings::random_image,
            settings::check_updates,
            settings::install_update,
            settings::check_catalogue_update,
            settings::restart_to_update_catalogue,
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
            library::library_create_folder,
            library::library_rename_folder,
            library::library_delete_folder,
            library::library_folder_add,
            library::library_folder_remove,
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
            }
            build_tray(app.handle())?;
            observe_system(app.handle());
            updater::start(app.handle());
            if first_run {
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
    let cat_update = MenuItem::with_id(
        app,
        "cat_update",
        "New collection — Restart to update",
        true,
        None::<&str>,
    )?;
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

    TrayIconBuilder::with_id("main")
        .icon_templated(tauri::image::Image::from_bytes(include_bytes!(
            "../icons/tray-template.png"
        ))?)
        .tooltip("Deep Field")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| on_menu(app, event.id.as_ref()))
        .build(app)?;

    *state.handles.lock().unwrap() = Some(Handles {
        menu,
        now,
        next,
        random,
        freq,
        freq_menu,
        update,
        cat_update,
    });
    Ok(())
}

fn on_menu(app: &AppHandle, id: &str) {
    let state = app.state::<AppState>();
    let send = |c: Cmd| {
        let _ = state.tx.try_send(c);
    };
    match id {
        "now" => window::open(app, "collection"),
        "next" => send(Cmd::Next),
        "random" => send(Cmd::Random),
        "open" => window::open(app, "collection"),
        "update" => updater::clicked(app),
        "cat_update" => updater::restart_for_catalogue(app),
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
    let _ = state.tx.try_send(Cmd::Tick);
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
    let engine = match Engine::new_staged(state.store.clone()) {
        Ok(e) => e,
        Err(e) => {
            tracing::error!("cannot start: {e:#}");
            return;
        }
    };
    let setter = MainThreadSetter { app: app.clone() };
    refresh_now_showing(&app, &setter, None);
    let mut cmd = Some(Cmd::Restore); // check right away at launch
    // Checks due soon after a system event. macOS can swap the wallpaper for
    // its own a while after a monitor change, so look more than once.
    let mut checks: Vec<(Instant, Cmd)> = Vec::new();
    loop {
        match cmd.take() {
            Some(Cmd::Wake) => {
                tracing::info!("wake or unlock; checking the wallpaper");
                merge_checks(&mut checks, plan(WAKE_CHECKS));
            }
            Some(Cmd::Screens) => {
                tracing::info!("screens changed; checking the wallpaper");
                merge_checks(&mut checks, plan(SCREEN_CHECKS));
            }
            Some(Cmd::Refresh) => {
                refresh_now_showing(&app, &setter, None);
                window::desktop_changed(&app);
                if checks.is_empty() {
                    merge_checks(&mut checks, plan(SPACE_CHECKS));
                }
            }
            Some(c) => run_once(&app, &engine, &setter, c),
            None => {}
        }

        // Wait for a menu action, a pending system check or the next minute.
        let secs = 60 - u64::from(Local::now().second()).min(59);
        let mut wait = Duration::from_secs(secs);
        if let Some((t, _)) = checks.first() {
            wait = wait.min(t.saturating_duration_since(Instant::now()));
        }
        cmd = match rx.recv_timeout(wait) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                let due = checks.iter().position(|(t, _)| *t > now);
                let due: Vec<_> = checks.drain(..due.unwrap_or(checks.len())).collect();
                Some(pick_due(due))
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
    }
}

/// `(delay_seconds, force_reapply)` checks after system events.
///
/// External monitors (especially USB-C / DisplayPort ultrawides) can take
/// several seconds to finish negotiating, and macOS WallpaperAgent can reset
/// the desktop several seconds *after* the display event while reporting a
/// stale URL. Two forced re-applies (using fresh hardlink paths) followed by
/// read-back checks catch both immediate and delayed resets.
const WAKE_CHECKS: &[(f32, bool)] = &[(1.5, true), (7.0, false), (25.0, false)];
const SCREEN_CHECKS: &[(f32, bool)] = &[
    (1.0, true),
    (4.5, true),
    (12.0, false),
    (30.0, false),
    (60.0, false),
];
const SPACE_CHECKS: &[(f32, bool)] = &[(0.5, false), (2.5, false)];

/// Minimum spacing between merged checks; closer events coalesce, keeping
/// `Reapply` over `Restore`.
const CHECK_COALESCE: Duration = Duration::from_millis(750);

fn plan(schedule: &[(f32, bool)]) -> Vec<(Instant, Cmd)> {
    plan_from(Instant::now(), schedule)
}

fn plan_from(now: Instant, schedule: &[(f32, bool)]) -> Vec<(Instant, Cmd)> {
    schedule
        .iter()
        .map(|&(secs, reapply)| {
            let cmd = if reapply { Cmd::Reapply } else { Cmd::Restore };
            (now + Duration::from_secs_f32(secs), cmd)
        })
        .collect()
}

/// Merge new checks into an existing schedule without dropping pending
/// re-applies or longer follow-up checks.
fn merge_checks(existing: &mut Vec<(Instant, Cmd)>, incoming: Vec<(Instant, Cmd)>) {
    existing.extend(incoming);
    existing.sort_by_key(|(t, _)| *t);
    let mut merged: Vec<(Instant, Cmd)> = Vec::with_capacity(existing.len());
    for (t, c) in existing.drain(..) {
        if let Some((last_t, last_c)) = merged.last_mut()
            && t.saturating_duration_since(*last_t) <= CHECK_COALESCE
        {
            if matches!(c, Cmd::Reapply) {
                *last_c = Cmd::Reapply;
            }
            continue;
        }
        merged.push((t, c));
    }
    *existing = merged;
}

/// Choose the strongest command from due checks (or `Cmd::Tick` when none were due).
fn pick_due(due: Vec<(Instant, Cmd)>) -> Cmd {
    if due.is_empty() {
        return Cmd::Tick;
    }
    if due.iter().any(|(_, c)| matches!(c, Cmd::Reapply)) {
        Cmd::Reapply
    } else {
        Cmd::Restore
    }
}

/// Handle one Tick/Next/Random/Restore/Reapply/RotateNow.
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
        Cmd::RotateNow => (Request::Now, true),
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
        Cmd::Restore => (Request::Restore, false),
        Cmd::Reapply => (Request::Reapply, false),
        Cmd::Tick if engine.needs_safety_restore(setter) => (Request::Restore, false),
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

/// Wake, unlock and screen changes nudge the worker (main thread only).
#[cfg(target_os = "macos")]
fn observe_system(app: &AppHandle) {
    let tx = app.state::<AppState>().tx.clone();
    let r = wallpaper::observe::observe(move |e| {
        let cmd = match e {
            wallpaper::observe::SystemEvent::Wake
            | wallpaper::observe::SystemEvent::ScreensWake
            | wallpaper::observe::SystemEvent::SessionActive => Cmd::Wake,
            wallpaper::observe::SystemEvent::ScreensChanged => Cmd::Screens,
            wallpaper::observe::SystemEvent::SpaceChanged => Cmd::Refresh,
        };
        let _ = tx.try_send(cmd);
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
    fn screen_and_wake_plans_reapply_and_merge_without_dropping_reapply() {
        let t0 = Instant::now();
        let screen = plan_from(t0, SCREEN_CHECKS);
        assert!(matches!(screen[0].1, Cmd::Reapply));
        assert!(matches!(screen[1].1, Cmd::Reapply));
        assert!(screen[2..].iter().all(|(_, c)| matches!(c, Cmd::Restore)));

        let wake = plan_from(t0, WAKE_CHECKS);
        assert!(matches!(wake[0].1, Cmd::Reapply));
        assert!(wake[1..].iter().all(|(_, c)| matches!(c, Cmd::Restore)));

        // Merging a wake shortly after a screen change preserves pending
        // re-applies and the longer 60s screen follow-up check.
        let mut checks = screen;
        merge_checks(
            &mut checks,
            plan_from(t0 + Duration::from_millis(200), WAKE_CHECKS),
        );
        assert!(matches!(checks[0].1, Cmd::Reapply));
        assert!(checks.last().unwrap().0 >= t0 + Duration::from_secs(60));

        // Coalescing a Restore and Reapply at the same instant keeps Reapply.
        let mut duo = vec![(t0, Cmd::Restore)];
        merge_checks(
            &mut duo,
            vec![(t0 + Duration::from_millis(100), Cmd::Reapply)],
        );
        assert_eq!(duo.len(), 1);
        assert!(matches!(duo[0].1, Cmd::Reapply));

        assert!(matches!(pick_due(vec![]), Cmd::Tick));
        assert!(matches!(
            pick_due(vec![(t0, Cmd::Restore), (t0, Cmd::Reapply)]),
            Cmd::Reapply
        ));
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
