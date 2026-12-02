//! This computer's sign-in on sync ended (plan 5 review focus 5). Ruling 2026-12-01 (the SPA's own rule,
//! `screentime/runtime.ts`): a 401 is not yet an unlink, it may be "sign out everywhere", a password change or an ended
//! session. So:
//! - **A 401** ([`sign_in_again`]): the bridge has already forgotten this computer's token and cookies; the page is
//!   loaded afresh, so the vault's key leaves memory (the vault is locked) and the SPA asks to sign in. Nothing is
//!   erased: the vault, the tracker's records and the settings stay.
//! - **A confirmed unlink** ([`revoke`]): after signing in, the account's device list no longer has this computer's
//!   device, or its re-bind answers 404 (bridge.rs). Then what this computer keeps goes, and the window starts again at
//!   Welcome:
//! - the bridge's sync token (its Credential Manager entry, `com.onelifestack.desktop/<server origin>`), a pairing's
//!   token, the cookie jar and the device id;
//! - the temporary copies of vault files opened in their own app;
//! - the tracker's records waiting for the page, and the settings in Credential Manager (apps to ignore, a pause, the
//!   answer to "may OneLifeStack track?");
//! - the page's own data: its encrypted vault (IndexedDB), its storage and cookies (WebView2 clears them all, with the
//!   page off them on `about:blank` first, so it can't write anything back).
//!
//! Then the app's start page, which is Welcome for a computer that holds nothing.
//!
//! The lab's fake server (debug builds, `OLS_API_BASE`) wipes only what is its own: its token entry and the page's data,
//! never the settings, which this Windows user shares with the real app.
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::{AppHandle, Manager};

/// Set while a wipe runs: more 401s from calls already on their way change nothing.
static WIPING: AtomicBool = AtomicBool::new(false);

/// What the native side keeps goes (the page's data is [`revoke`]'s): the sign-in and device id, the tracker's records
/// (and, unless `keep_settings`, the settings), and the temporary copies of vault files under `files` (PR #10 follow-up
/// 7; a copy still open in its app is left, as at Quit, and goes at the next start).
pub fn wipe_native(bridge: &crate::bridge::Bridge, tracking: &crate::tracking::Tracking, files: Option<&std::path::Path>, now: i64, keep_settings: bool) {
    bridge.forget_all();
    tracking.reset(now, keep_settings);
    if let Some(root) = files {
        crate::files::clear(root);
    }
}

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

/// A 401 on sync: the sign-in is gone (the bridge forgot it); the page starts afresh, which locks the vault (its key
/// lives only in the page's memory), and the SPA asks to sign in. Nothing is erased. Not while a wipe runs.
pub fn sign_in_again(app: &AppHandle) {
    if WIPING.load(Ordering::SeqCst) {
        return;
    }
    eprintln!("signed out: sync refused this computer's sign-in; the vault locks and asks to sign in (nothing erased)");
    if let Some(w) = app.get_webview_window("main") {
        if let Some(home) = start_page(&w) {
            let _ = w.navigate(home);
        }
    }
}

/// Set while the other-account question is open: one at a time.
static ASKING: AtomicBool = AtomicBool::new(false);

pub const OTHER_ACCOUNT_TITLE: &str = "This computer holds another account's data";
pub const OTHER_ACCOUNT_TEXT: &str = "You signed in with a different account from the one this computer was set up with. \
Its data is still here, and anything it hasn't synced yet is only here.\n\nSign out to keep it, or erase it and continue with this account.";
pub const ERASE_TEXT: &str = "Erase the other account's data on this computer? Anything it hasn't synced yet is lost. This can't be undone.";

/// What the person chose on the other-account question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtherAccount {
    SignOut,
    Erase,
}

/// The answer from the two questions: `erase` is the first ("Erase it and continue" rather than "Sign out"; closing the
/// question is Sign out), `sure` the second ("Erase" rather than "Cancel"; none when it was not asked). Only both yes erase.
pub fn other_account_choice(erase: bool, sure: Option<bool>) -> OtherAccount {
    if erase && sure == Some(true) {
        OtherAccount::Erase
    } else {
        OtherAccount::SignOut
    }
}

/// Another account is signed in on a computer that holds an account's data (bridge.rs): nothing is erased. A native
/// question: **Sign out** (this account's sign-in goes, the page starts again; the data stays) or **Erase it and
/// continue**, which asks once more before the wipe. Once at a time; not while a wipe runs.
pub fn other_account(app: &AppHandle) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    if WIPING.load(Ordering::SeqCst) || ASKING.swap(true, Ordering::SeqCst) {
        return;
    }
    eprintln!("other account: this computer holds another account's data; nothing erased, asking");
    let app = app.clone();
    let ask = app.clone();
    ask.dialog()
        .message(OTHER_ACCOUNT_TEXT)
        .title(OTHER_ACCOUNT_TITLE)
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom("Erase it and continue".into(), "Sign out".into()))
        .show(move |erase| {
            let decide = move |app: &AppHandle, sure: Option<bool>| {
                match other_account_choice(erase, sure) {
                    OtherAccount::Erase => app.state::<crate::bridge::Bridge>().erase_for_other_account(),
                    OtherAccount::SignOut => {
                        app.state::<crate::bridge::Bridge>().forget_sign_in();
                        sign_in_again(app);
                    }
                }
                ASKING.store(false, Ordering::SeqCst);
            };
            if !erase {
                return decide(&app, None);
            }
            let again = app.clone();
            app.dialog()
                .message(ERASE_TEXT)
                .title(OTHER_ACCOUNT_TITLE)
                .kind(MessageDialogKind::Warning)
                .buttons(MessageDialogButtons::OkCancelCustom("Erase".into(), "Cancel".into()))
                .show(move |sure| decide(&again, Some(sure)));
        });
}

/// Wipes and goes back to Welcome (once at a time; from any thread).
pub fn revoke(app: &AppHandle) {
    if WIPING.swap(true, Ordering::SeqCst) {
        return;
    }
    eprintln!("revoked: this computer's device was unlinked from the account; wiping and starting again");
    let (now, _) = crate::tracking::now_and_offset();
    let files = app.try_state::<crate::files::OpenFiles>().map(|f| f.root.clone());
    wipe_native(&app.state::<crate::bridge::Bridge>(), &app.state::<crate::tracking::Tracking>(), files.as_deref(), now, crate::bridge::base_override().is_some());
    let app = app.clone();
    std::thread::spawn(move || {
        let done = || WIPING.store(false, Ordering::SeqCst);
        let Some(w) = app.get_webview_window("main") else { return done() };
        let Some(home) = start_page(&w) else { return done() };
        // off the page first: its timers and saves stop with it, so nothing is written back after the clear
        let _ = w.navigate("about:blank".parse().expect("about:blank"));
        std::thread::sleep(Duration::from_millis(800));
        // the start page only once WebView2 says the clear is done (it runs on after the call returns): it must not
        // open the old vault, and the clear must not take what the new page writes
        let back = w.clone();
        let then = move || {
            let _ = back.navigate(home);
            done();
        };
        if !may_clear_profile(crate::bridge::base_override().is_some(), std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_some()) {
            eprintln!("revoked: a debug build on another server with the app's own profile: its data is not cleared");
            return then();
        }
        if let Err(e) = clear_page_data(&w, Box::new(then)) {
            eprintln!("revoked: clearing the page's data failed: {e}");
            WIPING.store(false, Ordering::SeqCst);
        }
    });
}

/// Whether the wipe may clear the WebView's data: always for the app's own server; for a debug build pointed at another
/// one (the lab) only in a profile of its own (`WEBVIEW2_USER_DATA_FOLDER`), never the profile the real app uses.
pub fn may_clear_profile(other_server: bool, own_profile: bool) -> bool {
    !other_server || own_profile
}

/// Clears all of the WebView's data (IndexedDB, storage, cookies, cache), then `then` (from WebView2's completion).
#[cfg(windows)]
fn clear_page_data(w: &tauri::WebviewWindow, then: Box<dyn FnOnce() + Send>) -> Result<(), String> {
    use webview2_com::ClearBrowsingDataCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Profile2, ICoreWebView2_13};
    use windows_core::Interface;
    // run once: from the completion, or at once when the clear can't start
    let then = std::sync::Arc::new(std::sync::Mutex::new(Some(then)));
    let run = |t: &std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>| {
        if let Some(f) = t.lock().ok().and_then(|mut g| g.take()) {
            f();
        }
    };
    let on_done = then.clone();
    w.with_webview(move |pw| {
        // SAFETY: WebView2 COM calls on the webview's own thread (with_webview runs there), on interfaces it handed out.
        let started = unsafe {
            pw.controller().CoreWebView2().and_then(|core| core.cast::<ICoreWebView2_13>()).and_then(|c| c.Profile()).and_then(|p| p.cast::<ICoreWebView2Profile2>()).and_then(|p| {
                p.ClearBrowsingDataAll(&ClearBrowsingDataCompletedHandler::create(Box::new(move |_| {
                    run(&on_done);
                    Ok(())
                })))
            })
        };
        if let Err(e) = started {
            eprintln!("revoked: clearing the page's data could not start: {e}; back to the start page all the same");
            run(&then);
        }
    })
    .map_err(|e| e.to_string())
}

#[cfg(not(windows))]
fn clear_page_data(w: &tauri::WebviewWindow, then: Box<dyn FnOnce() + Send>) -> Result<(), String> {
    w.clear_all_browsing_data().map_err(|e| e.to_string())?;
    then();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::{TokenStore, Vault};
    use crate::tracker::{App, Sample};
    use crate::tracking::{consent_target, ignored_target, paused_target, Consent, IgnoredApps, Tracking};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct FakeVault(Arc<Mutex<HashMap<String, String>>>);
    impl Vault for FakeVault {
        fn read(&self, t: &str) -> Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().get(t).cloned())
        }
        fn write(&self, t: &str, s: &str) -> Result<(), String> {
            self.0.lock().unwrap().insert(t.into(), s.into());
            Ok(())
        }
        fn delete(&self, t: &str) -> Result<(), String> {
            self.0.lock().unwrap().remove(t);
            Ok(())
        }
    }

    struct Slot(FakeVault);
    impl TokenStore for Slot {
        fn get(&self) -> Option<String> {
            self.0.read("com.onelifestack.desktop/https://homelab.tail38d2ad.ts.net:8445").unwrap()
        }
        fn set(&self, t: Option<String>) {
            let k = "com.onelifestack.desktop/https://homelab.tail38d2ad.ts.net:8445";
            match t {
                Some(t) => self.0.write(k, &t).unwrap(),
                None => self.0.delete(k).unwrap(),
            }
        }
    }

    fn setup() -> (FakeVault, crate::bridge::Bridge, Tracking) {
        let v = FakeVault::default();
        let base = crate::bridge::parse_base(crate::bridge::DEFAULT_API_BASE).unwrap();
        let slot = Slot(v.clone());
        slot.set(Some("device-secret-revoked".into()));
        let id = crate::bridge::MemoryTokenStore::default();
        id.set(Some("dev-revoked".into()));
        let b = crate::bridge::Bridge::with_stores(base, Box::new(slot), Box::new(id));
        let t = Tracking::start(IgnoredApps::new(Box::new(v.clone()), ignored_target()), Box::new(v.clone()), 0, 0);
        t.set_consent(true);
        t.ignored.save(&["steam.exe".into()]).unwrap();
        t.pause_until(1_000, 9_000_000, 0);
        t.resume();
        t.pause_until(1_000, 9_000_000, 0);
        t.lock().resume();
        for i in 0..4 {
            t.record(&Sample { at: 10_000 + i * 5_000, app: Some(App::new("a.exe", "A")), idle_ms: 0 }, 0);
        }
        t.record(&Sample { at: 30_000, app: None, idle_ms: 0 }, 0);
        assert!(t.lock().outbox.waiting());
        (v, b, t)
    }

    #[test]
    fn a_revoked_computer_keeps_no_token_no_settings_and_no_records() {
        let (v, b, t) = setup();
        // a vault file opened in its own app earlier: its temporary copy goes too (PR #10 follow-up 7)
        let root = std::env::temp_dir().join(format!("ols-revoke-test-{}", std::process::id()));
        std::fs::create_dir_all(root.join("run-1")).unwrap();
        std::fs::write(root.join("run-1").join("payslip.pdf"), b"%PDF").unwrap();
        wipe_native(&b, &t, Some(&root), 60_000, false);
        assert!(!root.exists(), "the file copies stayed");
        assert!(v.0.lock().unwrap().is_empty(), "left in Credential Manager: {:?}", v.0.lock().unwrap().keys().collect::<Vec<_>>());
        assert_eq!(b.device_id(), None, "the device id goes too (the next sign-up's list would wipe again)");
        assert!(!t.lock().outbox.waiting(), "records still wait for the page");
        assert_eq!(t.consent(), Consent::NotAsked, "tracking stays off until asked again");
        assert!(t.lock().ignored().is_empty());
        assert!(!t.lock().is_paused(70_000));
        // nothing is recorded now
        t.record(&Sample { at: 70_000, app: Some(App::new("a.exe", "A")), idle_ms: 0 }, 0);
        t.record(&Sample { at: 75_000, app: Some(App::new("a.exe", "A")), idle_ms: 0 }, 0);
        assert!(t.lock().seen().is_empty());
    }

    #[test]
    fn the_lab_wipes_its_own_token_and_never_the_users_settings() {
        let (v, b, t) = setup();
        wipe_native(&b, &t, None, 60_000, true);
        let left: Vec<String> = v.0.lock().unwrap().keys().cloned().collect();
        assert!(!left.iter().any(|k| k.starts_with("com.onelifestack.desktop/https://")), "the token stayed");
        for k in [ignored_target(), paused_target(), consent_target()] {
            assert!(left.contains(&k), "{k} was deleted");
        }
        assert!(!t.lock().outbox.waiting());
    }

    #[test]
    fn a_401_locks_and_asks_to_sign_in_and_only_a_confirmed_unlink_wipes() {
        // Ruling 2026-12-01: the session-ended path reloads the start page (the vault's key leaves memory) and erases
        // nothing; the wipe is the unlinked hook's only
        let src = include_str!("revoke.rs");
        let again = src.split("pub fn sign_in_again(").nth(1).unwrap().split("pub fn revoke(").next().unwrap();
        assert!(again.contains("w.navigate(home)"));
        for wipe in ["wipe_native", "clear_page_data", "forget_all", "reset("] {
            assert!(!again.contains(wipe), "sign_in_again erases: {wipe}");
        }
        let lib = include_str!("lib.rs");
        assert!(lib.contains("on_session_ended(Box::new(move || revoke::sign_in_again(&ended_app)))"));
        assert!(lib.contains("on_unlinked(Box::new(move || revoke::revoke(&revoke_app)))"));
    }

    #[test]
    fn another_account_erases_only_after_two_yeses() {
        // review of PR #14: Sign out (or closing the question) keeps the data; Erase it and continue asks once more
        assert_eq!(other_account_choice(false, None), OtherAccount::SignOut);
        assert_eq!(other_account_choice(true, Some(false)), OtherAccount::SignOut);
        assert_eq!(other_account_choice(true, None), OtherAccount::SignOut);
        assert_eq!(other_account_choice(true, Some(true)), OtherAccount::Erase);
        let src = include_str!("revoke.rs");
        let body = src.split("pub fn other_account(").nth(1).unwrap().split("pub fn revoke(").next().unwrap();
        assert!(body.contains(r#"OkCancelCustom("Erase it and continue".into(), "Sign out".into())"#));
        assert!(body.contains(r#"OkCancelCustom("Erase".into(), "Cancel".into())"#), "the erase is asked once more");
        assert!(body.contains("erase_for_other_account()"));
        for wipe in ["wipe_native", "forget_all", "clear_page_data"] {
            assert!(!body.contains(wipe), "the question wipes by itself: {wipe}");
        }
        assert!(include_str!("lib.rs").contains("on_other_account(Box::new(move || revoke::other_account(&other_app)))"));
    }

    #[test]
    fn a_debug_build_on_another_server_never_clears_the_real_apps_profile() {
        // review: the app's own server: always; the lab (another server) only in a scratch profile of its own
        assert!(may_clear_profile(false, false));
        assert!(may_clear_profile(false, true));
        assert!(may_clear_profile(true, true));
        assert!(!may_clear_profile(true, false), "a debug exe started by hand on OLS_API_BASE would clear the owner's vault");
    }

    #[test]
    fn the_start_page_comes_only_after_the_clear_is_done() {
        // review: wry's clear returns before WebView2 is done; the start page is opened from the completion handler
        let src = include_str!("revoke.rs");
        let body = src.split("pub fn revoke(").nth(1).unwrap().split("pub fn may_clear_profile").next().unwrap();
        assert!(body.find("about:blank").unwrap() < body.find("clear_page_data(&w").unwrap(), "off the page before the clear");
        assert_eq!(body.matches("navigate(home)").count(), 1);
        let then = body.split("let then = move ||").nth(1).unwrap().split("};").next().unwrap();
        assert!(then.contains("navigate(home)"), "the start page is the clear's `then`");
        assert!(!body.contains("clear_all_browsing_data"), "wry's clear doesn't wait");
        let clear = src.split("#[cfg(windows)]\nfn clear_page_data").nth(1).unwrap();
        assert!(clear.contains("ClearBrowsingDataCompletedHandler::create") && clear.contains("run(&on_done)"));
        assert!(body.contains("base_override().is_some()"), "the lab keeps the user's settings");
    }
}
