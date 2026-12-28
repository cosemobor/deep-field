//! System events: waking from sleep and screens being added, removed or
//! rearranged (both trigger a fresh check, which also puts our image back if
//! macOS swapped in its own), and switching desktops (Spaces),
//! which only refreshes what the menu says is showing. Wallpapers are never
//! re-applied on a Space switch; see PROJECT_BRIEF.md.

use std::ptr::NonNull;
use std::sync::Arc;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplicationDidChangeScreenParametersNotification, NSWorkspace,
    NSWorkspaceActiveSpaceDidChangeNotification, NSWorkspaceDidWakeNotification,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSOperationQueue};

use crate::WallpaperError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemEvent {
    Wake,
    ScreensChanged,
    SpaceChanged,
}

/// Call `on_event` (on the main thread) for each event, for the life of the
/// process. Must be called on the main thread.
pub fn observe(on_event: impl Fn(SystemEvent) + 'static) -> Result<(), WallpaperError> {
    MainThreadMarker::new().ok_or(WallpaperError::NotMainThread)?;
    let on_event = Arc::new(on_event);
    let queue = NSOperationQueue::mainQueue();

    let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();
    let wake = {
        let f = on_event.clone();
        RcBlock::new(move |_: NonNull<NSNotification>| f(SystemEvent::Wake))
    };
    let space = {
        let f = on_event.clone();
        RcBlock::new(move |_: NonNull<NSNotification>| f(SystemEvent::SpaceChanged))
    };
    let screens = {
        let f = on_event.clone();
        RcBlock::new(move |_: NonNull<NSNotification>| f(SystemEvent::ScreensChanged))
    };
    // SAFETY: the notification names are AppKit constants; the blocks only
    // call `on_event` and run on the main queue.
    unsafe {
        let t1 = workspace_center.addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceDidWakeNotification),
            None,
            Some(&queue),
            &wake,
        );
        let t2 = NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidChangeScreenParametersNotification),
            None,
            Some(&queue),
            &screens,
        );
        let t3 = workspace_center.addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceActiveSpaceDidChangeNotification),
            None,
            Some(&queue),
            &space,
        );
        // Observers live as long as the app.
        std::mem::forget((t1, t2, t3));
    }
    Ok(())
}
