//! Windows system events, from a hidden top-level window on its own thread
//! (top-level, not message-only: `WM_DISPLAYCHANGE` and `WM_SETTINGCHANGE`
//! are broadcast to top-level windows only).
//!
//! * `WM_DISPLAYCHANGE` → [`SystemEvent::ScreensChanged`]
//! * resume from sleep (`WM_POWERBROADCAST`, also on Modern Standby
//!   machines through `RegisterSuspendResumeNotification`) → [`SystemEvent::Wake`]
//! * session unlock (`WM_WTSSESSION_CHANGE`) → [`SystemEvent::Unlock`]
//! * light/dark change (`WM_SETTINGCHANGE` "ImmersiveColorSet") → [`SystemEvent::ThemeChanged`]
//! * desktop picture changed (`WM_SETTINGCHANGE` `SPI_SETDESKWALLPAPER`) →
//!   [`SystemEvent::WallpaperChanged`]
//!
//! Events are only reported; the receiver debounces and decides.

use std::sync::OnceLock;

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::RegisterSuspendResumeNotification;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DispatchMessageW, GetMessageW,
    MSG, RegisterClassExW, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WNDCLASSEXW,
};
use windows::core::{PCWSTR, w};

pub use crate::SystemEvent;
use crate::WallpaperError;
use crate::winmsg::{WM_POWERBROADCAST, WM_SETTINGCHANGE, classify};

type Handler = Box<dyn Fn(SystemEvent) + Send + Sync>;
static HANDLER: OnceLock<Handler> = OnceLock::new();

/// Call `on_event` (on a background thread) for each event, for the life of
/// the process. Only the first call in a process installs a handler.
pub fn observe(
    on_event: impl Fn(SystemEvent) + Send + Sync + 'static,
) -> Result<(), WallpaperError> {
    if HANDLER.set(Box::new(on_event)).is_err() {
        return Ok(());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("system-events".into())
        .spawn(move || {
            // SAFETY: standard window-class registration and message loop;
            // the window lives on this thread for the life of the process.
            unsafe {
                let hwnd = match create_window() {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        return;
                    }
                };
                // Best effort: unlock and Modern Standby resume notifications.
                let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
                let _ =
                    RegisterSuspendResumeNotification(HANDLE(hwnd.0), DEVICE_NOTIFY_WINDOW_HANDLE);
                let _ = tx.send(Ok(()));
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        })
        .map_err(|e| WallpaperError::Platform(e.to_string()))?;
    rx.recv()
        .map_err(|_| WallpaperError::Platform("the event thread stopped".into()))?
}

unsafe fn create_window() -> Result<HWND, WallpaperError> {
    let err = |e: windows::core::Error| WallpaperError::Platform(e.message());
    // SAFETY: documented calls; the class name and title are static strings.
    unsafe {
        let module = GetModuleHandleW(None).map_err(err)?;
        let class = w!("DeepFieldSystemEvents");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: module.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        // Never shown: no WS_VISIBLE, zero size.
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("Deep Field"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module.into()),
            None,
        )
        .map_err(err)
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let setting = if msg == WM_SETTINGCHANGE && lparam.0 != 0 {
        // SAFETY: for WM_SETTINGCHANGE a non-zero lParam is a NUL-terminated
        // string naming the changed setting.
        unsafe { PCWSTR(lparam.0 as *const u16).to_string().ok() }
    } else {
        None
    };
    if let Some(e) = classify(msg, wparam.0, setting.as_deref())
        && let Some(h) = HANDLER.get()
    {
        h(e);
    }
    if msg == WM_POWERBROADCAST {
        return LRESULT(1); // TRUE: never veto a power change
    }
    // SAFETY: default handling for everything else.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Whether the taskbar uses the light theme (it then needs a dark tray icon).
/// Windows 11 defaults to a dark taskbar, so a missing value means dark.
pub fn taskbar_is_light() -> bool {
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: reads one DWORD into a correctly sized buffer.
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    r.is_ok() && value == 1
}
