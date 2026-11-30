// The window may call only the app's own commands listed here; each is
// granted explicitly in capabilities/default.json.
const COMMANDS: &[&str] = &[
    "get_view",
    "save_settings",
    "set_login",
    "clear_downloads",
    "open_link",
    "quit_app",
    "now_showing",
    "next_image",
    "random_image",
    "check_updates",
    "install_update",
    "show_view",
    "library_screens",
    "library_categories",
    "library_collection",
    "library_search",
    "library_missions",
    "library_dims",
    "library_set",
    "library_focus",
    "library_add_pick",
    "library_remove_pick",
];

fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("failed to run tauri-build");
}
