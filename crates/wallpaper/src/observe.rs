//! System events: waking from sleep, displays waking, unlocking the screen,
//! displays being added/removed/rearranged (via both CoreGraphics and AppKit),
//! and switching desktops (Spaces).

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::Duration;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplicationDidChangeScreenParametersNotification, NSWorkspace,
    NSWorkspaceActiveSpaceDidChangeNotification, NSWorkspaceDidWakeNotification,
    NSWorkspaceScreensDidWakeNotification, NSWorkspaceSessionDidBecomeActiveNotification,
};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSNotificationCenter, NSOperationQueue,
    NSString,
};

use crate::WallpaperError;
use crate::throttle::Cooldown;

/// Minimum interval between forwarded `com.apple.screenIsUnlocked` events.
/// Distributed notifications are unauthenticated cross-process broadcasts on
/// macOS, so throttling prevents local processes from flooding the worker.
const UNLOCK_COOLDOWN: Duration = Duration::from_secs(15);

/// `kCGDisplayBeginConfigurationFlag`: CoreGraphics fires the callback once
/// before reconfiguration (with this bit set) and once after it completes.
const CG_DISPLAY_BEGIN_CONFIGURATION_FLAG: u32 = 1 << 0;

type CGDisplayReconfigurationCallBack =
    unsafe extern "C" fn(display: u32, flags: u32, user_info: *mut c_void);

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGDisplayRegisterReconfigurationCallback(
        callback: CGDisplayReconfigurationCallBack,
        user_info: *mut c_void,
    ) -> i32;
}

type EventCallback = Arc<dyn Fn(SystemEvent) + Send + Sync>;

unsafe extern "C" fn on_display_reconfigured(_display: u32, flags: u32, user_info: *mut c_void) {
    if flags & CG_DISPLAY_BEGIN_CONFIGURATION_FLAG != 0 || user_info.is_null() {
        return;
    }
    // SAFETY: `user_info` was leaked by `Box::into_raw` in `observe` and lives
    // for the lifetime of the process.
    let cb = unsafe { &*(user_info as *const EventCallback) };
    cb(SystemEvent::ScreensChanged);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemEvent {
    /// Full system wake (`NSWorkspaceDidWakeNotification`).
    Wake,
    /// Displays woke without full system sleep (`NSWorkspaceScreensDidWakeNotification`).
    ScreensWake,
    /// Console session became active (`NSWorkspace`) or screen was unlocked
    /// (`com.apple.screenIsUnlocked`, unauthenticated distributed notification,
    /// rate-limited by `UNLOCK_COOLDOWN`).
    SessionActive,
    /// Displays were added, removed, enabled, disabled, moved or resized.
    ScreensChanged,
    /// Active desktop (Space) changed.
    SpaceChanged,
}

/// Call `on_event` for each system event, for the life of the process.
/// Must be called on the main thread.
pub fn observe(
    on_event: impl Fn(SystemEvent) + Send + Sync + 'static,
) -> Result<(), WallpaperError> {
    MainThreadMarker::new().ok_or(WallpaperError::NotMainThread)?;
    let on_event: EventCallback = Arc::new(on_event);
    let queue = NSOperationQueue::mainQueue();

    let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();
    let make_block = |event: SystemEvent| {
        let f = on_event.clone();
        RcBlock::new(move |_: NonNull<NSNotification>| f(event))
    };
    let wake = make_block(SystemEvent::Wake);
    let screens_wake = make_block(SystemEvent::ScreensWake);
    let session = make_block(SystemEvent::SessionActive);
    let unlock = {
        let f = on_event.clone();
        let cooldown = Cooldown::new(UNLOCK_COOLDOWN);
        RcBlock::new(move |_: NonNull<NSNotification>| {
            if cooldown.allow() {
                f(SystemEvent::SessionActive);
            }
        })
    };
    let space = make_block(SystemEvent::SpaceChanged);
    let screens = make_block(SystemEvent::ScreensChanged);
    let unlock_name = NSString::from_str("com.apple.screenIsUnlocked");

    // SAFETY: notification names are AppKit / system constants; blocks only
    // invoke `on_event` on the main queue; CoreGraphics callback pointer is
    // leaked for the lifetime of the process.
    unsafe {
        let t1 = workspace_center.addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceDidWakeNotification),
            None,
            Some(&queue),
            &wake,
        );
        let t2 = workspace_center.addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceScreensDidWakeNotification),
            None,
            Some(&queue),
            &screens_wake,
        );
        let t3 = workspace_center.addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceSessionDidBecomeActiveNotification),
            None,
            Some(&queue),
            &session,
        );
        let t4 = NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidChangeScreenParametersNotification),
            None,
            Some(&queue),
            &screens,
        );
        let t5 = workspace_center.addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceActiveSpaceDidChangeNotification),
            None,
            Some(&queue),
            &space,
        );
        let t6 = NSDistributedNotificationCenter::defaultCenter()
            .addObserverForName_object_queue_usingBlock(
                Some(&unlock_name),
                None,
                Some(&queue),
                &unlock,
            );
        let user_info = Box::into_raw(Box::new(on_event)) as *mut c_void;
        let cg_err = CGDisplayRegisterReconfigurationCallback(on_display_reconfigured, user_info);
        if cg_err != 0 {
            // Reclaim on failure; AppKit notifications still work.
            drop(Box::from_raw(user_info as *mut EventCallback));
        }
        // Observers live as long as the app.
        std::mem::forget((t1, t2, t3, t4, t5, t6));
    }
    Ok(())
}
