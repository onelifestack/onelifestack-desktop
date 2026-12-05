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
    clear_leftovers(tracking, files, now, keep_settings);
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

/// What the native side keeps of an account other than the sign-in: the tracker's records waiting for the page (and,
/// unless `keep_settings`, the settings: apps to ignore, a pause, the answer to "may OneLifeStack track?"), and the
/// temporary copies of vault files. The sign-in, the device id and the page's data are not touched.
pub fn clear_leftovers(tracking: &crate::tracking::Tracking, files: Option<&std::path::Path>, now: i64, keep_settings: bool) {
    tracking.reset(now, keep_settings);
    if let Some(root) = files {
        crate::files::clear(root);
    }
}

/// Another account registered this computer (bridge.rs, PR #14 review 1). The SPA lets it only after its own
/// other-account screen ("This computer keeps someone else's screen time": Sign out, or Erase this computer with a
/// typed DELETE) erased the page's data and a new vault was set up: the person chose to erase and continue. What the
/// native side still keeps of the old account goes now; the new sign-in and the page stay.
pub fn switched(app: &AppHandle) {
    if WIPING.load(Ordering::SeqCst) {
        return;
    }
    eprintln!("switched: another account set this computer up anew; the old account's records and settings go (the sign-in stays)");
    let (now, _) = crate::tracking::now_and_offset();
    let files = app.try_state::<crate::files::OpenFiles>().map(|f| f.root.clone());
    clear_leftovers(&app.state::<crate::tracking::Tracking>(), files.as_deref(), now, crate::bridge::base_override().is_some());
    crate::tray::refresh(app);
    // tracking is off again until asked: the page shows it
    crate::tracking::tell_page(app);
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
    fn a_revoked_computer_keeps_no_sign_in_through_accounts() {
        // plan p1c: the refresh token (Credential Manager) and the access token go with the rest
        let (v, b, t) = setup();
        let accounts = url::Url::parse("https://homelab.tail38d2ad.ts.net:8447").unwrap();
        let target = crate::tokens::refresh_target(&accounts);
        let a = std::sync::Arc::new(crate::account::Account::new(accounts, Box::new(crate::tokens::PersistentTokenStore::load(v.clone(), target.clone()))));
        assert!(a.signed_in_with(crate::signin::Tokens { access: "access-revoked".into(), refresh: "refresh-revoked".into(), expires_at: i64::MAX }));
        b.set_signin(a.clone());
        wipe_native(&b, &t, None, 60_000, false);
        assert!(!a.signed_in());
        assert_eq!(a.held_access(), None);
        assert_eq!(v.read(&target).unwrap(), None, "the refresh token stayed in Credential Manager");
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
    fn a_switch_clears_the_old_accounts_records_and_settings_and_keeps_the_sign_in() {
        // PR #14 review 1: erase and continue (the SPA's screen, then the new account's registration)
        let (v, b, t) = setup();
        clear_leftovers(&t, None, 60_000, false);
        assert!(!t.lock().outbox.waiting(), "the old account's records still wait for the new account's page");
        assert_eq!(t.consent(), Consent::NotAsked);
        assert!(t.lock().ignored().is_empty());
        assert_eq!(b.device_id().as_deref(), Some("dev-revoked"), "the device id is the bridge's to change");
        assert!(v.0.lock().unwrap().keys().any(|k| k.starts_with("com.onelifestack.desktop/https://")), "the sign-in went");
        let src = include_str!("revoke.rs");
        let body = src.split("pub fn switched(").nth(1).unwrap().split("#[cfg(windows)]\nfn clear_page_data").next().unwrap();
        for wipe in ["forget_all", "forget_sign_in", "clear_page_data", "navigate"] {
            assert!(!body.contains(wipe), "a switch takes the new sign-in or the new page: {wipe}");
        }
        assert!(include_str!("lib.rs").contains("on_switched(Box::new(move || revoke::switched(&switched_app)))"));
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
