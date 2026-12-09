//! Setting the desktop picture, behind a platform-neutral trait.

use std::path::{Path, PathBuf};

use display::{Layout, MonitorId};

#[derive(Debug, thiserror::Error)]
pub enum WallpaperError {
    #[error("must be called on the main thread")]
    NotMainThread,
    #[error("monitor {0} is no longer connected")]
    MonitorGone(MonitorId),
    #[error("could not read the monitor layout: {0}")]
    Layout(String),
    #[error("the system refused to set the wallpaper: {0}")]
    Platform(String),
    #[error("not supported on this platform")]
    Unsupported,
}

/// How the system should fit the original image to a screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scaling {
    /// Cover the screen, cropping the overflow (centred).
    Fill,
    /// Show the whole image, with plain bars where it doesn't reach.
    Fit,
    /// Actual size, centred.
    Center,
}

/// A system event worth reacting to. Not every platform reports every one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemEvent {
    /// Woke from sleep: check once the network is likely back.
    Wake,
    /// Screens were added, removed, rearranged or changed resolution.
    ScreensChanged,
    /// Switched desktop (macOS Space): refresh what the menu says is showing.
    SpaceChanged,
    /// The session was unlocked (Windows): check, as after a wake.
    Unlock,
    /// The system switched between light and dark (Windows: the tray icon).
    ThemeChanged,
    /// The desktop picture changed, by us or the user (Windows): refresh
    /// what the menu says is showing.
    WallpaperChanged,
}

/// Sets wallpapers per monitor. Implementations are not `Send`: on macOS all
/// calls must happen on the main thread.
pub trait WallpaperSetter {
    /// The current monitors.
    fn layout(&self) -> Result<Layout, WallpaperError>;
    /// Set `image` (an absolute path to an image file) on one monitor.
    fn set(
        &self,
        monitor: &MonitorId,
        image: &Path,
        scaling: Scaling,
    ) -> Result<(), WallpaperError>;
    /// The file currently shown on a monitor, if it is a file.
    fn current(&self, monitor: &MonitorId) -> Result<Option<PathBuf>, WallpaperError>;
    /// Whether every screen needs its own image rendered at its exact pixel
    /// size with the fit already applied, set with [`Scaling::Fill`]. True on
    /// Windows, where the fit is one setting for all monitors and JPEGs are
    /// recompressed; macOS scales the original itself.
    fn exact_renders(&self) -> bool {
        cfg!(windows)
    }
}

pub mod hresult;
pub mod system_cache;
pub mod winmsg;

#[cfg(target_os = "macos")]
pub mod observe;
#[cfg(windows)]
#[path = "observe_windows.rs"]
pub mod observe;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{WindowsSetter, ensure_dpi_aware};

/// Per-process setup before any monitor or wallpaper call: on Windows, per-
/// monitor DPI awareness (so monitor sizes are physical pixels). Call first
/// thing in `main`.
pub fn prepare_process() {
    #[cfg(windows)]
    ensure_dpi_aware();
}

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::MacSetter;

/// The setter for this platform. On macOS this must be called on the main
/// thread; on Windows any thread works.
pub fn platform_setter() -> Result<Box<dyn WallpaperSetter>, WallpaperError> {
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(MacSetter::new()?))
    }
    #[cfg(windows)]
    {
        Ok(Box::new(WindowsSetter::new()?))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        Err(WallpaperError::Unsupported)
    }
}
