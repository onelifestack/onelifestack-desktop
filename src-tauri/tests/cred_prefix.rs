//! Issue #19: a debug run with `OLS_CRED_PREFIX` never touches a Credential Manager target under the app's own
//! `com.onelifestack.desktop/`. Its own test binary (its own process), so the variable is set before the prefix is read.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use onelifestack_desktop_lib::tokens::{self, PersistentTokenStore, TokenStore, Vault, TARGET_PREFIX};
use onelifestack_desktop_lib::tracking::{self, IgnoredApps, Tracking};

/// A vault that keeps every target it was asked about, read, written or deleted.
#[derive(Clone, Default)]
struct Recording(Arc<Mutex<HashMap<String, String>>>, Arc<Mutex<Vec<String>>>);
impl Vault for Recording {
    fn read(&self, t: &str) -> Result<Option<String>, String> {
        self.1.lock().unwrap().push(t.into());
        Ok(self.0.lock().unwrap().get(t).cloned())
    }
    fn write(&self, t: &str, s: &str) -> Result<(), String> {
        self.1.lock().unwrap().push(t.into());
        self.0.lock().unwrap().insert(t.into(), s.into());
        Ok(())
    }
    fn delete(&self, t: &str) -> Result<(), String> {
        self.1.lock().unwrap().push(t.into());
        self.0.lock().unwrap().remove(t);
        Ok(())
    }
}

#[test]
fn a_debug_run_with_the_variable_never_touches_the_apps_own_targets() {
    const LAB: &str = "com.onelifestack.desktop.lab-test/";
    std::env::set_var("OLS_CRED_PREFIX", LAB);
    if !cfg!(debug_assertions) {
        // a release build never reads it
        assert_eq!(tokens::prefix(), TARGET_PREFIX);
        return;
    }
    assert_eq!(tokens::prefix(), LAB);
    let base = url::Url::parse("https://homelab.tail38d2ad.ts.net:8445").unwrap();
    let lab = url::Url::parse("http://127.0.0.1:49676").unwrap();
    let v = Recording::default();
    // every slot the app keeps, for the real server and a lab one
    for b in [&base, &lab] {
        for target in [tokens::target_name(b), tokens::device_id_target(b), tokens::paired_account_target(b), tokens::refresh_target(b)] {
            let s = PersistentTokenStore::load(v.clone(), target);
            s.set(Some("planted-lab-secret-19".into()));
            s.get();
            s.set(None);
        }
    }
    // the settings: the ignore list, a pause, the tracking answer, a reset
    let t = Tracking::start_with(IgnoredApps::new(Box::new(v.clone()), tracking::ignored_target()), Box::new(v.clone()), Box::new(tracking::NoFile), 0, 0);
    // issue #28: the screen time kept between runs is a file of the lab's own too, never the owner's screen-time.bin
    assert_ne!(tracking::outbox_file_name(tokens::prefix()), "screen-time.bin");
    t.set_consent(false);
    t.ignored.save(&["steam.exe".into()]).unwrap();
    t.pause_until(0, 9_000_000, 0);
    t.resume();
    t.reset(1_000, false);
    // the start's sweep, given the app's own names: a lab run deletes none of them
    let owners = vec![
        format!("{TARGET_PREFIX}device-id/http://127.0.0.1:49676"),
        format!("{TARGET_PREFIX}refresh/http://127.0.0.1:49677"),
        format!("{TARGET_PREFIX}settings/tracking"),
    ];
    assert!(tokens::sweep_leftovers(&v, tokens::prefix(), &owners, &[&base]).is_empty());
    let touched = v.1.lock().unwrap().clone();
    assert!(touched.len() >= 20, "{touched:?}");
    for target in &touched {
        assert!(target.starts_with(LAB), "touched {target}");
        assert!(!target.starts_with(TARGET_PREFIX), "touched the owner's {target}");
    }
    assert!(touched.contains(&format!("{LAB}settings/tracking")));
}
