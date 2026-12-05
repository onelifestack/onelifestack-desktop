//! This computer's sign-in on sync ended. Under My Digital Well Being the page keeps its data in a plain local store
//! that may be the only copy of the person's screen time, so nothing here ever erases it. Ruling 2026-12-01 (the SPA's
//! own rule, `screentime/runtime.ts`): a 401 is not yet an unlink, it may be "sign out everywhere", a password change or
//! an ended session. So:
//! - **A 401** ([`sign_in_again`]): the bridge has already forgotten this computer's token and cookies; the page is
//!   loaded afresh and the SPA asks to sign in. Nothing is erased: the page's data, the tracker's records and the
//!   settings stay.
//! - **A device no longer on the account's list** (the page's own Sign out unlinks it, another device can unlink it, or
//!   its re-bind answers 404): erases nothing on this computer, and the app does nothing about it. The page registers
//!   again and goes on (bridge.rs).
use tauri::{AppHandle, Manager};

/// The app's start page for the window's current origin.
fn start_page(w: &tauri::WebviewWindow) -> Option<url::Url> {
    let mut home = w.url().ok()?;
    if home.scheme() == "about" {
        return None;
    }
    home.set_path("/");
    home.set_query(None);
    home.set_fragment(None);
    Some(home)
}

/// A 401 on sync: the sign-in is gone (the bridge forgot it); the page starts afresh and the SPA asks to sign in.
/// Nothing is erased.
pub fn sign_in_again(app: &AppHandle) {
    eprintln!("signed out: sync refused this computer's sign-in; the page asks to sign in (nothing erased)");
    if let Some(w) = app.get_webview_window("main") {
        if let Some(home) = start_page(&w) {
            let _ = w.navigate(home);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_401_asks_to_sign_in_and_nothing_here_erases() {
        // Ruling 2026-12-01: the session-ended path reloads the start page and erases nothing
        let src = include_str!("revoke.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap();
        let again = code.split("pub fn sign_in_again(").nth(1).unwrap();
        assert!(again.contains("w.navigate(home)"));
        for wipe in ["wipe_native", "forget_all", "reset(", "clear_"] {
            assert!(!code.contains(wipe), "revoke.rs erases: {wipe}");
        }
        let lib = include_str!("lib.rs");
        assert!(lib.contains("on_session_ended(Box::new(move || revoke::sign_in_again(&ended_app)))"));
    }
}
