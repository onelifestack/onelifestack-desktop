//! This computer's sign-in on sync ended, or its device was unlinked. Owner decision 2026-12-05 (issue #29): an unlink
//! **from somewhere else** (another device, Settings → devices in a browser) erases this computer's data; a Sign out
//! **on this computer** keeps it (the page's Sign out unlinks its device first: bridge.rs tells the two apart with the
//! self sign-out mark).
//! - **A plain 401** ([`sign_in_again`]): a sign-out, a password change, "sign out everywhere". The bridge has already
//!   forgotten this computer's token and cookies; the page is loaded afresh and the SPA asks to sign in. Nothing erased.
//! - **Unlinked from another device** ([`revoke`]): a call or a refresh with this computer's sign-in answered 401
//!   `device_unlinked` (onelifestack-app #791; a lost computer gets it as soon as it is back online), and no sign-out
//!   on this computer marked it (bridge.rs). Never a 404 or a device missing from a list. Then what this computer keeps
//!   goes (the 2026-12-01 behaviour), and the window starts again at the start page, which asks to sign in:
//! - every token the bridge holds (the sign-in through accounts, whose session is ended on the server in the
//!   background; sync's token, a pairing's, the cookie jar), the device id, its account and the self sign-out mark;
//! - the tracker's records waiting for the page and their kept copy (`screen-time.bin`, issue #28, and a copy set aside
//!   as unreadable), and the settings in
//!   Credential Manager (apps to ignore, a pause, the answer to "may My Digital Well Being track?");
//! - the temporary copies of files opened in their own app;
//! - the page's own data: its store (IndexedDB), its storage and cookies (WebView2 clears them all, with the page off
//!   them on `about:blank` first, so it can't write anything back).
//!
//! The lab's fake server (debug builds, `OLS_API_BASE`) erases only what is its own: its tokens, its outbox file and the
//! page's data in its own scratch profile and its own open-file copies (`lab/open-files`), never the settings, which
//! this Windows user shares with the real app. An erase whose WebView2 clear never reports back ends after
//! [`CLEAR_TIMEOUT`], kept as pending.
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::{AppHandle, Manager};

/// Set while an erase runs: more 401s and unlinks from calls already on their way change nothing, and the bridge sends
/// nothing (a call answered now could store a device id or a token after they were forgotten).
static WIPING: AtomicBool = AtomicBool::new(false);

/// Whether an erase runs now (the bridge refuses calls meanwhile).
pub fn wiping() -> bool {
    WIPING.load(Ordering::SeqCst)
}

/// The Credential Manager target that says an erase started and the page's data isn't cleared yet
/// (`<prefix>erase-pending`): written before anything goes, deleted once WebView2's clear is done. Found at start, the
/// erase runs again (the app quit, crashed or Windows shut down in between: nothing else would find the unlink again).
pub fn pending_target() -> String {
    format!("{}erase-pending", crate::tokens::prefix())
}

/// Where the pending mark is kept: Credential Manager on Windows; nowhere elsewhere.
fn pending_vault() -> Option<Box<dyn crate::tokens::Vault>> {
    #[cfg(windows)]
    {
        Some(Box::new(crate::tokens::CredentialManager))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// The pending mark's values: the whole erase is still to run, or only the page's clear (the native erase was done,
/// so a sign-in made since is kept).
const PENDING_ALL: &str = "1";
const PENDING_PAGE: &str = "page";

/// What a start finds of an erase that didn't finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// nothing pending
    Nothing,
    /// the whole erase is still to run (also: kept pending by the bridge, then the app ended before the erase began)
    All,
    /// only the page's clear is left
    Page,
}

/// What `v` keeps as pending (an unreadable mark counts as nothing: there is nothing to go on).
pub fn found_at_start(v: &dyn crate::tokens::Vault) -> Found {
    match v.read(&pending_target()) {
        Ok(Some(s)) if s == PENDING_PAGE => Found::Page,
        Ok(Some(s)) if !s.is_empty() => Found::All,
        _ => Found::Nothing,
    }
}

/// How many times the pending mark is written before the erase goes on without it (issue #36 ruling 2).
pub const PENDING_TRIES: u32 = 3;

/// Keeps `value` as the pending mark in `v`, up to [`PENDING_TRIES`] times (a short wait between); true once it reads
/// back. Never silent: each refusal is logged.
pub fn keep_pending(v: &dyn crate::tokens::Vault, value: &str) -> bool {
    let target = pending_target();
    for n in 1..=PENDING_TRIES {
        match v.write(&target, value) {
            Ok(()) if v.read(&target).ok().flatten().as_deref() == Some(value) => return true,
            Ok(()) => eprintln!("unlinked: keeping the erase as pending (try {n} of {PENDING_TRIES}): it didn't read back"),
            Err(e) => eprintln!("unlinked: keeping the erase as pending (try {n} of {PENDING_TRIES}): {e}"),
        }
        if n < PENDING_TRIES {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    false
}

/// The bridge's step before it forgets any token of an unlink it judged an erase (issue #36 ruling 1): the whole erase
/// is kept as pending, so the app ending from here on still erases at the next start. Not while an erase runs (its
/// own mark stands, and the bridge sends nothing then). Kept or not, the erase goes on; it tries the mark again itself
/// and tells the person when that fails too (ruling 2).
pub fn keep_pending_before_erase() {
    if wiping() {
        return;
    }
    if let Some(v) = pending_vault() {
        keep_pending(v.as_ref(), PENDING_ALL);
    }
}

/// What the person is told when the erase couldn't be kept as pending (issue #36 ruling 2).
pub const UNKEPT_NOTICE: &str = "This computer was unlinked from your account, so My Digital Well Being is removing its data now. Windows didn't let the app note that this is under way: if the app closes before it's done, the removal may need to be repeated.";

/// Tells the person, without waiting for an answer.
fn tell_unkept(app: &AppHandle) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
    eprintln!("unlinked: the erase couldn't be kept as pending; it goes on, and the person is told");
    app.dialog().message(UNKEPT_NOTICE).title("My Digital Well Being").kind(MessageDialogKind::Warning).show(|_| {});
}

/// At start: an erase that didn't finish runs again (only its page clear when the native erase was done).
pub fn resume_pending(app: &AppHandle) {
    let Some(v) = pending_vault() else { return };
    match found_at_start(v.as_ref()) {
        Found::Page => {
            eprintln!("unlinked: the page's data wasn't cleared before the app ended; clearing it now");
            erase(app, false);
        }
        Found::All => {
            eprintln!("unlinked: an erase didn't finish before the app ended; erasing again");
            erase(app, true);
        }
        Found::Nothing => {}
    }
}

/// What the native side keeps goes (the page's data is [`revoke`]'s): every token and the device id, the tracker's
/// records and their kept copy (and, unless `keep_settings`, the settings), and the temporary copies of files under
/// `files` (a copy still open in its app is left, as at Quit, and goes at the next start).
pub fn wipe_native(bridge: &crate::bridge::Bridge, tracking: &crate::tracking::Tracking, files: Option<&std::path::Path>, now: i64, keep_settings: bool) {
    bridge.forget_all();
    tracking.reset(now, keep_settings);
    if let Some(root) = files {
        crate::files::clear(root);
    }
}

/// The app's start page. Not read from the window: an erase resumed at start runs before the page has loaded, and
/// the window shows nothing but the app's own origin anyway (`nav.rs`).
fn start_page(_w: &tauri::WebviewWindow) -> Option<url::Url> {
    Some(crate::nav::app_start())
}

/// A 401 on sync: the sign-in is gone (the bridge forgot it); the page starts afresh and the SPA asks to sign in.
/// Nothing is erased. Not while an erase runs.
pub fn sign_in_again(app: &AppHandle) {
    if WIPING.load(Ordering::SeqCst) {
        return;
    }
    eprintln!("signed out: sync refused this computer's sign-in; the page asks to sign in (nothing erased)");
    if let Some(w) = app.get_webview_window("main") {
        if let Some(home) = start_page(&w) {
            let _ = w.navigate(home);
        }
    }
}

/// This computer's device was unlinked from somewhere else: erases and goes back to the start page (once at a time;
/// from any thread).
pub fn revoke(app: &AppHandle) {
    eprintln!("unlinked: this computer's device was unlinked from somewhere else; erasing this computer's data");
    erase(app, true);
}

/// The erase: the native side's (when `native`), then the page's. Kept as pending first, so an end of the app from
/// here on runs what is left again at the next start.
fn erase(app: &AppHandle, native: bool) {
    if WIPING.swap(true, Ordering::SeqCst) {
        return;
    }
    // kept as pending (again: the bridge kept it before the tokens went), tried PENDING_TRIES times; not kept, the erase
    // goes on all the same and the person is told it may need repeating (issue #36 ruling 2)
    let kept = match pending_vault() {
        Some(v) => keep_pending(v.as_ref(), if native { PENDING_ALL } else { PENDING_PAGE }),
        None => true,
    };
    if !kept {
        tell_unkept(app);
    }
    let w = app.get_webview_window("main");
    let home = w.as_ref().and_then(start_page);
    // off the page first: its timers, saves and calls stop with it, so nothing is written back
    if let Some(w) = &w {
        let _ = w.navigate("about:blank".parse().expect("about:blank"));
    }
    if native {
        let (now, _) = crate::tracking::now_and_offset();
        // (a lab build's open-file copies are in a folder of its own: lib.rs)
        let files = app.try_state::<crate::files::OpenFiles>().map(|f| f.root.clone());
        wipe_native(&app.state::<crate::bridge::Bridge>(), &app.state::<crate::tracking::Tracking>(), files.as_deref(), now, crate::bridge::base_override().is_some());
        // the native erase is done: only the page's clear is left (not kept: the mark still says all, and the next
        // start's erase takes a sign-in made since too; logged by keep_pending)
        if let Some(v) = pending_vault() {
            keep_pending(v.as_ref(), PENDING_PAGE);
        }
        crate::tray::refresh(app);
    }
    std::thread::spawn(move || {
        // `cleared`: the page's data is gone (or isn't this run's to clear): the pending mark goes
        let finish = move |w: Option<&tauri::WebviewWindow>, home: Option<url::Url>, cleared: bool| {
            if cleared {
                if let Some(v) = pending_vault() {
                    let _ = v.delete(&pending_target());
                }
            }
            if let (Some(w), Some(home)) = (w, home) {
                let _ = w.navigate(home);
            }
            WIPING.store(false, Ordering::SeqCst);
        };
        let Some(w) = w else { return finish(None, None, false) };
        std::thread::sleep(Duration::from_millis(800));
        // the start page only once WebView2 says the clear is done (it runs on after the call returns): it must not
        // open the old store, and the clear must not take what the new page writes
        let back = w.clone();
        let then = move |cleared: bool| finish(Some(&back), home, cleared);
        // a lab build: another server, or its Credential Manager targets under another prefix (review of #33)
        let lab = crate::bridge::base_override().is_some() || crate::tokens::prefix() != crate::tokens::TARGET_PREFIX;
        if !may_clear_profile(lab, std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_some()) {
            eprintln!("unlinked: a lab build with the app's own profile: its data is not cleared");
            return then(true);
        }
        // run once: from the clear's completion, or as not cleared when it can't start or WebView2 never calls back
        // (review of #32: the erase would hold the bridge shut until Quit); the pending mark stays for the next start
        let done = Once::new(Box::new(then));
        let timer = done.clone();
        std::thread::spawn(move || {
            std::thread::sleep(CLEAR_TIMEOUT);
            if timer.run(false) {
                eprintln!("unlinked: WebView2 never said the clear was done; back to the start page, tried again at the next start");
            }
        });
        let on_done = done.clone();
        if let Err(e) = clear_page_data(&w, Box::new(move |cleared| {
            on_done.run(cleared);
        })) {
            // the window is back on the start page all the same; the next start tries the clear again
            eprintln!("unlinked: clearing the page's data failed: {e}");
            done.run(false);
        }
    });
}

/// How long the erase waits for WebView2's clear to say it is done before it gives up on it for this run.
pub const CLEAR_TIMEOUT: Duration = Duration::from_secs(30);

/// A [`Then`] that runs at most once, whoever calls first.
#[derive(Clone)]
struct Once(std::sync::Arc<std::sync::Mutex<Option<Then>>>);
impl Once {
    fn new(f: Then) -> Self {
        Once(std::sync::Arc::new(std::sync::Mutex::new(Some(f))))
    }
    /// Runs it, unless it already ran: true when this call ran it.
    fn run(&self, cleared: bool) -> bool {
        let f = self.0.lock().unwrap_or_else(|p| p.into_inner()).take();
        match f {
            Some(f) => {
                f(cleared);
                true
            }
            None => false,
        }
    }
}

/// Whether the erase may clear the WebView's data: always for the real app; for a lab build (a debug build pointed at
/// another server, or keeping its targets under another prefix) only in a profile of its own
/// (`WEBVIEW2_USER_DATA_FOLDER`), never the profile the real app uses.
pub fn may_clear_profile(lab: bool, own_profile: bool) -> bool {
    !lab || own_profile
}

/// What runs after the clear, told whether the page's data is gone.
type Then = Box<dyn FnOnce(bool) + Send>;

/// Clears all of the WebView's data (IndexedDB, storage, cookies, cache), then `then(true)` (from WebView2's
/// completion), or `then(false)` when the clear couldn't start.
#[cfg(windows)]
fn clear_page_data(w: &tauri::WebviewWindow, then: Then) -> Result<(), String> {
    use webview2_com::ClearBrowsingDataCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Profile2, ICoreWebView2_13};
    use windows_core::Interface;
    // run once: from the completion, or at once when the clear can't start
    let then = std::sync::Arc::new(std::sync::Mutex::new(Some(then)));
    let run = |t: &std::sync::Mutex<Option<Then>>, cleared: bool| {
        if let Some(f) = t.lock().ok().and_then(|mut g| g.take()) {
            f(cleared);
        }
    };
    let on_done = then.clone();
    w.with_webview(move |pw| {
        // SAFETY: WebView2 COM calls on the webview's own thread (with_webview runs there), on interfaces it handed out.
        let started = unsafe {
            pw.controller().CoreWebView2().and_then(|core| core.cast::<ICoreWebView2_13>()).and_then(|c| c.Profile()).and_then(|p| p.cast::<ICoreWebView2Profile2>()).and_then(|p| {
                p.ClearBrowsingDataAll(&ClearBrowsingDataCompletedHandler::create(Box::new(move |r| {
                    run(&on_done, r.is_ok());
                    Ok(())
                })))
            })
        };
        if let Err(e) = started {
            eprintln!("unlinked: clearing the page's data could not start: {e}; back to the start page, tried again at the next start");
            run(&then, false);
        }
    })
    .map_err(|e| e.to_string())
}

#[cfg(not(windows))]
fn clear_page_data(w: &tauri::WebviewWindow, then: Then) -> Result<(), String> {
    w.clear_all_browsing_data().map_err(|e| e.to_string())?;
    then(true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::{TokenStore, Vault};
    use crate::tracker::{App, Sample};
    use crate::tracking::{consent_target, ignored_target, paused_target, Consent, IgnoredApps, OutboxFile, Tracking};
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

    /// A slot kept in the fake vault under `key`.
    struct Slot(FakeVault, &'static str);
    impl TokenStore for Slot {
        fn get(&self) -> Option<String> {
            self.0.read(self.1).unwrap()
        }
        fn set(&self, t: Option<String>) {
            match t {
                Some(t) => self.0.write(self.1, &t).unwrap(),
                None => self.0.delete(self.1).unwrap(),
            }
        }
    }

    /// The kept outbox, in memory, shared so the test can look at it.
    #[derive(Clone, Default)]
    struct MemFile(Arc<Mutex<Option<Vec<u8>>>>);
    impl OutboxFile for MemFile {
        fn read(&self) -> Result<Option<Vec<u8>>, String> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn write(&self, b: &[u8]) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(b.to_vec());
            Ok(())
        }
        fn delete(&self) -> Result<(), String> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    const TOKEN: &str = "com.onelifestack.desktop/https://homelab.tail38d2ad.ts.net:8445";
    const ID: &str = "com.onelifestack.desktop/device-id/https://homelab.tail38d2ad.ts.net:8445";
    const ACCOUNT: &str = "com.onelifestack.desktop/device-account/https://homelab.tail38d2ad.ts.net:8445";
    const MARK: &str = "com.onelifestack.desktop/signed-out-here/https://homelab.tail38d2ad.ts.net:8445";

    fn setup() -> (FakeVault, crate::bridge::Bridge, Tracking, MemFile) {
        let v = FakeVault::default();
        let base = crate::bridge::parse_base(crate::bridge::DEFAULT_API_BASE).unwrap();
        let slot = |k| Box::new(Slot(v.clone(), k));
        slot(TOKEN).set(Some("device-secret-unlinked".into()));
        slot(ID).set(Some("dev-unlinked".into()));
        slot(ACCOUNT).set(Some("u-alice".into()));
        slot(MARK).set(Some("dev-older".into()));
        let b = crate::bridge::Bridge::with_all_stores(base, slot(TOKEN), slot(ID), slot(ACCOUNT), slot(MARK));
        let file = MemFile::default();
        let t = Tracking::start_with(IgnoredApps::new(Box::new(v.clone()), ignored_target()), Box::new(v.clone()), Box::new(file.clone()), 0, 0);
        t.set_consent(true);
        t.ignored.save(&["steam.exe".into()]).unwrap();
        t.pause_until(1_000, 9_000_000, 0);
        t.lock().resume();
        for i in 0..4 {
            t.record(&Sample { at: 10_000 + i * 5_000, app: Some(App::new("a.exe", "A")), idle_ms: 0 }, 0);
        }
        t.record(&Sample { at: 30_000, app: None, idle_ms: 0 }, 0);
        assert!(t.lock().outbox.waiting());
        // what waits is kept on disk (issue #28), as it would be after a minute
        t.persist();
        assert!(file.0.lock().unwrap().is_some());
        (v, b, t, file)
    }

    #[test]
    fn an_unlinked_computer_keeps_no_token_no_settings_no_records_and_no_kept_outbox() {
        let (v, b, t, file) = setup();
        // a file opened in its own app earlier: its temporary copy goes too
        let root = std::env::temp_dir().join(format!("ols-revoke-test-{}", std::process::id()));
        std::fs::create_dir_all(root.join("run-1")).unwrap();
        std::fs::write(root.join("run-1").join("payslip.pdf"), b"%PDF").unwrap();
        wipe_native(&b, &t, Some(&root), 60_000, false);
        assert!(!root.exists(), "the file copies stayed");
        assert!(v.0.lock().unwrap().is_empty(), "left in Credential Manager: {:?}", v.0.lock().unwrap().keys().collect::<Vec<_>>());
        assert_eq!(b.device_id(), None, "the device id goes too (the next sign-in's list would erase again)");
        assert_eq!(b.signed_out_here(), None);
        assert!(!t.lock().outbox.waiting(), "records still wait for the page");
        assert_eq!(*file.0.lock().unwrap(), None, "the kept screen-time file stayed");
        assert_eq!(t.consent(), Consent::NotAsked, "tracking stays off until asked again");
        assert!(t.lock().ignored().is_empty());
        assert!(!t.lock().is_paused(70_000));
        // nothing is recorded now
        t.record(&Sample { at: 70_000, app: Some(App::new("a.exe", "A")), idle_ms: 0 }, 0);
        t.record(&Sample { at: 75_000, app: Some(App::new("a.exe", "A")), idle_ms: 0 }, 0);
        assert!(t.lock().seen().is_empty());
    }

    #[test]
    fn an_unlinked_computer_keeps_no_sign_in_through_accounts() {
        // the refresh token (Credential Manager) and the access token go with the rest
        let (v, b, t, _) = setup();
        let accounts = url::Url::parse("https://homelab.tail38d2ad.ts.net:8447").unwrap();
        let target = crate::tokens::refresh_target(&accounts);
        let a = std::sync::Arc::new(crate::account::Account::new(accounts, Box::new(crate::tokens::PersistentTokenStore::load(v.clone(), target.clone()))));
        assert!(a.signed_in_with(crate::signin::Tokens { access: "access-unlinked".into(), refresh: "refresh-unlinked".into(), expires_at: i64::MAX }));
        b.set_signin(a.clone());
        // the session's end on the server runs on Tauri's runtime
        tauri::async_runtime::block_on(async { wipe_native(&b, &t, None, 60_000, false) });
        assert!(!a.signed_in());
        assert_eq!(a.held_access(), None);
        assert_eq!(v.read(&target).unwrap(), None, "the refresh token stayed in Credential Manager");
    }

    #[test]
    fn the_lab_erases_its_own_tokens_and_outbox_and_never_the_users_settings() {
        let (v, b, t, file) = setup();
        wipe_native(&b, &t, None, 60_000, true);
        let left: Vec<String> = v.0.lock().unwrap().keys().cloned().collect();
        for k in [TOKEN, ID, ACCOUNT, MARK] {
            assert!(!left.iter().any(|l| l == k), "{k} stayed");
        }
        for k in [ignored_target(), paused_target(), consent_target()] {
            assert!(left.contains(&k), "{k} was deleted");
        }
        assert!(!t.lock().outbox.waiting());
        assert_eq!(*file.0.lock().unwrap(), None, "the lab's kept outbox stayed");
    }

    #[test]
    fn a_plain_401_asks_to_sign_in_and_only_an_unlink_from_elsewhere_erases() {
        // the session-ended path reloads the start page and erases nothing; the erase is the unlinked hook's only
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
    fn the_end_of_the_clear_runs_once_whoever_comes_first() {
        // the completion and the timeout race: the first one ends the erase (clears WIPING, keeps or deletes the
        // pending mark), the other does nothing
        let runs = Arc::new(Mutex::new(Vec::new()));
        let r = runs.clone();
        let done = Once::new(Box::new(move |cleared| r.lock().unwrap().push(cleared)));
        let timer = done.clone();
        assert!(timer.run(false), "the timeout came first");
        assert!(!done.run(true), "the late completion ran again");
        assert_eq!(*runs.lock().unwrap(), vec![false], "the pending mark must stay: the clear isn't known done");
        assert!(CLEAR_TIMEOUT >= Duration::from_secs(10) && CLEAR_TIMEOUT <= Duration::from_secs(60));
    }

    #[test]
    fn what_a_start_finds_of_an_erase_kept_as_pending() {
        // issue #36 ruling 1: the bridge keeps the whole erase as pending before any token goes; a start that finds it
        // runs the whole erase, one that finds only the page's clear left runs that alone, and none runs nothing
        let v = FakeVault::default();
        assert_eq!(found_at_start(&v), Found::Nothing);
        assert!(keep_pending(&v, PENDING_ALL));
        assert_eq!(found_at_start(&v), Found::All);
        assert!(keep_pending(&v, PENDING_PAGE));
        assert_eq!(found_at_start(&v), Found::Page);
        v.delete(&pending_target()).unwrap();
        assert_eq!(found_at_start(&v), Found::Nothing);
        // the app keeps it through this hook, set before the window exists
        assert!(include_str!("lib.rs").contains("on_erase_pending(Box::new(revoke::keep_pending_before_erase))"));
    }

    /// Credential Manager refusing every write (or taking it and reading back nothing), counting the tries.
    #[derive(Clone, Default)]
    struct Failing {
        tries: Arc<Mutex<u32>>,
        loses_it: bool,
    }
    impl Vault for Failing {
        fn read(&self, _: &str) -> Result<Option<String>, String> {
            Ok(None)
        }
        fn write(&self, _: &str, _: &str) -> Result<(), String> {
            *self.tries.lock().unwrap() += 1;
            if self.loses_it {
                Ok(())
            } else {
                Err("Credential Manager is locked".into())
            }
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn a_pending_mark_that_cant_be_kept_is_tried_three_times_and_the_erase_goes_on() {
        // issue #36 ruling 2 (review #6): never silent. Three tries, then false
        for loses_it in [false, true] {
            let v = Failing { loses_it, ..Default::default() };
            assert!(!keep_pending(&v, PENDING_ALL));
            assert_eq!(*v.tries.lock().unwrap(), PENDING_TRIES);
        }
        assert_eq!(PENDING_TRIES, 3);
        // one refusal, then taken: kept
        #[derive(Default)]
        struct SecondTime(FakeVault, Mutex<bool>);
        impl Vault for SecondTime {
            fn read(&self, t: &str) -> Result<Option<String>, String> {
                self.0.read(t)
            }
            fn write(&self, t: &str, s: &str) -> Result<(), String> {
                let mut refused = self.1.lock().unwrap();
                if !*refused {
                    *refused = true;
                    return Err("busy".into());
                }
                self.0.write(t, s)
            }
            fn delete(&self, t: &str) -> Result<(), String> {
                self.0.delete(t)
            }
        }
        let v = SecondTime::default();
        assert!(keep_pending(&v, PENDING_ALL));
        assert_eq!(found_at_start(&v), Found::All);
        // not kept: the erase goes on (nothing returns before the native erase and the page's clear) and the person
        // is told it may need repeating
        let src = include_str!("revoke.rs");
        let body = src.split("\nfn erase(app: &AppHandle, native: bool) {").nth(1).unwrap().split("\n}\n").next().unwrap();
        let at = |s: &str| body.find(s).unwrap_or_else(|| panic!("erase: {s}"));
        assert!(at("let kept = match pending_vault()") < at("if !kept {\n        tell_unkept(app);\n    }"));
        assert!(at("tell_unkept(app);") < at("wipe_native("));
        let before_native = &body[..at("wipe_native(")];
        assert_eq!(before_native.matches("return").count(), 1, "only the second erase at once returns early");
        assert!(UNKEPT_NOTICE.contains("may need to be repeated"));
        let tell = src.split("fn tell_unkept(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(tell.contains(".message(UNKEPT_NOTICE)") && tell.contains(".show(|_| {})"), "told without waiting");
    }

    #[test]
    fn a_debug_build_on_another_server_never_clears_the_real_apps_profile() {
        // the app's own server: always; the lab (another server) only in a scratch profile of its own
        assert!(may_clear_profile(false, false));
        assert!(may_clear_profile(false, true));
        assert!(may_clear_profile(true, true));
        assert!(!may_clear_profile(true, false), "a debug exe started by hand on OLS_API_BASE would clear the owner's data");
    }

    #[test]
    fn the_start_page_comes_only_after_the_clear_is_done() {
        // wry's clear returns before WebView2 is done; the start page is opened from the completion handler
        // review of #29: the erase is kept as pending before anything goes, and the page is left before the native
        // erase, so no call of the old page lands after it
        let src = include_str!("revoke.rs");
        let body = src.split("pub fn revoke(").nth(1).unwrap().split("pub fn may_clear_profile").next().unwrap();
        let at = |s: &str| body.find(s).unwrap_or_else(|| panic!("revoke: {s}"));
        // (issue #36 ruling 2: the write is keep_pending's, tried PENDING_TRIES times)
        assert!(at("keep_pending(v.as_ref(), if native") < at("about:blank") && at("about:blank") < at("wipe_native("));
        assert!(at("wipe_native(") < at("clear_page_data(&w"), "the native erase before the page's clear");
        // a clear that didn't finish runs again alone: a sign-in made since isn't taken by a second native erase
        assert!(at("wipe_native(") < at("PENDING_PAGE);") && at("PENDING_PAGE);") < at("clear_page_data(&w"));
        let resume = src.split("pub fn resume_pending(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(resume.contains("found_at_start(v.as_ref())") && resume.contains("Found::Page =>"));
        assert!(resume.find("erase(app, false)") < resume.find("erase(app, true)"));
        let finish = body.split("let finish = move |").nth(1).unwrap().split("};").next().unwrap();
        assert!(finish.contains("if cleared {") && finish.contains("v.delete(&pending_target())") && finish.contains("w.navigate(home)"));
        assert!(body.contains("let then = move |cleared: bool| finish("), "the start page is the clear's `then`");
        assert!(!body.contains("clear_all_browsing_data"), "wry's clear doesn't wait");
        let clear = src.split("#[cfg(windows)]\nfn clear_page_data").nth(1).unwrap();
        assert!(clear.contains("ClearBrowsingDataCompletedHandler::create") && clear.contains("run(&on_done, r.is_ok())"));
        assert!(clear.contains("run(&then, false)"), "a clear that can't start leaves the erase pending");
        // review of #32: a completion that never comes ends the erase after CLEAR_TIMEOUT, as not cleared (pending kept)
        let timer = body.split("let timer = done.clone();").nth(1).unwrap();
        assert!(timer.contains("std::thread::sleep(CLEAR_TIMEOUT)") && timer.contains("timer.run(false)"));
        assert!(body.contains("let done = Once::new(Box::new(then));") && body.contains("done.run(false);"));
        assert!(body.contains("base_override().is_some()"), "the lab keeps the user's settings");
        // a lab build by its Credential Manager prefix alone never clears the real app's profile either
        assert!(body.contains("crate::tokens::prefix() != crate::tokens::TARGET_PREFIX"));
        // an erase that didn't finish runs again at the next start; the bridge sends nothing while one runs
        assert!(include_str!("lib.rs").contains("revoke::resume_pending(app.handle());"));
        let bridge = include_str!("bridge.rs");
        let send = bridge.split("pub async fn send(&self").nth(1).unwrap();
        assert!(send[..200].contains("if crate::revoke::wiping() {"));
    }
}
