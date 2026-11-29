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
}

pub mod system_cache;

#[cfg(target_os = "macos")]
pub mod observe;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::MacSetter;

/// The setter for this platform. On macOS this must be called on the main thread.
pub fn platform_setter() -> Result<Box<dyn WallpaperSetter>, WallpaperError> {
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(MacSetter::new()?))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(WallpaperError::Unsupported)
    }
}
