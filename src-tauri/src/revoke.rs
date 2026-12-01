//! This computer's sign-in was refused on sync (plan 5 review focus 5): the device was unlinked from the account, or
//! its session was ended elsewhere (signed out from another device, "sign out everywhere", a password change). What
//! this computer keeps goes, and the window starts again at Welcome:
//! - the bridge's sync token (its Credential Manager entry, `com.onelifestack.desktop/<server origin>`), a pairing's
//!   token and the cookie jar;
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

/// What the native side keeps goes (the page's data is [`revoke`]'s).
pub fn wipe_native(bridge: &crate::bridge::Bridge, tracking: &crate::tracking::Tracking, now: i64, keep_settings: bool) {
    bridge.forget_all();
    tracking.reset(now, keep_settings);
}

/// Wipes and goes back to Welcome (once at a time; from any thread).
pub fn revoke(app: &AppHandle) {
    if WIPING.swap(true, Ordering::SeqCst) {
        return;
    }
    eprintln!("revoked: this computer's sign-in was refused on sync; wiping and starting again");
    let (now, _) = crate::tracking::now_and_offset();
    wipe_native(&app.state::<crate::bridge::Bridge>(), &app.state::<crate::tracking::Tracking>(), now, crate::bridge::base_override().is_some());
    let app = app.clone();
    std::thread::spawn(move || {
        let done = || WIPING.store(false, Ordering::SeqCst);
        let Some(w) = app.get_webview_window("main") else { return done() };
        let Ok(start) = w.url() else { return done() };
        // off the page first: its timers and saves stop with it, so nothing is written back after the clear
        let _ = w.navigate("about:blank".parse().expect("about:blank"));
        std::thread::sleep(Duration::from_millis(800));
        if let Err(e) = w.clear_all_browsing_data() {
            eprintln!("revoked: clearing the page's data failed: {e}");
        }
        let mut home = start;
        home.set_path("/");
        home.set_query(None);
        home.set_fragment(None);
        let _ = w.navigate(home);
        done();
    });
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
        let b = crate::bridge::Bridge::with_store(base, Box::new(slot));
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
        wipe_native(&b, &t, 60_000, false);
        assert!(v.0.lock().unwrap().is_empty(), "left in Credential Manager: {:?}", v.0.lock().unwrap().keys().collect::<Vec<_>>());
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
        wipe_native(&b, &t, 60_000, true);
        let left: Vec<String> = v.0.lock().unwrap().keys().cloned().collect();
        assert!(!left.iter().any(|k| k.starts_with("com.onelifestack.desktop/https://")), "the token stayed");
        for k in [ignored_target(), paused_target(), consent_target()] {
            assert!(left.contains(&k), "{k} was deleted");
        }
        assert!(!t.lock().outbox.waiting());
    }

    #[test]
    fn the_page_is_cleared_off_the_page_and_comes_back_at_the_start() {
        let src = include_str!("revoke.rs");
        let body = src.split("pub fn revoke(").nth(1).unwrap().split("#[cfg(test)]").next().unwrap();
        let blank = body.find("about:blank").unwrap();
        let clear = body.find("clear_all_browsing_data").unwrap();
        let home = body.find("navigate(home)").unwrap();
        assert!(blank < clear && clear < home, "off the page, cleared, back at the start: in that order");
        assert!(body.contains("base_override().is_some()"), "the lab keeps the user's settings");
    }
}
