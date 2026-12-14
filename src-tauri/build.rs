fn main() {
    // the app's own commands: api_fetch (the /api bridge), open_file (a vault file in its own app, after a native
    // confirm), tracker_take (the page takes recorded screen time), tracker_settings (apps to ignore), tracker_status
    // (whether tracking is allowed and paused), tracker_ask_consent (the native "may OneLifeStack track?" confirm; only
    // its answer counts), reminder_toast (a reminder as a Windows toast) and account_sign_in (sign in once through the
    // browser; the tokens stay native), tracker_pause (the page's Pause for 1 hour / Resume, while tracking is allowed),
    // startup_status and startup_set (open when Windows starts, by the person's switch). Tauri makes an `allow-<command>` permission from each, and
    // capabilities/default.json grants those and nothing else.
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[
        "api_fetch",
        "open_file",
        "tracker_take",
        "tracker_settings",
        "tracker_status",
        "tracker_ask_consent",
        "reminder_toast",
        "account_sign_in",
        "tracker_pause",
        "startup_status",
        "startup_set",
    ])))
    .expect("tauri build");
}
