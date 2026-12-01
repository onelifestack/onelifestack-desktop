fn main() {
    // the app's own commands: api_fetch only (the /api bridge). Tauri makes an `allow-api-fetch` permission from this,
    // and capabilities/default.json grants that and nothing else.
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&["api_fetch"])),
    )
    .expect("tauri build");
}
