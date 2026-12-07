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
//! this Windows user shares with the real app. The page's clear is asked for once WebView2's controller is there and
//! tried again with a growing wait (issue #36 ruling 3); not done within [`CLEAR_TIMEOUT`], the app stays locked (no
//! start page, no calls, no sign-in, "Finishing…" in the window), tries again every [`LATER_ROUND`], and the erase
//! stays pending for the next start (ruling 4).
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

/// The pending mark's values: the whole erase is still to run, or only the page's clear (the native erase was done, so
/// a sign-in made since keeps its native tokens; the WebView profile is cleared again, and its unsynced page data goes).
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

/// Keeps `value` as the pending mark in `v`, up to [`PENDING_TRIES`] times (`sleep` waits a short while between); true
/// once it reads back. Never silent: each refusal is logged.
pub fn keep_pending(v: &dyn crate::tokens::Vault, value: &str, mut sleep: impl FnMut(Duration)) -> bool {
    let target = pending_target();
    for n in 1..=PENDING_TRIES {
        match v.write(&target, value) {
            Ok(()) if v.read(&target).ok().flatten().as_deref() == Some(value) => return true,
            Ok(()) => eprintln!("unlinked: keeping the erase as pending (try {n} of {PENDING_TRIES}): it didn't read back"),
            Err(e) => eprintln!("unlinked: keeping the erase as pending (try {n} of {PENDING_TRIES}): {e}"),
        }
        if n < PENDING_TRIES {
            sleep(Duration::from_millis(100));
        }
    }
    false
}

/// [`keep_pending`] with no wait between the tries: for the thread serving the page's call (issue #37 item 1).
pub fn keep_pending_now(v: &dyn crate::tokens::Vault, value: &str) -> bool {
    keep_pending(v, value, |_| {})
}

/// The bridge's step before it forgets any token of an unlink it judged an erase (issue #36 ruling 1): the whole erase
/// is kept as pending, so the app ending from here on still erases at the next start. Not while an erase runs (its
/// own mark stands, and the bridge sends nothing then). Kept or not, the erase goes on; it tries the mark again itself
/// and tells the person when that fails too (ruling 2). This runs on the thread serving the page's call: the tries
/// follow each other with no wait (issue #37 item 1); the erase's own tries, on its own thread, wait between.
pub fn keep_pending_before_erase() {
    if wiping() {
        return;
    }
    if let Some(v) = pending_vault() {
        keep_pending_now(v.as_ref(), PENDING_ALL);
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
/// Runs here, in setup(), before tracking's consent is asked (the native erase resets it).
pub fn resume_pending(app: &AppHandle) {
    let Some(v) = pending_vault() else { return };
    match found_at_start(v.as_ref()) {
        Found::Page if begin() => {
            eprintln!("unlinked: the page's data wasn't cleared before the app ended; clearing it now");
            erase(app, false);
        }
        Found::All if begin() => {
            eprintln!("unlinked: an erase didn't finish before the app ended; erasing again");
            erase(app, true);
        }
        _ => {}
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
/// from any thread). Called by the bridge on the thread serving the page's call: the bridge is shut at once, and the
/// erase (its waits included) runs on a thread of its own (issue #37 item 1).
pub fn revoke(app: &AppHandle) {
    if !begin() {
        return;
    }
    eprintln!("unlinked: this computer's device was unlinked from somewhere else; erasing this computer's data");
    let app = app.clone();
    std::thread::spawn(move || erase(&app, true));
}

/// An erase starts: the bridge is shut from now on. False when one already runs (more 401s and unlinks change nothing).
fn begin() -> bool {
    !WIPING.swap(true, Ordering::SeqCst)
}

/// The erase, once [`begin`] shut the bridge: the native side's (when `native`), then the page's. Kept as pending
/// first, so an end of the app from here on runs what is left again at the next start.
fn erase(app: &AppHandle, native: bool) {
    // kept as pending (again: the bridge kept it before the tokens went), tried PENDING_TRIES times; not kept, the erase
    // goes on all the same and the person is told it may need repeating (issue #36 ruling 2)
    let kept = match pending_vault() {
        Some(v) => keep_pending(v.as_ref(), if native { PENDING_ALL } else { PENDING_PAGE }, std::thread::sleep),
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
        // the native erase is done: only the page's clear is left (not kept: the mark still says all, and finish()
        // keeps sign-in shut until it doesn't, issue #37 item 3; logged by keep_pending)
        if let Some(v) = pending_vault() {
            keep_pending(v.as_ref(), PENDING_PAGE, std::thread::sleep);
        }
        crate::tray::refresh(app);
    }
    std::thread::spawn(move || {
        // no window (never so in the app): nothing to clear the page's data with now; locked, pending, next start
        let Some(w) = w else {
            eprintln!("unlinked: no window to clear the page's data in; kept as pending for the next start");
            return;
        };
        std::thread::sleep(Duration::from_millis(800));
        // a lab build: another server, or its Credential Manager targets under another prefix (review of #33)
        let lab = crate::bridge::base_override().is_some() || crate::tokens::prefix() != crate::tokens::TARGET_PREFIX;
        if !may_clear_profile(lab, std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_some()) {
            eprintln!("unlinked: a lab build with the app's own profile: its data is not cleared");
            return finish(&w, home);
        }
        // the start page only once WebView2 says the clear is done (it runs on after the call returns): it must not
        // open the old store, and the clear must not take what the new page writes. A clear that can't start yet (at
        // start WebView2's controller may not be there) is tried again with a growing wait (issue #36 ruling 3)
        let mut round = 0u32;
        loop {
            if clear_with_retries(|left| try_clear(&w, left), std::thread::sleep, CLEAR_TIMEOUT) {
                return finish(&w, home);
            }
            // not cleared in time (review #3, issue #36 ruling 4): the old store must not open again, so no start page
            // and no sign-in; the bridge stays shut (WIPING), the mark stays, a short screen says why, and the clear
            // is tried again now and then (and at the next start)
            if round == 0 {
                eprintln!("unlinked: WebView2 didn't clear the page's data in time; locked until it does (tried again, and at the next start)");
            }
            show_finishing(&w);
            round += 1;
            std::thread::sleep(LATER_ROUND);
        }
    });
}

/// The page's data is gone (or isn't this run's to clear): the pending mark goes, the bridge opens, the start page loads.
/// A mark that can't go and still says the whole erase (its switch to the page's clear failed, or a late write put
/// "all" back) would wipe a sign-in made from now on at the next start: the app stays locked, as for a clear not done,
/// until the mark goes or reads back as page only (issue #37 item 3).
fn finish(w: &tauri::WebviewWindow, home: Option<url::Url>) {
    if let Some(v) = pending_vault() {
        let mut round = 0u32;
        while !settle_mark(v.as_ref(), std::thread::sleep) {
            if round == 0 {
                eprintln!("unlinked: the erase is done but its mark still says all of it; locked until it goes (a sign-in now would be erased at the next start)");
            }
            show_finishing(w);
            round += 1;
            std::thread::sleep(LATER_ROUND);
        }
    }
    // the bridge opens first: the window refuses the app's pages while it is shut (lib.rs, may_navigate), and the blank
    // page the window is on makes no calls
    FINISHING.off(|| {
        WIPING.store(false, Ordering::SeqCst);
        if let Some(home) = home {
            let _ = w.navigate(home);
        }
    });
}

/// The erase is done: its pending mark goes. True when the app may open: the mark is gone, or, read back as stored
/// (never what the erase believes it wrote: a late write may have put "all" back; a read that fails counts as "all"),
/// says only the page's clear is left, or is switched to that now (and reads back so). "Page only" keeps the native sign-in (tokens) at the next start, but that start clears
/// the WebView profile again: page data of a sign-in made since that hasn't synced is lost. False: the mark still says
/// the whole erase, and the next start would take a new sign-in with it.
pub fn settle_mark(v: &dyn crate::tokens::Vault, sleep: impl FnMut(Duration)) -> bool {
    let Err(e) = v.delete(&pending_target()) else { return true };
    eprintln!("unlinked: the erase is done but its pending mark stayed: {e}");
    // what is stored, read directly: a read that fails tells nothing (the mark may really say "all"), so it is treated
    // as "all" (re-review of PR #38)
    match v.read(&pending_target()) {
        Ok(None) => true,
        Ok(Some(m)) if m == PENDING_PAGE => true,
        Ok(Some(_)) | Err(_) => keep_pending(v, PENDING_PAGE, sleep),
    }
}

/// How long the erase waits, in all, for WebView2's clear to say it is done before the window shows "Finishing…"
/// (issue #36 ruling 4: the bridge stays shut and the start page stays away until the clear is done).
pub const CLEAR_TIMEOUT: Duration = Duration::from_secs(30);
/// The first wait before a clear that couldn't start (or that WebView2 answered as failed) is tried again; it doubles,
/// up to [`RETRY_WAIT_MAX`], within [`CLEAR_TIMEOUT`] (issue #36 ruling 3).
pub const FIRST_RETRY_WAIT: Duration = Duration::from_millis(500);
pub const RETRY_WAIT_MAX: Duration = Duration::from_secs(8);
/// After a round that didn't clear, the next one starts after this (the window says "Finishing…" meanwhile).
pub const LATER_ROUND: Duration = Duration::from_secs(60);

/// How one try at the clear ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Try {
    /// WebView2 said the clear is done
    Cleared,
    /// WebView2 answered, but not cleared
    Failed,
    /// it couldn't start: no WebView2 controller yet, or the call couldn't reach the webview
    NotStarted,
    /// started, and WebView2 never answered in the time left
    TimedOut,
}

/// One round of the clear: `attempt(time left)` tries it once and waits at most the time left for WebView2's answer.
/// A try that couldn't start or failed is tried again after a wait that doubles from [`FIRST_RETRY_WAIT`] (up to
/// [`RETRY_WAIT_MAX`]), while the round's `budget` lasts; a try WebView2 never answers ends the round. True when cleared.
pub fn clear_with_retries(mut attempt: impl FnMut(Duration) -> Try, mut sleep: impl FnMut(Duration), budget: Duration) -> bool {
    let mut left = budget;
    let mut wait = FIRST_RETRY_WAIT;
    loop {
        match attempt(left) {
            Try::Cleared => return true,
            Try::TimedOut => return false,
            Try::Failed | Try::NotStarted => {}
        }
        if wait >= left {
            return false;
        }
        sleep(wait);
        left -= wait;
        wait = (wait * 2).min(RETRY_WAIT_MAX);
    }
}

/// One try at clearing the page's data, waiting at most `left` for WebView2's answer.
fn try_clear(w: &tauri::WebviewWindow, left: Duration) -> Try {
    let (tx, rx) = std::sync::mpsc::channel();
    if let Err(e) = clear_page_data(w, Box::new(move |t| {
        let _ = tx.send(t);
    })) {
        eprintln!("unlinked: clearing the page's data could not reach the webview: {e}");
        return Try::NotStarted;
    }
    match rx.recv_timeout(left) {
        Ok(t) => t,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Try::TimedOut,
        // the webview dropped the call without running it
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Try::NotStarted,
    }
}

/// Whether the window shows "Finishing…" (issue #37 item 2), behind one small lock. Only the erase's thread changes it:
/// on with the text ([`Finishing::on`]), off as the start page opens ([`Finishing::off`], finish()). A page load only
/// reads it, writing the text again on a reload ([`Finishing::on_load`]); it decides under the same lock, so finish()
/// can't turn it off in between and leave the window on "Finishing…" (review of PR #38, 1).
pub struct Finishing(std::sync::Mutex<bool>);

impl Finishing {
    pub const fn new() -> Self {
        Finishing(std::sync::Mutex::new(false))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, bool> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The erase's thread: the screen is on, `show` writes it.
    pub fn on(&self, show: impl FnOnce()) {
        let mut g = self.lock();
        *g = true;
        show();
    }

    /// finish(): the screen is off, `open` loads the start page (a load deciding now is waited for).
    pub fn off(&self, open: impl FnOnce()) {
        let mut g = self.lock();
        *g = false;
        open();
    }

    /// A page load at `url` (`wiping`: the bridge is shut by an erase): `show` writes the text again, `leave` goes to
    /// the blank page ([`after_load`]). Never turns the screen on or off.
    pub fn on_load(&self, wiping: bool, url: &str, show: impl FnOnce(), leave: impl FnOnce()) {
        let g = self.lock();
        match after_load(wiping, *g, url) {
            AfterLoad::Show => show(),
            AfterLoad::Leave => leave(),
            AfterLoad::Nothing => {}
        }
    }

    pub fn is_on(&self) -> bool {
        *self.lock()
    }
}

impl Default for Finishing {
    fn default() -> Self {
        Self::new()
    }
}

static FINISHING: Finishing = Finishing::new();

/// What a finished page load does while an erase runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterLoad {
    /// no erase, or the blank page with no "Finishing…" to show: nothing
    Nothing,
    /// the blank page again while "Finishing…" is shown (a reload): the text goes back on it
    Show,
    /// any other page while the bridge is shut: off it, to the blank page (the old store must not open)
    Leave,
}

/// What a page load at `url` does; `wiping`: the bridge is shut by an erase (the whole time, the first clear round and
/// an erase resumed at start included: review of PR #38, 2); `finishing`: the window shows "Finishing…".
pub fn after_load(wiping: bool, finishing: bool, url: &str) -> AfterLoad {
    match (wiping, finishing, url) {
        (false, _, _) => AfterLoad::Nothing,
        (true, true, "about:blank") => AfterLoad::Show,
        (true, false, "about:blank") => AfterLoad::Nothing,
        (true, _, _) => AfterLoad::Leave,
    }
}

/// Whether the window may go to `url` (the app's own origin, nav.rs) now; `wiping`: the bridge is shut by an erase.
/// Only the blank page then: a page of the app would open the old store, e.g. sign_in_again's start page landing
/// after the erase's about:blank (review of PR #38, 2).
pub fn may_navigate(wiping: bool, url: &str) -> bool {
    !wiping || url == "about:blank"
}

/// The window finished loading `url` (lib.rs): while "Finishing…" is shown, it stays shown (issue #37 item 2).
pub fn page_loaded(w: &tauri::WebviewWindow, url: &url::Url) {
    FINISHING.on_load(wiping(), url.as_str(), || write_finishing(w), || {
        let _ = w.navigate("about:blank".parse().expect("about:blank"));
    });
}

/// What the window says while the clear isn't done (issue #36 ruling 4).
pub const FINISHING_TEXT: &str = "Finishing removing this computer's data, try again shortly";

/// The "Finishing…" screen on the blank page the window is on (fixed text, the app's own look; no page of the app is
/// loaded, so nothing of the old store opens).
fn show_finishing(w: &tauri::WebviewWindow) {
    FINISHING.on(|| write_finishing(w));
}

/// Writes the "Finishing…" text on the page the window is on.
fn write_finishing(w: &tauri::WebviewWindow) {
    let js = format!(
        "document.title='My Digital Well Being';document.documentElement.innerHTML='<body style=\"margin:0;height:100vh;display:flex;align-items:center;justify-content:center;font:15px Segoe UI,system-ui,sans-serif;background:Canvas;color:CanvasText;color-scheme:light dark\"><p>{}</p></body>'",
        FINISHING_TEXT.replace('\'', "\\'")
    );
    let _ = w.eval(js);
}

/// Whether the erase may clear the WebView's data: always for the real app; for a lab build (a debug build pointed at
/// another server, or keeping its targets under another prefix) only in a profile of its own
/// (`WEBVIEW2_USER_DATA_FOLDER`), never the profile the real app uses.
pub fn may_clear_profile(lab: bool, own_profile: bool) -> bool {
    !lab || own_profile
}

/// What runs after a try at the clear, told how it ended.
type Then = Box<dyn FnOnce(Try) + Send>;

/// Clears all of the WebView's data (IndexedDB, storage, cookies, cache), then `then` from WebView2's completion
/// ([`Try::Cleared`] or [`Try::Failed`]), or at once [`Try::NotStarted`] when there is no WebView2 controller yet or
/// the clear can't start.
#[cfg(windows)]
fn clear_page_data(w: &tauri::WebviewWindow, then: Then) -> Result<(), String> {
    use webview2_com::ClearBrowsingDataCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Profile2, ICoreWebView2_13};
    use windows_core::Interface;
    // run once: from the completion, or at once when the clear can't start
    let then = std::sync::Arc::new(std::sync::Mutex::new(Some(then)));
    let run = |t: &std::sync::Mutex<Option<Then>>, how: Try| {
        if let Some(f) = t.lock().ok().and_then(|mut g| g.take()) {
            f(how);
        }
    };
    let on_done = then.clone();
    w.with_webview(move |pw| {
        // SAFETY: WebView2 COM calls on the webview's own thread (with_webview runs there), on interfaces it handed out.
        // The clear is asked for only once the controller's CoreWebView2 exists (issue #36 ruling 3)
        let started = unsafe {
            pw.controller().CoreWebView2().and_then(|core| core.cast::<ICoreWebView2_13>()).and_then(|c| c.Profile()).and_then(|p| p.cast::<ICoreWebView2Profile2>()).and_then(|p| {
                p.ClearBrowsingDataAll(&ClearBrowsingDataCompletedHandler::create(Box::new(move |r| {
                    run(&on_done, if r.is_ok() { Try::Cleared } else { Try::Failed });
                    Ok(())
                })))
            })
        };
        if let Err(e) = started {
            eprintln!("unlinked: clearing the page's data could not start yet: {e}; tried again shortly");
            run(&then, Try::NotStarted);
        }
    })
    .map_err(|e| e.to_string())
}

#[cfg(not(windows))]
fn clear_page_data(w: &tauri::WebviewWindow, then: Then) -> Result<(), String> {
    w.clear_all_browsing_data().map_err(|e| e.to_string())?;
    then(Try::Cleared);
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
    fn a_clear_that_cant_start_yet_is_tried_again_with_a_growing_wait() {
        // issue #36 ruling 3 (review #1): at start WebView2's controller may not be there yet. The clear is tried again
        // (bounded, the wait doubling) instead of giving up to the start page; one that WebView2 answers as failed too
        let tries = Mutex::new(Vec::new());
        let slept = Mutex::new(Vec::new());
        let answers = Mutex::new(vec![Try::NotStarted, Try::NotStarted, Try::Failed, Try::Cleared]);
        let cleared = clear_with_retries(
            |left| {
                tries.lock().unwrap().push(left);
                answers.lock().unwrap().remove(0)
            },
            |d| slept.lock().unwrap().push(d),
            CLEAR_TIMEOUT,
        );
        assert!(cleared);
        let ms = |v: &Mutex<Vec<Duration>>| v.lock().unwrap().iter().map(|d| d.as_millis()).collect::<Vec<_>>();
        assert_eq!(ms(&slept), vec![500, 1_000, 2_000]);
        assert_eq!(ms(&tries), vec![30_000, 29_500, 28_500, 26_500], "each try waits at most what is left");
        // never there: bounded, and not cleared
        let n = Mutex::new(0);
        let total = Mutex::new(Duration::ZERO);
        let cleared = clear_with_retries(
            |_| {
                *n.lock().unwrap() += 1;
                Try::NotStarted
            },
            |d| *total.lock().unwrap() += d,
            CLEAR_TIMEOUT,
        );
        assert!(!cleared);
        assert!(*total.lock().unwrap() <= CLEAR_TIMEOUT && *n.lock().unwrap() <= 8, "unbounded: {} tries", n.lock().unwrap());
        assert!(RETRY_WAIT_MAX <= Duration::from_secs(10));
        // the clear is asked for from the controller's CoreWebView2; none yet is "not started", tried again
        let src = include_str!("revoke.rs");
        let clear = src.split("#[cfg(windows)]\nfn clear_page_data").nth(1).unwrap();
        assert!(clear.contains("pw.controller().CoreWebView2()") && clear.contains("run(&then, Try::NotStarted)"));
        let one = src.split("fn try_clear(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(one.contains("return Try::NotStarted;") && one.contains("rx.recv_timeout(left)"));
        assert!(one.contains("RecvTimeoutError::Timeout) => Try::TimedOut"));
        // retried on the erase's own thread, never in setup() (with_webview runs on the event loop setup() holds)
        let erase = src.split("\nfn erase(app: &AppHandle, native: bool) {").nth(1).unwrap().split("\n}\n").next().unwrap();
        let spawned = erase.split("std::thread::spawn(move || {").nth(1).expect("the clear runs on a thread of its own");
        assert!(spawned.contains("clear_with_retries(|left| try_clear(&w, left), std::thread::sleep, CLEAR_TIMEOUT)"));
    }

    #[test]
    fn a_clear_webview2_never_answers_keeps_the_app_locked() {
        // issue #36 ruling 4 (review #3; this replaces "after the timeout the start page loads"): a try WebView2 never
        // answers ends the round as not cleared, and then nothing opens: no start page, no pending mark deleted, the
        // bridge stays shut (WIPING), the window says "Finishing…", and no sign-in starts
        let n = Mutex::new(0);
        assert!(!clear_with_retries(
            |left| {
                *n.lock().unwrap() += 1;
                assert_eq!(left, CLEAR_TIMEOUT);
                Try::TimedOut
            },
            |_| panic!("a timed-out clear isn't waited on again in the same round"),
            CLEAR_TIMEOUT,
        ));
        assert_eq!(*n.lock().unwrap(), 1);
        assert!(CLEAR_TIMEOUT >= Duration::from_secs(10) && CLEAR_TIMEOUT <= Duration::from_secs(60));
        let src = include_str!("revoke.rs");
        let erase = src.split("\nfn erase(app: &AppHandle, native: bool) {").nth(1).unwrap().split("\n}\n").next().unwrap();
        let lock = erase.split("if clear_with_retries(").nth(1).unwrap();
        let (cleared, not) = lock.split_once("return finish(&w, home);").unwrap();
        assert!(cleared.starts_with("|left| try_clear(&w, left), std::thread::sleep, CLEAR_TIMEOUT) {"));
        // the not-cleared path: the screen, then the next round; never the start page or an open bridge
        assert!(not.contains("show_finishing(&w);") && not.contains("std::thread::sleep(LATER_ROUND);"));
        for opens in ["navigate(", "WIPING.store(false", "v.delete(", "finish("] {
            assert!(!not.contains(opens), "the not-cleared path does {opens}");
        }
        let no_window = erase.split("let Some(w) = w else {").nth(1).unwrap().split("};").next().unwrap();
        assert!(!no_window.contains("WIPING.store(false") && !no_window.contains("finish("));
        // only finish() opens again, and it is reached from a done clear (or a lab build that clears nothing)
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap();
        assert_eq!(code.matches("WIPING.store(false").count(), 1);
        let fin = src.split("\nfn finish(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(fin.contains("settle_mark(v.as_ref(), std::thread::sleep)") && fin.contains("w.navigate(home)") && fin.contains("WIPING.store(false"));
        assert!(src.split("pub fn settle_mark(").nth(1).unwrap().split("\n}\n").next().unwrap().contains("v.delete(&pending_target())"));
        assert_eq!(FINISHING_TEXT, "Finishing removing this computer's data, try again shortly");
        let screen = src.split("fn write_finishing(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(screen.contains("FINISHING_TEXT") && screen.contains("w.eval("));
        // no new sign-in while an erase runs, before the browser opens and before its tokens are kept
        let signin = include_str!("signin.rs").split("pub async fn account_sign_in(").nth(1).unwrap().split("\n}\n").next().unwrap();
        let checks: Vec<usize> = signin.match_indices("if crate::revoke::wiping() {").map(|(i, _)| i).collect();
        assert_eq!(checks.len(), 2);
        assert!(checks[0] < signin.find("sign_in(account.accounts()").unwrap());
        assert!(checks[1] < signin.find("account.signed_in_with(tokens)").unwrap());
        // the bridge sends nothing while it is locked
        let send = include_str!("bridge.rs").split("pub async fn send(&self").nth(1).unwrap();
        assert!(send[..200].contains("if crate::revoke::wiping() {"));
    }

    #[test]
    fn what_a_start_finds_of_an_erase_kept_as_pending() {
        // issue #36 ruling 1: the bridge keeps the whole erase as pending before any token goes; a start that finds it
        // runs the whole erase, one that finds only the page's clear left runs that alone, and none runs nothing
        let v = FakeVault::default();
        assert_eq!(found_at_start(&v), Found::Nothing);
        assert!(keep_pending_now(&v, PENDING_ALL));
        assert_eq!(found_at_start(&v), Found::All);
        assert!(keep_pending_now(&v, PENDING_PAGE));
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
            assert!(!keep_pending_now(&v, PENDING_ALL));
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
        assert!(keep_pending_now(&v, PENDING_ALL));
        assert_eq!(found_at_start(&v), Found::All);
        // not kept: the erase goes on (nothing returns before the native erase and the page's clear) and the person
        // is told it may need repeating
        let src = include_str!("revoke.rs");
        let body = src.split("\nfn erase(app: &AppHandle, native: bool) {").nth(1).unwrap().split("\n}\n").next().unwrap();
        let at = |s: &str| body.find(s).unwrap_or_else(|| panic!("erase: {s}"));
        assert!(at("let kept = match pending_vault()") < at("if !kept {\n        tell_unkept(app);\n    }"));
        assert!(at("tell_unkept(app);") < at("wipe_native("));
        let before_native = &body[..at("wipe_native(")];
        assert_eq!(before_native.matches("return").count(), 0, "nothing returns before the native erase");
        // a second erase at once is turned away before it starts (begin), by revoke and resume_pending alike
        assert_eq!(src.split("#[cfg(test)]\nmod tests").next().unwrap().matches("begin()").count(), 4);
        assert!(UNKEPT_NOTICE.contains("may need to be repeated"));
        let tell = src.split("fn tell_unkept(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(tell.contains(".message(UNKEPT_NOTICE)") && tell.contains(".show(|_| {})"), "told without waiting");
    }

    #[test]
    fn the_mark_before_an_erase_never_waits_on_the_calls_thread() {
        // issue #37 item 1: the bridge keeps the erase as pending on the thread serving the page's call. It still tries
        // PENDING_TRIES times there (ruling 1: before any token goes), but never sleeps between them
        let v = Failing::default();
        assert!(!keep_pending_now(&v, PENDING_ALL));
        assert_eq!(*v.tries.lock().unwrap(), PENDING_TRIES);
        // the waits between tries are the caller's choice: the erase's own thread waits, the call's doesn't
        let slept = Mutex::new(Vec::new());
        assert!(!keep_pending(&Failing::default(), PENDING_ALL, |d| slept.lock().unwrap().push(d)));
        assert_eq!(*slept.lock().unwrap(), vec![Duration::from_millis(100); PENDING_TRIES as usize - 1]);
        let src = include_str!("revoke.rs");
        let before = src.split("pub fn keep_pending_before_erase(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(before.contains("keep_pending_now(v.as_ref(), PENDING_ALL)") && !before.contains("sleep"));
        // the bridge's erase (revoke, from the call's thread) shuts the bridge at once, then runs on a thread of its own:
        // its mark, the native erase and the clear wait there
        let revoke = src.split("pub fn revoke(app: &AppHandle) {").nth(1).unwrap().split("\n}\n").next().unwrap();
        let at = |s: &str| revoke.find(s).unwrap_or_else(|| panic!("revoke: {s}"));
        assert!(at("if !begin() {") < at("std::thread::spawn(move || erase(&app, true));"));
        assert!(!revoke.contains("sleep") && !revoke.contains("keep_pending"));
        let erase = src.split("\nfn erase(app: &AppHandle, native: bool) {").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert_eq!(erase.matches("std::thread::sleep)").count(), 2, "the erase's two marks wait on its own thread");
        // an erase resumed at start stays where it was (setup() asks for tracking consent after it)
        let resume = src.split("pub fn resume_pending(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(resume.contains("erase(app, false)") && resume.contains("erase(app, true)") && !resume.contains("spawn"));
    }

    #[test]
    fn the_finishing_screen_comes_back_after_a_reload() {
        // issue #37 item 2: the "Finishing…" text was written once per LATER_ROUND; a reload of the window blanked it for
        // up to a minute. Every page load while it is shown puts it back; any other page while locked goes to about:blank
        // after_load(bridge shut by an erase, "Finishing…" shown, url)
        assert_eq!(after_load(false, false, "about:blank"), AfterLoad::Nothing);
        assert_eq!(after_load(false, false, "http://tauri.localhost/"), AfterLoad::Nothing);
        assert_eq!(after_load(true, true, "about:blank"), AfterLoad::Show);
        assert_eq!(after_load(true, true, "http://tauri.localhost/"), AfterLoad::Leave);
        assert_eq!(after_load(true, true, "http://tauri.localhost/screentime"), AfterLoad::Leave);
        // review of PR #38 (2): the guard covers the whole time the bridge is shut, not only the "Finishing…" screen:
        // the first clear round (30 s), an erase resumed at start, and sign_in_again's navigate(home) landing after the
        // erase's about:blank. The text itself only while it is shown
        assert_eq!(after_load(true, false, "http://tauri.localhost/"), AfterLoad::Leave);
        assert_eq!(after_load(true, false, "about:blank"), AfterLoad::Nothing);
        // the window refuses the app's pages while the bridge is shut (on_navigation), the blank page always
        assert!(!may_navigate(true, "http://tauri.localhost/"));
        assert!(!may_navigate(true, "tauri://localhost/screentime"));
        assert!(may_navigate(true, "about:blank"));
        assert!(may_navigate(false, "http://tauri.localhost/"));
        let src = include_str!("revoke.rs");
        // only the erase's thread turns the screen on (show_finishing) and finish() off, the start page opening under the
        // same lock; a page load only writes the text again (review of PR #38, 1:
        // a_page_load_never_turns_finishing_on_and_waits_for_finish)
        let screen = src.split("fn show_finishing(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(screen.contains("FINISHING.on(|| write_finishing(w))"));
        let fin = src.split("\nfn finish(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(fin.find("FINISHING.off(|| {").unwrap() < fin.find("w.navigate(home)").unwrap());
        let loaded = src.split("pub fn page_loaded(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(loaded.contains("FINISHING.on_load(") && loaded.contains("|| write_finishing(w)") && loaded.contains("about:blank"));
        assert!(!loaded.contains("show_finishing"));
        // the window tells it every finished load
        let lib = include_str!("lib.rs");
        assert!(lib.contains(".on_page_load(|w, p| {") && lib.contains("revoke::page_loaded(&w, p.url())"));
        assert!(lib.contains("p.event() == PageLoadEvent::Finished"));
        assert!(lib.contains("nav::Nav::Allow => revoke::may_navigate(revoke::wiping(), url.as_str()),"));
        let loaded = src.split("pub fn page_loaded(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(loaded.contains("FINISHING.on_load(wiping(), url.as_str(),"));
        // finish() opens the bridge before the start page loads, so on_navigation lets it through
        let fin = src.split("\nfn finish(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(fin.find("WIPING.store(false, Ordering::SeqCst);").unwrap() < fin.find("w.navigate(home)").unwrap());
    }

    #[test]
    fn a_page_load_never_turns_finishing_on_and_waits_for_finish() {
        // review of PR #38 (1): page_loaded read the flag, then show_finishing set it true; finish() on the erase's thread
        // could turn it off in between, leaving the app on "Finishing…" (and the flag on) until restart. Now a load decides
        // and writes under the lock, never turning it on; finish() waits for it, then turns it off and opens
        let f = Arc::new(Finishing::new());
        let events = Arc::new(Mutex::new(Vec::new()));
        // a load while off writes nothing and turns nothing on
        f.on_load(true, "about:blank", || events.lock().unwrap().push("show-while-off"), || events.lock().unwrap().push("leave"));
        assert!(!f.is_on() && events.lock().unwrap().is_empty());
        f.on(|| events.lock().unwrap().push("on"));
        let (inside, wait) = std::sync::mpsc::channel();
        let load = {
            let (f, e) = (f.clone(), events.clone());
            std::thread::spawn(move || {
                f.on_load(
                    true,
                    "about:blank",
                    || {
                        inside.send(()).unwrap();
                        // finish() runs now, on the erase's thread
                        std::thread::sleep(Duration::from_millis(150));
                        e.lock().unwrap().push("show");
                    },
                    || e.lock().unwrap().push("leave"),
                )
            })
        };
        wait.recv().unwrap();
        f.off(|| events.lock().unwrap().push("home"));
        load.join().unwrap();
        assert_eq!(*events.lock().unwrap(), vec!["on", "show", "home"], "the start page before the load's text, or the text after it");
        assert!(!f.is_on(), "the screen is on again after finish(): stuck until restart");
        // a late load after finish(): nothing
        f.on_load(true, "about:blank", || events.lock().unwrap().push("late"), || {});
        assert_eq!(events.lock().unwrap().len(), 3);
        assert!(!f.is_on());
    }

    /// Credential Manager refusing every write and every delete.
    #[derive(Default)]
    struct Stuck(FakeVault, bool);
    impl Vault for Stuck {
        fn read(&self, t: &str) -> Result<Option<String>, String> {
            self.0.read(t)
        }
        fn write(&self, t: &str, s: &str) -> Result<(), String> {
            if self.1 {
                return self.0.write(t, s);
            }
            Err("Credential Manager is locked".into())
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            Err("Credential Manager is locked".into())
        }
    }

    #[test]
    fn a_mark_that_still_says_all_and_cant_go_keeps_sign_in_shut() {
        // issue #37 item 3: the switch to "only the page's clear is left" failed, then the mark's delete failed too. Opened
        // now, a sign-in made next would be wiped by the next start's full erase. So the erase isn't done: the app stays
        // locked (as for a pending erase) until the mark goes or says only the page is left
        // Review of PR #38 (3): what decides is the mark as stored, read back, never what the erase believes it wrote (a
        // late "all" from the bridge may have replaced its "page only")
        let stuck = Stuck::default();
        stuck.0.write(&pending_target(), PENDING_ALL).unwrap();
        assert!(!settle_mark(&stuck, |_| {}), "opened with a mark that will erase the next sign-in");
        assert_eq!(found_at_start(&stuck), Found::All);
        // stored as "page only" (the switch went through): the next start only clears the page again: open
        stuck.0.write(&pending_target(), PENDING_PAGE).unwrap();
        assert!(settle_mark(&stuck, |_| {}));
        // the switch went through, then a late bridge write put "all" back: not open
        stuck.0.write(&pending_target(), PENDING_ALL).unwrap();
        assert!(!settle_mark(&stuck, |_| {}), "trusted a switch a late write undid");
        // the delete fails but the switch goes through now (read back): open, and the next start only clears the page
        let late = Stuck(FakeVault::default(), true);
        late.0.write(&pending_target(), PENDING_PAGE).unwrap();
        late.0.write(&pending_target(), PENDING_ALL).unwrap();
        assert!(settle_mark(&late, |_| {}));
        assert_eq!(found_at_start(&late), Found::Page);
        // a delete that fails with nothing stored: nothing to erase at the next start: open
        assert!(settle_mark(&Stuck::default(), |_| {}));
        // re-review of PR #38: a read that fails tells nothing (the mark may really say "all"): not open, unless "page
        // only" is written and reads back, which a store whose reads fail never does
        struct Blind(FakeVault);
        impl Vault for Blind {
            fn read(&self, _: &str) -> Result<Option<String>, String> {
                Err("Credential Manager is locked".into())
            }
            fn write(&self, t: &str, s: &str) -> Result<(), String> {
                self.0.write(t, s)
            }
            fn delete(&self, _: &str) -> Result<(), String> {
                Err("Credential Manager is locked".into())
            }
        }
        let blind = Blind(FakeVault::default());
        blind.0.write(&pending_target(), PENDING_ALL).unwrap();
        let tries = Mutex::new(0);
        assert!(!settle_mark(&blind, |_| *tries.lock().unwrap() += 1), "opened on a mark it couldn't read");
        assert_eq!(*tries.lock().unwrap(), PENDING_TRIES - 1, "the switch to page only was tried");
        assert_eq!(blind.0.read(&pending_target()).unwrap().as_deref(), Some(PENDING_PAGE));
        // the usual case: the mark goes
        let v = FakeVault::default();
        v.write(&pending_target(), PENDING_ALL).unwrap();
        assert!(settle_mark(&v, |_| {}));
        assert_eq!(found_at_start(&v), Found::Nothing);
        // finish() opens only once settled; meanwhile "Finishing…", retried every LATER_ROUND
        let src = include_str!("revoke.rs");
        let fin = src.split("\nfn finish(").nth(1).unwrap().split("\n}\n").next().unwrap();
        let (wait, open) = fin.split_once("while !settle_mark(v.as_ref(), std::thread::sleep) {").expect("finish waits for the mark");
        assert!(!wait.contains("navigate(") && !wait.contains("WIPING.store(false"));
        let (shut, after) = open.split_once("\n        }\n").unwrap();
        assert!(shut.contains("show_finishing(w);") && shut.contains("std::thread::sleep(LATER_ROUND);"));
        assert!(!shut.contains("navigate(") && !shut.contains("WIPING.store(false"));
        assert!(after.contains("w.navigate(home)") && after.contains("WIPING.store(false"));
        let settle = src.split("pub fn settle_mark(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(settle.contains("match v.read(&pending_target())") && !settle.contains("found_at_start") && !settle.contains("switched"));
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
        let clearing = at("clear_with_retries(|left| try_clear(&w, left)");
        assert!(at("wipe_native(") < clearing, "the native erase before the page's clear");
        // a clear that didn't finish runs again alone: a sign-in made since keeps its native tokens (not a second native
        // erase), though its unsynced page data goes with the profile
        assert!(at("wipe_native(") < at("PENDING_PAGE, std::thread::sleep)") && at("PENDING_PAGE, std::thread::sleep)") < clearing);
        let resume = src.split("pub fn resume_pending(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(resume.contains("found_at_start(v.as_ref())") && resume.contains("Found::Page if begin() =>"));
        assert!(resume.find("erase(app, false)") < resume.find("erase(app, true)"));
        // the start page (and the pending mark's delete) only from a clear WebView2 said is done: finish()
        assert!(body[clearing..].contains(") {\n                return finish(&w, home);\n            }"));
        assert!(!body.contains("clear_all_browsing_data"), "wry's clear doesn't wait");
        let clear = src.split("#[cfg(windows)]\nfn clear_page_data").nth(1).unwrap();
        assert!(clear.contains("ClearBrowsingDataCompletedHandler::create"));
        assert!(clear.contains("run(&on_done, if r.is_ok() { Try::Cleared } else { Try::Failed })"));
        // review of #32 / issue #36 ruling 4: a completion that never comes ends the round after CLEAR_TIMEOUT, as not
        // cleared: pending kept, and locked (a_clear_webview2_never_answers_keeps_the_app_locked)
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
