//! Which Windows window messages stand for which [`SystemEvent`]. Pure code,
//! compiled and tested on every platform; the message loop is in
//! `observe_windows.rs`.

use crate::SystemEvent;

pub const WM_DISPLAYCHANGE: u32 = 0x007E;
pub const WM_SETTINGCHANGE: u32 = 0x001A;
pub const WM_POWERBROADCAST: u32 = 0x0218;
pub const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
pub const PBT_APMRESUMESUSPEND: usize = 0x0007;
pub const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
pub const WTS_SESSION_UNLOCK: usize = 0x0008;
pub const SPI_SETDESKWALLPAPER: usize = 0x0014;

/// The event (if any) a message stands for. `setting` is the setting name a
/// `WM_SETTINGCHANGE` carries in its lParam, if any.
pub fn classify(msg: u32, wparam: usize, setting: Option<&str>) -> Option<SystemEvent> {
    match msg {
        WM_DISPLAYCHANGE => Some(SystemEvent::ScreensChanged),
        WM_POWERBROADCAST if wparam == PBT_APMRESUMEAUTOMATIC || wparam == PBT_APMRESUMESUSPEND => {
            Some(SystemEvent::Wake)
        }
        WM_WTSSESSION_CHANGE if wparam == WTS_SESSION_UNLOCK => Some(SystemEvent::Unlock),
        WM_SETTINGCHANGE if wparam == SPI_SETDESKWALLPAPER => Some(SystemEvent::WallpaperChanged),
        WM_SETTINGCHANGE if setting == Some("ImmersiveColorSet") => Some(SystemEvent::ThemeChanged),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_messages_to_events() {
        assert_eq!(
            classify(WM_DISPLAYCHANGE, 32, None),
            Some(SystemEvent::ScreensChanged)
        );
        assert_eq!(
            classify(WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC, None),
            Some(SystemEvent::Wake)
        );
        assert_eq!(
            classify(WM_POWERBROADCAST, PBT_APMRESUMESUSPEND, None),
            Some(SystemEvent::Wake)
        );
        // PBT_APMSUSPEND (going to sleep) is not a wake.
        assert_eq!(classify(WM_POWERBROADCAST, 0x0004, None), None);
        assert_eq!(
            classify(WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK, None),
            Some(SystemEvent::Unlock)
        );
        // WTS_SESSION_LOCK is ignored.
        assert_eq!(classify(WM_WTSSESSION_CHANGE, 0x0007, None), None);
        assert_eq!(
            classify(WM_SETTINGCHANGE, 0, Some("ImmersiveColorSet")),
            Some(SystemEvent::ThemeChanged)
        );
        assert_eq!(
            classify(WM_SETTINGCHANGE, SPI_SETDESKWALLPAPER, None),
            Some(SystemEvent::WallpaperChanged)
        );
        assert_eq!(classify(WM_SETTINGCHANGE, 0, Some("Environment")), None);
        assert_eq!(classify(0x0001, 0, None), None); // WM_CREATE
    }
}
