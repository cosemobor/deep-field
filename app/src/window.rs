//! The main window: the collection, search, the current image with its
//! crop, and settings, in one place. Created on demand and destroyed on close (its
//! memory goes with it). While it is open the app shows a Dock icon and
//! takes part in ⌘-Tab, so the window is easy to find and standard ⌘
//! shortcuts work; on close it returns to menu-bar only.

use serde::{Deserialize, Serialize};
#[cfg(target_os = "macos")]
use tauri::ActivationPolicy;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, WebviewUrl, WebviewWindowBuilder,
    WindowEvent,
};

use crate::AppState;

pub const LABEL: &str = "main";

/// Sections of the window ("collection", "settings").
pub fn open(app: &AppHandle, view: &str) {
    open_page(app, &format!("index.html?view={view}"), view);
}

/// First run: Now showing with the welcome banner.
pub fn open_welcome(app: &AppHandle) {
    open_page(app, "index.html?view=collection&welcome=1", "collection");
}

/// The "move me to Applications" page (the app doesn't start otherwise).
pub fn open_move(app: &AppHandle) {
    open_page(app, "index.html?move=1", "");
}

fn open_page(app: &AppHandle, page: &str, view: &str) {
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(ActivationPolicy::Regular);
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        if !view.is_empty() {
            let _ = w.emit("navigate", view);
        }
        return;
    }
    let saved = Placement::load(app);
    let mut b = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App(page.into()))
        .title("Deep Field")
        .min_inner_size(820.0, 540.0)
        .focused(true);
    b = match saved {
        Some(p) => b.inner_size(p.w, p.h).position(p.x, p.y),
        None => b.inner_size(1180.0, 780.0).center(),
    };
    match b.build() {
        Ok(w) => {
            let _ = w.set_focus();
            let handle = app.clone();
            w.on_window_event(move |e| match e {
                WindowEvent::Moved(_) | WindowEvent::Resized(_) => Placement::save(&handle),
                WindowEvent::Destroyed => {
                    // Back to menu-bar only.
                    #[cfg(target_os = "macos")]
                    let _ = handle.set_activation_policy(ActivationPolicy::Accessory);
                }
                _ => {}
            });
        }
        Err(e) => tracing::error!("cannot open the window: {e}"),
    }
}

/// Where the window was, in logical points.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Placement {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Placement {
    fn path(app: &AppHandle) -> std::path::PathBuf {
        app.state::<AppState>().store.root().join("window.json")
    }

    /// The saved placement, if it is still on a connected screen.
    fn load(app: &AppHandle) -> Option<Placement> {
        let p: Placement = serde_json::from_slice(&std::fs::read(Self::path(app)).ok()?).ok()?;
        let on_screen = app.available_monitors().ok()?.iter().any(|m| {
            let s = m.scale_factor();
            let pos = m.position().to_logical::<f64>(s);
            let size = m.size().to_logical::<f64>(s);
            p.x + 80.0 > pos.x
                && p.x < pos.x + size.width - 80.0
                && p.y >= pos.y - 10.0
                && p.y < pos.y + size.height - 80.0
        });
        (on_screen && p.w >= 400.0 && p.h >= 300.0).then_some(p)
    }

    fn save(app: &AppHandle) {
        let Some(w) = app.get_webview_window(LABEL) else {
            return;
        };
        let (Ok(pos), Ok(size), Ok(scale)) = (w.outer_position(), w.inner_size(), w.scale_factor())
        else {
            return;
        };
        let pos: LogicalPosition<f64> = pos.to_logical(scale);
        let size: LogicalSize<f64> = size.to_logical(scale);
        let p = Placement {
            x: pos.x,
            y: pos.y,
            w: size.width,
            h: size.height,
        };
        if let Ok(json) = serde_json::to_vec(&p) {
            let _ = store::write_atomic(&Self::path(app), &json);
        }
    }
}

/// You switched desktop (Space): the window shows that desktop's image.
pub fn desktop_changed(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.emit("desktop-changed", ());
    }
}

/// Tell the window something changed (settings, what's showing, updates).
pub fn changed(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.emit("state-changed", ());
    }
}
