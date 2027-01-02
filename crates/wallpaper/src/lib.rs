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

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) mod throttle {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// Minimum-interval gate used to rate-limit unauthenticated distributed
    /// notifications (such as `com.apple.screenIsUnlocked`).
    pub(crate) struct Cooldown {
        interval: Duration,
        last: Mutex<Option<Instant>>,
    }

    impl Cooldown {
        pub(crate) fn new(interval: Duration) -> Self {
            Self {
                interval,
                last: Mutex::new(None),
            }
        }

        #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
        pub(crate) fn allow(&self) -> bool {
            self.allow_at(Instant::now())
        }

        pub(crate) fn allow_at(&self, now: Instant) -> bool {
            let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = *last
                && now.saturating_duration_since(prev) < self.interval
            {
                return false;
            }
            *last = Some(now);
            true
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn cooldown_drops_bursts_and_allows_after_interval() {
            let cd = Cooldown::new(Duration::from_secs(15));
            let t0 = Instant::now();
            assert!(cd.allow_at(t0));
            assert!(!cd.allow_at(t0 + Duration::from_secs(1)));
            assert!(!cd.allow_at(t0 + Duration::from_secs(14)));
            assert!(cd.allow_at(t0 + Duration::from_secs(15)));
            assert!(!cd.allow_at(t0 + Duration::from_secs(20)));

            let live = Cooldown::new(Duration::from_secs(60));
            assert!(live.allow());
            assert!(!live.allow());
        }
    }
}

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
