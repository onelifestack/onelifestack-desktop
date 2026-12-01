fn main() {
    // the app's own commands: api_fetch (the /api bridge), open_file (a vault file in its own app, after a native
    // confirm), tracker_take (the page takes recorded screen time), tracker_settings (apps to ignore) and reminder_toast
    // (a reminder as a Windows toast). Tauri makes an `allow-<command>` permission from each, and
    // capabilities/default.json grants those and nothing else.
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&["api_fetch", "open_file", "tracker_take", "tracker_settings", "reminder_toast"]),
    ))
    .expect("tauri build");
}
