//! Windows: `IDesktopWallpaper` (the per-monitor wallpaper API in Explorer).
//!
//! * Monitor IDs are the device paths `IDesktopWallpaper` itself reports,
//!   so the layout keys and the keys we set with can never disagree. They are
//!   re-read on every call; never cached across display changes.
//! * Positions and sizes are physical pixels (Windows' own arrangement); the
//!   process must be per-monitor DPI aware ([`ensure_dpi_aware`]) or Windows
//!   reports scaled rectangles.
//! * `SetPosition` is one setting for every monitor, so the engine renders
//!   each screen's image at its exact pixel size with the fit already applied
//!   (as PNG: Windows recompresses JPEG wallpapers) and we always use Fill,
//!   which is then a 1:1 copy.
//! * COM is initialised per call (apartment-threaded), so the setter works
//!   on any thread, including Tauri's main thread where COM is already set up.

use std::path::{Path, PathBuf};

use display::{Layout, MonitorId, Rect, WinMonitor};
use windows::Win32::Foundation::{COLORREF, RPC_E_CHANGED_MODE};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Shell::{
    DESKTOP_WALLPAPER_POSITION, DWPOS_CENTER, DWPOS_FILL, DWPOS_FIT, DesktopWallpaper,
    IDesktopWallpaper,
};
use windows::core::{HSTRING, PWSTR};

use crate::hresult;
use crate::{Scaling, WallpaperError, WallpaperSetter};

/// Make this process per-monitor DPI aware (v2), so monitor rectangles are
/// true physical pixels. Call once, first thing in `main`. "Already set"
/// (for example by the manifest or the windowing library) is fine.
pub fn ensure_dpi_aware() {
    // SAFETY: plain Win32 call with a predefined context handle.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

pub struct WindowsSetter;

impl WindowsSetter {
    pub fn new() -> Result<Self, WallpaperError> {
        // Fail early (and clearly) if Explorer's wallpaper object is unavailable.
        with_api(|_| Ok(()))?;
        Ok(Self)
    }
}

/// Initialises COM for this call if needed and gives `f` a fresh
/// `IDesktopWallpaper`. A fresh object per call means one that died with
/// Explorer is never reused.
fn with_api<T>(
    f: impl FnOnce(&IDesktopWallpaper) -> windows::core::Result<T>,
) -> Result<T, WallpaperError> {
    // SAFETY: COM initialisation is per thread; we undo exactly what we did.
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    // S_OK or S_FALSE (already initialised the same way) must be balanced;
    // RPC_E_CHANGED_MODE (already multithreaded) must not, and works as is.
    let balance = hr.is_ok();
    if hr.is_err() && hr != RPC_E_CHANGED_MODE {
        return Err(WallpaperError::Platform(hresult::describe(hr.0)));
    }
    let result = (|| {
        // SAFETY: DesktopWallpaper is the documented coclass for this interface.
        let api: IDesktopWallpaper =
            unsafe { CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL) }
                .map_err(|e| WallpaperError::Platform(hresult::describe(e.code().0)))?;
        let out = f(&api).map_err(|e| WallpaperError::Platform(hresult::describe(e.code().0)));
        drop(api); // release before CoUninitialize
        out
    })();
    if balance {
        // SAFETY: balances the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    result
}

/// Take ownership of a COM-allocated string.
fn take_pwstr(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: a valid NUL-terminated string from the API, freed once here.
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Every attached monitor: device path and physical rectangle.
fn enumerate(api: &IDesktopWallpaper) -> windows::core::Result<Vec<WinMonitor>> {
    // SAFETY: plain COM calls on a live object.
    unsafe {
        let n = api.GetMonitorDevicePathCount()?;
        let mut out = Vec::new();
        for i in 0..n {
            let id = take_pwstr(api.GetMonitorDevicePathAt(i)?);
            if id.is_empty() {
                continue;
            }
            // Detached monitors have no rectangle (an error or an empty one).
            let Ok(r) = api.GetMonitorRECT(&HSTRING::from(id.as_str())) else {
                continue;
            };
            out.push(WinMonitor {
                id,
                rect_px: Rect::new(
                    f64::from(r.left),
                    f64::from(r.top),
                    f64::from(r.right - r.left),
                    f64::from(r.bottom - r.top),
                ),
            });
        }
        Ok(out)
    }
}

fn position(scaling: Scaling) -> DESKTOP_WALLPAPER_POSITION {
    match scaling {
        Scaling::Fill => DWPOS_FILL,
        Scaling::Fit => DWPOS_FIT,
        Scaling::Center => DWPOS_CENTER,
    }
}

/// Why one attempt failed.
enum Attempt {
    /// The monitor is not attached.
    Gone,
    /// Failed; `retry` if a second attempt (fresh monitors, fresh object) may work.
    Failed { error: WallpaperError, retry: bool },
}

/// One attempt at setting `image` on `monitor`.
fn try_set(monitor: &str, image: &Path, scaling: Scaling) -> Result<(), Attempt> {
    let path = HSTRING::from(image.as_os_str());
    let id = HSTRING::from(monitor);
    let mut found = true;
    let mut code = 0;
    let r = with_api(|api| {
        if !enumerate(api)?.iter().any(|m| m.id == monitor) {
            found = false;
            return Ok(());
        }
        // SAFETY: plain COM calls on a live object with valid strings.
        let r = unsafe {
            (|| {
                // Plain black behind anything that doesn't cover the screen.
                api.SetBackgroundColor(COLORREF(0))?;
                if api.GetPosition()? != position(scaling) {
                    api.SetPosition(position(scaling))?;
                }
                // The picture may be switched off (e.g. "Solid colour").
                let _ = api.Enable(true);
                api.SetWallpaper(&id, &path)
            })()
        };
        if let Err(e) = &r {
            code = e.code().0;
        }
        r
    });
    match r {
        Ok(()) if !found => Err(Attempt::Gone),
        Ok(()) => Ok(()),
        Err(error) => Err(Attempt::Failed {
            error,
            retry: code != 0 && hresult::classify(code).retryable(),
        }),
    }
}

impl WallpaperSetter for WindowsSetter {
    fn layout(&self) -> Result<Layout, WallpaperError> {
        let monitors = with_api(enumerate)?;
        Layout::from_windows(&monitors).map_err(|e| WallpaperError::Layout(e.to_string()))
    }

    fn set(
        &self,
        monitor: &MonitorId,
        image: &Path,
        scaling: Scaling,
    ) -> Result<(), WallpaperError> {
        if !image.is_file() {
            return Err(WallpaperError::Platform(hresult::describe(
                hresult::FILE_NOT_FOUND as i32,
            )));
        }
        // A stale monitor or a dead Explorer object gets one more try, with
        // the monitors re-read and a fresh object.
        let r = match try_set(monitor, image, scaling) {
            Err(Attempt::Failed { retry: true, .. }) => {
                std::thread::sleep(std::time::Duration::from_millis(300));
                try_set(monitor, image, scaling)
            }
            other => other,
        };
        match r {
            Ok(()) => Ok(()),
            Err(Attempt::Gone) => Err(WallpaperError::MonitorGone(monitor.clone())),
            Err(Attempt::Failed { error, .. }) => Err(error),
        }
    }

    fn current(&self, monitor: &MonitorId) -> Result<Option<PathBuf>, WallpaperError> {
        let id = HSTRING::from(monitor.as_str());
        let path = with_api(|api| {
            if !enumerate(api)?.iter().any(|m| &m.id == monitor) {
                return Ok(None);
            }
            // SAFETY: plain COM call with a valid monitor ID.
            Ok(Some(take_pwstr(unsafe { api.GetWallpaper(&id)? })))
        })?
        .ok_or_else(|| WallpaperError::MonitorGone(monitor.clone()))?;
        if path.is_empty() {
            return Ok(None); // a solid colour, or a slideshow between images
        }
        Ok(Some(PathBuf::from(hresult::strip_verbatim(&path))))
    }

    fn exact_renders(&self) -> bool {
        true
    }
}
