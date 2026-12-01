fn main() {
    // the app's own commands: api_fetch (the /api bridge) and open_file (a vault file in its own app, after a native
    // confirm). Tauri makes an `allow-<command>` permission from each, and capabilities/default.json grants those and
    // nothing else.
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&["api_fetch", "open_file"])),
    )
    .expect("tauri build");
}
