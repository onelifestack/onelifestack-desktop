//! "Open when Windows starts" (owner, 14 Dec 2026: onboarding's last step and Settings). The page reads and sets it
//! through two commands; tauri-plugin-autostart (registered in lib.rs with `--minimized`, so a launch at sign-in starts
//! in the tray) writes the Run value for this Windows user. The window still has no plugin permission.
use tauri_plugin_autostart::ManagerExt;

/// Whether this computer opens the app when Windows starts.
#[tauri::command]
pub fn startup_status(app: tauri::AppHandle) -> bool {
    app.autolaunch().is_enabled().unwrap_or(false)
}

/// Turns opening at Windows start on or off; answers with what it is now.
#[tauri::command]
pub fn startup_set(app: tauri::AppHandle, on: bool) -> bool {
    let l = app.autolaunch();
    let done = if on { l.enable() } else { l.disable() };
    if let Err(e) = done {
        eprintln!("startup: turning {} failed: {e}", if on { "on" } else { "off" });
    }
    l.is_enabled().unwrap_or(false)
}
