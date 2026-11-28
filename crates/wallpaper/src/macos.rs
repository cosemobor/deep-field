//! macOS: `NSWorkspace setDesktopImageURL:forScreen:options:error:`.
//!
//! Only the Space each screen is currently showing changes; there is no API to
//! set every Space (re-applying on Space switches comes with the menu-bar app).
//! macOS caches wallpapers by file path, so callers must pass a new path for
//! new content. The original file is set as-is; macOS does the scaling.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

use display::{Layout, MacScreen, MonitorId, Rect};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSColor, NSScreen, NSWorkspace, NSWorkspaceDesktopImageAllowClippingKey,
    NSWorkspaceDesktopImageFillColorKey, NSWorkspaceDesktopImageScalingKey,
};
use objc2_core_foundation::{CFRetained, CFUUID};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};

use crate::{Scaling, WallpaperError, WallpaperSetter};

/// `NSImageScaling` values.
const SCALE_NONE: u64 = 2;
const SCALE_PROPORTIONALLY_UP_OR_DOWN: u64 = 3;

#[link(name = "ColorSync", kind = "framework")]
unsafe extern "C" {
    /// Stable per-display UUID (survives reboots and port changes, unlike the
    /// numeric display ID). Returns a +1 CFUUIDRef or NULL.
    fn CGDisplayCreateUUIDFromDisplayID(display: u32) -> *mut c_void;
}

pub struct MacSetter {
    mtm: MainThreadMarker,
}

impl MacSetter {
    /// Must be called on the main thread.
    pub fn new() -> Result<Self, WallpaperError> {
        Ok(Self {
            mtm: MainThreadMarker::new().ok_or(WallpaperError::NotMainThread)?,
        })
    }

    fn screens(&self) -> Vec<(MonitorId, Retained<NSScreen>)> {
        NSScreen::screens(self.mtm)
            .iter()
            .map(|s| (screen_id(&s), s))
            .collect()
    }

    fn screen(&self, monitor: &MonitorId) -> Result<Retained<NSScreen>, WallpaperError> {
        self.screens()
            .into_iter()
            .find(|(id, _)| id == monitor)
            .map(|(_, s)| s)
            .ok_or_else(|| WallpaperError::MonitorGone(monitor.clone()))
    }
}

fn display_number(screen: &NSScreen) -> Option<u32> {
    let desc = screen.deviceDescription();
    let key = NSString::from_str("NSScreenNumber");
    let value = desc.objectForKey(&key)?;
    let num = value.downcast::<NSNumber>().ok()?;
    Some(num.unsignedIntValue())
}

fn screen_id(screen: &NSScreen) -> MonitorId {
    let Some(n) = display_number(screen) else {
        return "unknown".into();
    };
    // SAFETY: documented C function; the returned CFUUIDRef is owned (+1).
    let raw = unsafe { CGDisplayCreateUUIDFromDisplayID(n) };
    match NonNull::new(raw.cast::<CFUUID>()) {
        Some(ptr) => {
            // SAFETY: non-null, +1 retained CFUUID.
            let uuid: CFRetained<CFUUID> = unsafe { CFRetained::from_raw(ptr) };
            CFUUID::new_string(None, Some(&uuid))
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("display-{n}"))
        }
        None => format!("display-{n}"),
    }
}

impl WallpaperSetter for MacSetter {
    fn layout(&self) -> Result<Layout, WallpaperError> {
        let screens: Vec<MacScreen> = self
            .screens()
            .into_iter()
            .map(|(id, s)| {
                let f = s.frame();
                MacScreen {
                    id,
                    frame: Rect::new(f.origin.x, f.origin.y, f.size.width, f.size.height),
                    scale: s.backingScaleFactor(),
                    px_size: None,
                }
            })
            .collect();
        Layout::from_macos(&screens).map_err(|e| WallpaperError::Layout(e.to_string()))
    }

    fn set(
        &self,
        monitor: &MonitorId,
        image: &Path,
        scaling: Scaling,
    ) -> Result<(), WallpaperError> {
        let screen = self.screen(monitor)?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(&image.to_string_lossy()));
        let (scale, clip) = match scaling {
            Scaling::Fill => (SCALE_PROPORTIONALLY_UP_OR_DOWN, true),
            Scaling::Fit => (SCALE_PROPORTIONALLY_UP_OR_DOWN, false),
            Scaling::Center => (SCALE_NONE, false),
        };
        let scale = NSNumber::new_u64(scale);
        let clip = NSNumber::new_bool(clip);
        let black = NSColor::blackColor();
        // SAFETY: static option keys provided by AppKit.
        let options: Retained<NSDictionary<NSString, AnyObject>> = unsafe {
            NSDictionary::from_slices(
                &[
                    NSWorkspaceDesktopImageScalingKey,
                    NSWorkspaceDesktopImageAllowClippingKey,
                    NSWorkspaceDesktopImageFillColorKey,
                ],
                &[scale.as_ref(), clip.as_ref(), black.as_ref()],
            )
        };
        let workspace = NSWorkspace::sharedWorkspace();
        // SAFETY: valid file URL, live screen, and a dictionary with the documented key/value types.
        unsafe { workspace.setDesktopImageURL_forScreen_options_error(&url, &screen, &options) }
            .map_err(|e| WallpaperError::Platform(e.localizedDescription().to_string()))
    }

    fn current(&self, monitor: &MonitorId) -> Result<Option<PathBuf>, WallpaperError> {
        let screen = self.screen(monitor)?;
        let url = NSWorkspace::sharedWorkspace().desktopImageURLForScreen(&screen);
        Ok(url
            .and_then(|u| u.path())
            .map(|p| PathBuf::from(p.to_string())))
    }
}
