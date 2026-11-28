//! Phase 0 spike: a tray-only Tauri app that proves the unsigned Mac
//! release path (ad-hoc signed universal build, DMG, Open Anyway, updater).
//! Throwaway code; not part of the product.

use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
    ActivationPolicy, AppHandle, Manager, RunEvent,
};
use tauri_plugin_updater::UpdaterExt;

fn main() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            // Menu-bar only: no Dock icon, no Cmd+Tab entry.
            app.set_activation_policy(ActivationPolicy::Accessory);

            let version = MenuItem::with_id(
                app,
                "version",
                format!("NASA Wallpapers Spike v{}", app.package_info().version),
                false,
                None::<&str>,
            )?;
            let set = MenuItem::with_id(app, "set", "Set test wallpaper", true, None::<&str>)?;
            let update =
                MenuItem::with_id(app, "update", "Check for updates…", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let menu = Menu::with_items(app, &[&version, &sep, &set, &update, &quit])?;

            TrayIconBuilder::with_id("main")
                .icon(app.default_window_icon().unwrap().clone())
                .menu(&menu)
                .show_menu_on_left_click(true)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "set" => set_test_wallpaper(app),
                    "update" => {
                        let app = app.clone();
                        tauri::async_runtime::spawn(async move { check_for_update(app).await });
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build app");

    app.run(|_app, event| {
        // Tray apps have no windows; don't quit when "the last window" closes.
        if let RunEvent::ExitRequested { code: None, api, .. } = event {
            api.prevent_exit();
        }
    });
}

async fn check_for_update(app: AppHandle) {
    let result = async {
        let updater = app.updater()?;
        match updater.check().await? {
            Some(update) => {
                eprintln!("update found: {} -> {}", update.current_version, update.version);
                update.download_and_install(|_, _| {}, || {}).await?;
                eprintln!("installed; restarting");
                app.restart();
            }
            None => eprintln!("no update available"),
        }
        Ok::<_, tauri_plugin_updater::Error>(())
    }
    .await;
    if let Err(e) = result {
        eprintln!("update check failed: {e}");
    }
}

#[cfg(target_os = "macos")]
fn set_test_wallpaper(app: &AppHandle) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSScreen, NSWorkspace};
    use objc2_foundation::{NSDictionary, NSString, NSURL};

    let path = match app
        .path()
        .resolve("test.png", tauri::path::BaseDirectory::Resource)
    {
        Ok(p) => p,
        Err(e) => return eprintln!("resource not found: {e}"),
    };
    // Menu events arrive on the main thread, which AppKit requires.
    let Some(mtm) = MainThreadMarker::new() else {
        return eprintln!("not on the main thread");
    };
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let workspace = NSWorkspace::sharedWorkspace();
    let options = NSDictionary::new();
    for screen in NSScreen::screens(mtm).iter() {
        let result = unsafe {
            workspace.setDesktopImageURL_forScreen_options_error(&url, &screen, &options)
        };
        match result {
            Ok(()) => eprintln!("wallpaper set on a screen"),
            Err(e) => eprintln!("failed to set wallpaper: {e:?}"),
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn set_test_wallpaper(_app: &AppHandle) {
    eprintln!("only implemented on macOS in this spike");
}
