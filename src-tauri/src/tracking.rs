//! The tracker at run time: the 5 s loop, the "Apps to ignore" setting, and the two commands the page uses.
//!
//! **Delivery to the page.** The pinned SPA has no way yet to take usage from a native side (nothing in it listens for a
//! Tauri event, and its store writes `usage_hour`/`session` only from sync). So the narrowest thing is offered, and
//! nothing more: the page *pulls*. While records wait, the window gets a DOM event `olsscreentime` (at most once a
//! minute); the page calls `tracker_take { ack }` with the id of the batch it stored last, and gets the next batch
//! (`{id, hours: [{appId, hourStart, seconds}], sessions: [{appId, start, end}], apps: [{appId, name}]}`): it adds
//! `seconds` to its `usage_hour` row for (its deviceId, appId, hourStart), saves each session (id
//! `<deviceId>|<appId>|<start>`) and an `app_meta` for a new app (category from its built-in map), then acks. A batch
//! not acked comes again unchanged with the same id, so the page applies each id at most once (it keeps the ids it
//! applied, in the same transaction); ids start from the clock, so they don't repeat across runs.
//!
//! **What waits survives Quit and an update** (issue #28): signed out, the page takes nothing, so the outbox (bounded)
//! is kept in `<local app data>/screen-time.bin`, encrypted with DPAPI for this Windows user ([`ProtectedFile`]; never
//! a plain file), written once a minute, after every take, at Quit and at the end of the Windows session, and deleted
//! once nothing waits. At start it is read back, the batch out with the same id. A sign-in starts the nudges again
//! ([`Tracking::signed_in`]), so the page takes it as soon as it has a store.
//!
//! **Apps to ignore** (exe file names) are kept in Credential Manager like the token (DPAPI, this Windows user;
//! `com.onelifestack.desktop/settings/ignored-apps`), applied before anything is recorded. The page reads and sets them
//! with `tracker_settings`; until the SPA's Settings has a place for it, the tray's "Apps to ignore…" shows a small panel
//! (`bridge.js`).
use std::sync::Mutex;

use serde::Serialize;

use crate::tokens::{prefix, Vault};
use crate::tracker::{AppName, Batch, Tracker, NOTICE};

/// The Credential Manager target of the ignore list.
pub fn ignored_target() -> String {
    format!("{}settings/ignored-apps", prefix())
}
/// Credential Manager holds at most 2560 bytes per credential: the list must fit.
pub const MAX_IGNORED_BYTES: usize = 2560;

/// The ignore list, kept in a vault (Credential Manager in the app).
pub struct IgnoredApps {
    vault: Box<dyn Vault>,
    target: String,
}

impl IgnoredApps {
    pub fn new(vault: Box<dyn Vault>, target: String) -> Self {
        Self { vault, target }
    }
    pub fn load(&self) -> Vec<String> {
        match self.vault.read(&self.target) {
            Ok(Some(s)) => serde_json::from_str(&s).unwrap_or_default(),
            Ok(None) => Vec::new(),
            Err(e) => {
                eprintln!("settings: reading {}: {e}", self.target);
                Vec::new()
            }
        }
    }
    /// Stores the list (exe names, lower case, sorted, no duplicates); an empty list deletes the credential.
    pub fn save(&self, ids: &[String]) -> Result<Vec<String>, String> {
        let mut v: Vec<String> = ids.iter().map(|i| i.trim().to_ascii_lowercase()).filter(|i| !i.is_empty() && i.len() <= 260).collect();
        v.sort();
        v.dedup();
        if v.is_empty() {
            self.vault.delete(&self.target)?;
            return Ok(v);
        }
        let json = serde_json::to_string(&v).map_err(|e| e.to_string())?;
        if json.len() > MAX_IGNORED_BYTES {
            return Err("That's more apps than can be kept: remove a few first.".into());
        }
        self.vault.write(&self.target, &json)?;
        Ok(v)
    }
}

/// The Credential Manager target of a pause's end (epoch ms), so a pause survives a restart.
pub fn paused_target() -> String {
    format!("{}settings/paused-until", prefix())
}

/// The Credential Manager target of the person's answer to "may My Digital Well Being track?" ("on" / "off").
pub fn consent_target() -> String {
    format!("{}settings/tracking", prefix())
}

/// The person's answer: nothing is recorded until it is [`Consent::Allowed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Consent {
    NotAsked,
    Allowed,
    Declined,
}

/// Where the outbox is kept between runs (a [`ProtectedFile`] in the app).
pub trait OutboxFile: Send + Sync {
    fn read(&self) -> Result<Option<Vec<u8>>, String>;
    fn write(&self, bytes: &[u8]) -> Result<(), String>;
    fn delete(&self) -> Result<(), String>;
    /// Moves a copy this run can't read out of the way (kept, never overwritten by this run's writes).
    fn set_aside(&self) {}
    /// Deletes the copy set aside, if any (the erase, issue #29).
    fn delete_aside(&self) {}
}

/// Keeps nothing (tests that don't restart; a platform with no protected store).
pub struct NoFile;
impl OutboxFile for NoFile {
    fn read(&self) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
    fn write(&self, _: &[u8]) -> Result<(), String> {
        Err("nowhere to keep it on this platform".into())
    }
    fn delete(&self) -> Result<(), String> {
        Ok(())
    }
}

/// The outbox's file name: `screen-time.bin` under the app's own prefix; a lab build's prefix (`OLS_CRED_PREFIX`, debug
/// builds only) gets a file of its own, so a lab run never reads or replaces the owner's (issue #19). A release build
/// always uses `screen-time.bin`: installcheck runs those only as a Windows user that has never had the app.
pub fn outbox_file_name(prefix: &str) -> String {
    if prefix == crate::tokens::TARGET_PREFIX {
        return "screen-time.bin".into();
    }
    let tag: String = prefix.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    format!("screen-time-{}.bin", tag.trim_matches('-'))
}

/// A file encrypted with DPAPI for this Windows user (`CryptProtectData`): only this user on this computer can read it,
/// as with Credential Manager. Written whole to a temporary name first, then moved over the old one.
pub struct ProtectedFile {
    pub path: std::path::PathBuf,
}

impl OutboxFile for ProtectedFile {
    fn read(&self) -> Result<Option<Vec<u8>>, String> {
        match std::fs::read(&self.path) {
            Ok(b) => unprotect(&b).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    fn write(&self, bytes: &[u8]) -> Result<(), String> {
        let sealed = protect(bytes)?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = self.path.with_extension("bin.new");
        std::fs::write(&tmp, &sealed).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })
    }
    fn delete(&self) -> Result<(), String> {
        match std::fs::remove_file(&self.path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }
    fn set_aside(&self) {
        // still encrypted; the last one set aside is replaced
        let aside = self.aside();
        let _ = std::fs::remove_file(&aside);
        if let Err(e) = std::fs::rename(&self.path, &aside) {
            eprintln!("tracking: setting the unreadable copy aside: {e}");
        }
    }
    fn delete_aside(&self) {
        match std::fs::remove_file(self.aside()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => eprintln!("tracking: deleting the unreadable copy: {e}"),
            _ => {}
        }
    }
}

impl ProtectedFile {
    /// Where an unreadable copy is set aside: next to the file, under its own name (a lab build's is its own too).
    fn aside(&self) -> std::path::PathBuf {
        self.path.with_extension("bin.unreadable")
    }
}

/// DPAPI, this Windows user, no UI.
#[cfg(windows)]
fn dpapi(input: &[u8], seal: bool) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Foundation::{GetLastError, LocalFree};
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
    let len = u32::try_from(input.len()).map_err(|_| "too large".to_string())?;
    let data_in = CRYPT_INTEGER_BLOB { cbData: len, pbData: input.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    // SAFETY: `data_in` points at `input` (alive for the call, only read); `out` is filled by the call with memory we
    // free with LocalFree below; every other pointer argument is null, which both calls allow.
    let ok = unsafe {
        if seal {
            CryptProtectData(&data_in, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&data_in, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        }
    };
    if ok == 0 {
        // SAFETY: no arguments; reads this thread's last error.
        return Err(format!("Windows error {}", unsafe { GetLastError() }));
    }
    // SAFETY: on success `out` holds `cbData` bytes at `pbData`, allocated with LocalAlloc; copied, then freed once.
    let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
    unsafe { LocalFree(out.pbData as _) };
    Ok(v)
}

#[cfg(windows)]
fn protect(b: &[u8]) -> Result<Vec<u8>, String> {
    dpapi(b, true)
}
#[cfg(windows)]
fn unprotect(b: &[u8]) -> Result<Vec<u8>, String> {
    dpapi(b, false)
}
// elsewhere there is no protected store yet: nothing is written (never a plain file)
#[cfg(not(windows))]
fn protect(_: &[u8]) -> Result<Vec<u8>, String> {
    Err("no protected store on this platform".into())
}
#[cfg(not(windows))]
fn unprotect(_: &[u8]) -> Result<Vec<u8>, String> {
    Err("no protected store on this platform".into())
}

pub struct Tracking {
    pub tracker: Mutex<Tracker>,
    pub ignored: IgnoredApps,
    /// the other settings (Credential Manager in the app): the pause's end, the consent
    settings: Box<dyn Vault>,
    consent: Mutex<Consent>,
    /// where the outbox is kept between runs
    file: Box<dyn OutboxFile>,
    /// held while the outbox is copied and written, so two writes never land out of order: the bytes last written
    /// (None: unknown, write next time). Taken before the tracker's lock, never after it.
    kept: Mutex<Option<Vec<u8>>>,
    /// sign-ins through accounts this run: one starts the nudges again (an outbox that waited while signed out)
    sign_ins: std::sync::atomic::AtomicU64,
}

impl Tracking {
    /// [`Tracking::start_with`] keeping nothing between runs (tests).
    #[cfg(test)]
    pub fn start(ignored: IgnoredApps, settings: Box<dyn Vault>, now: i64, offset: i64) -> Self {
        Self::start_with(ignored, settings, Box::new(NoFile), now, offset)
    }

    /// Loads the ignore list, a pause still running and what waited for the page at the last Quit into a new tracker.
    pub fn start_with(ignored: IgnoredApps, settings: Box<dyn Vault>, file: Box<dyn OutboxFile>, now: i64, offset: i64) -> Self {
        let mut t = Tracker::new();
        // batch ids from the clock: an ack the page kept from an earlier run never matches one of this run
        t.outbox = crate::tracker::Outbox::starting_at(now);
        let mut kept = None;
        match file.read() {
            Ok(Some(bytes)) => match serde_json::from_slice::<crate::tracker::Saved>(&bytes) {
                Ok(s) if s.version == crate::tracker::Saved::VERSION => {
                    t.outbox = crate::tracker::Outbox::restore(s, now);
                    kept = Some(bytes);
                }
                // another version's copy, or not one at all: kept aside, never deleted by this run's first write
                Ok(s) => {
                    eprintln!("tracking: the kept screen time is version {}; set aside, starting empty", s.version);
                    file.set_aside();
                    kept = Some(Vec::new());
                }
                Err(e) => {
                    eprintln!("tracking: the kept screen time can't be read ({e}); set aside, starting empty");
                    file.set_aside();
                    kept = Some(Vec::new());
                }
            },
            Ok(None) => {}
            Err(e) => {
                eprintln!("tracking: reading the kept screen time: {e}; set aside, starting empty");
                file.set_aside();
                // "nothing kept": an empty outbox doesn't delete it, should the move have failed
                kept = Some(Vec::new());
            }
        }
        t.set_ignored(&ignored.load(), now, offset);
        match settings.read(&paused_target()) {
            Ok(Some(s)) => match s.parse::<i64>() {
                Ok(until) if until > now => t.pause(now, until, offset),
                // over while the app was closed (or unreadable): gone
                _ => {
                    let _ = settings.delete(&paused_target());
                }
            },
            Ok(None) => {}
            Err(e) => eprintln!("settings: reading {}: {e}", paused_target()),
        }
        let consent = match settings.read(&consent_target()) {
            Ok(Some(s)) if s == "on" => Consent::Allowed,
            Ok(Some(s)) if s == "off" => Consent::Declined,
            Ok(_) => Consent::NotAsked,
            Err(e) => {
                eprintln!("settings: reading {}: {e}", consent_target());
                Consent::NotAsked
            }
        };
        Self {
            tracker: Mutex::new(t),
            ignored,
            settings,
            consent: Mutex::new(consent),
            file,
            kept: Mutex::new(kept),
            sign_ins: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Writes what waits for the page (or deletes the file when nothing does), unless it is what was written last.
    /// A write that fails is tried again next time.
    pub fn persist(&self) {
        let mut kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        let saved = {
            let t = self.lock();
            (!t.outbox.is_empty()).then(|| t.outbox.saved())
        };
        let bytes = match &saved {
            Some(s) => match serde_json::to_vec(s) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("tracking: copying the outbox: {e}");
                    return;
                }
            },
            None => Vec::new(),
        };
        if kept.as_deref() == Some(bytes.as_slice()) {
            return;
        }
        let done = if saved.is_some() { self.file.write(&bytes) } else { self.file.delete() };
        match done {
            Ok(()) => *kept = Some(bytes),
            Err(e) => {
                // the copy on disk is out of date now: a batch the page took since may be in it as loose hours, which a
                // restart would send again under a new id (counted twice). Better none than that; memory still has it
                eprintln!("tracking: keeping the screen time that waits: {e}; the old copy goes, tried again in a minute");
                if saved.is_some() {
                    let _ = self.file.delete();
                }
                *kept = None;
            }
        }
    }

    /// A sign-in through accounts finished: the page has a store again, so the nudges start over (they stop after a few
    /// with no take, which is what a signed-out page does).
    pub fn signed_in(&self) {
        self.sign_ins.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// How many sign-ins this run (the loop's [`Nudger`] reads it).
    pub fn sign_ins(&self) -> u64 {
        self.sign_ins.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn consent(&self) -> Consent {
        *self.consent.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The person's answer, kept (Credential Manager) so it holds after a restart.
    pub fn set_consent(&self, allow: bool) {
        self.set_consent_for_this_run(allow);
        if let Err(e) = self.settings.write(&consent_target(), if allow { "on" } else { "off" }) {
            eprintln!("settings: keeping the answer: {e}; it is asked again at the next start");
        }
    }

    /// The answer for this run only (the lab's debug answer: never written over the owner's own).
    pub fn set_consent_for_this_run(&self, allow: bool) {
        *self.consent.lock().unwrap_or_else(|p| p.into_inner()) = if allow { Consent::Allowed } else { Consent::Declined };
    }

    /// One reading, only when the person allowed tracking (PR #8 follow-up 2); false when it was not recorded.
    pub fn record(&self, s: &crate::tracker::Sample, offset: impl crate::tracker::Offset) -> bool {
        if self.consent() != Consent::Allowed {
            return false;
        }
        self.lock().sample(s, offset);
        true
    }

    /// Starts over (the erase after an unlink from elsewhere, revoke.rs, issue #29): what waits for the page, its kept
    /// copy (`screen-time.bin`), the open session, the ignore list, a pause and the answer go; tracking is off until
    /// asked again. With `keep_stored`, the settings in Credential Manager stay (the lab's fake server shares this
    /// Windows user's settings with the real app: they are never the lab's to delete); the kept outbox goes either way.
    pub fn reset(&self, now: i64, keep_stored: bool) {
        let mut fresh = Tracker::new();
        fresh.outbox = crate::tracker::Outbox::starting_at(now);
        *self.lock() = fresh;
        *self.consent.lock().unwrap_or_else(|p| p.into_inner()) = Consent::NotAsked;
        // the kept outbox goes with what was in memory, and so does a copy set aside as unreadable (review of #32: it is
        // this computer's screen time too, if older)
        self.persist();
        self.file.delete_aside();
        if keep_stored {
            return;
        }
        for target in [ignored_target(), paused_target(), consent_target()] {
            if let Err(e) = self.settings.delete(&target) {
                // an empty value reads as none (not asked, nothing ignored, no pause), as tokens.rs's tombstone does
                eprintln!("settings: deleting {target}: {e}; writing it empty");
                if let Err(e) = self.settings.write(&target, "") {
                    eprintln!("settings: emptying {target} failed too: {e}");
                }
            }
        }
    }

    /// Pause until `until` (the session in front ends now), kept across a restart.
    pub fn pause_until(&self, now: i64, until: i64, offset: impl crate::tracker::Offset) {
        self.lock().pause(now, until, offset);
        if let Err(e) = self.settings.write(&paused_target(), &until.to_string()) {
            eprintln!("settings: keeping the pause: {e}; it ends at a restart");
        }
    }

    pub fn resume(&self) {
        self.lock().resume();
        if let Err(e) = self.settings.delete(&paused_target()) {
            eprintln!("settings: forgetting the pause: {e}");
        }
    }
    pub fn lock(&self) -> std::sync::MutexGuard<'_, Tracker> {
        self.tracker.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub fn view(&self, now: i64) -> TrackerView {
        let t = self.lock();
        TrackerView { ignored: t.ignored(), seen: t.seen(), paused_until: t.paused_until().filter(|u| *u > now), notice: NOTICE }
    }
    /// What the page shows about tracking on this computer (`tracker_status`).
    pub fn status(&self, now: i64) -> TrackerStatus {
        let paused_until = self.lock().paused_until().filter(|u| *u > now);
        TrackerStatus { consent: self.consent(), paused_until }
    }
}

/// `tracker_status`'s answer: `{ consent: "allowed" | "declined" | "not_asked", pausedUntil: <epoch ms> | null }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerStatus {
    pub consent: Consent,
    pub paused_until: Option<i64>,
}

/// What the "Apps to ignore" panel shows.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerView {
    pub ignored: Vec<String>,
    /// apps seen in front this run
    pub seen: Vec<AppName>,
    pub paused_until: Option<i64>,
    pub notice: &'static str,
}

/// The clock and time zone the commands use (the loop's own OS side reads the window and idle time).
pub fn now_and_offset() -> (i64, i64) {
    #[cfg(windows)]
    {
        use crate::tracker::Os;
        let w = crate::tracker_win::Windows::default();
        let now = w.now_ms();
        (now, w.local_offset_ms(now))
    }
    #[cfg(not(windows))]
    {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        (now, 0)
    }
}

/// Nudges without a pull before the nudging stops (until the page pulls, or records wait afresh).
pub const MAX_UNANSWERED_NUDGES: u32 = 3;

/// When to nudge the page: while records wait, at most once a minute, and not after [`MAX_UNANSWERED_NUDGES`] with no
/// pull in between (an SPA that doesn't pull isn't poked for ever). A pull, the outbox emptying and filling again, or a
/// sign-in (a signed-out page takes nothing; signed in, it can) starts the count afresh, a sign-in at once.
#[derive(Debug, Default)]
pub struct Nudger {
    last: Option<i64>,
    unanswered: u32,
    takes: u64,
    sign_ins: u64,
}

impl Nudger {
    /// `takes`: how many takes the page made so far (the outbox counts them); `sign_ins`: sign-ins so far this run.
    pub fn due(&mut self, now: i64, waiting: bool, takes: u64, sign_ins: u64) -> bool {
        if takes != self.takes {
            self.takes = takes;
            self.unanswered = 0;
        }
        if sign_ins != self.sign_ins {
            self.sign_ins = sign_ins;
            self.unanswered = 0;
            self.last = None;
        }
        if !waiting {
            self.unanswered = 0;
            self.last = None;
            return false;
        }
        if self.unanswered >= MAX_UNANSWERED_NUDGES || self.last.is_some_and(|l| now >= l && now - l < 60_000) {
            return false;
        }
        self.unanswered += 1;
        self.last = Some(now);
        true
    }
}

/// Asks "may My Digital Well Being track?" with exactly the tracker's notice (Allow / Not now), and keeps the answer. One confirm
/// at a time. Shown from Rust: the window needs no dialog permission. (Until the SPA has its own permission screen.)
pub fn ask_consent(app: &tauri::AppHandle) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use tauri::Manager;
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    static ASKING: AtomicBool = AtomicBool::new(false);
    if ASKING.swap(true, Ordering::SeqCst) {
        return;
    }
    let answer = app.clone();
    app.dialog()
        .message(NOTICE)
        .title("My Digital Well Being")
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom("Allow".to_string(), "Not now".to_string()))
        .show(move |allow| {
            ASKING.store(false, Ordering::SeqCst);
            *LAST_ANSWER.lock().unwrap_or_else(|p| p.into_inner()) = Some(std::time::Instant::now());
            answer.state::<Tracking>().set_consent(allow);
            crate::tray::refresh(&answer);
            tell_page(&answer);
        });
}

/// The page's cue that tracking's status changed (an answer to the confirm, a pause starting or ending, a reset): it
/// calls `tracker_status` again.
pub const STATUS_JS: &str = "window.dispatchEvent(new Event('olstracking'))";

/// Sends [`STATUS_JS`] to the window.
pub fn tell_page(app: &tauri::AppHandle) {
    use tauri::Manager;
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.eval(STATUS_JS);
    }
}

/// Whether tracking is allowed on this computer and paused until when: the page shows "Tracking is off on this
/// computer" with a Turn on button from it (issue #19).
#[tauri::command]
pub fn tracker_status(state: tauri::State<'_, Tracking>) -> TrackerStatus {
    state.status(now_and_offset().0)
}

/// The page's Turn on button: the same confirm as the tray's "Turn on tracking…" (the notice, Allow / Not now). The page
/// can't set the answer: only the person's press in the confirm counts, and the page hears of it by `olstracking`.
/// Already allowed: no confirm. Answers with the status as it is now (before any answer).
/// Not within [`PAGE_ASK_PAUSE`] of the last answer, so a page can't put the confirm back up the moment it is answered.
#[tauri::command]
pub fn tracker_ask_consent(app: tauri::AppHandle, state: tauri::State<'_, Tracking>) -> TrackerStatus {
    let last = *LAST_ANSWER.lock().unwrap_or_else(|p| p.into_inner());
    if page_may_ask(state.consent(), last.map(|t| t.elapsed())) {
        ask_consent(&app);
    }
    state.status(now_and_offset().0)
}

/// The page's "Pause for 1 hour" / "Resume" (owner, 14 Dec 2026: Home): the tray's item, from the page. Pauses for
/// [`crate::tray::PAUSE_MS`] when `pause`, else resumes; only while tracking is allowed (otherwise nothing changes: the
/// page's Turn on asks first). Answers with the status as it is now.
#[tauri::command]
pub fn tracker_pause(app: tauri::AppHandle, state: tauri::State<'_, Tracking>, pause: bool) -> TrackerStatus {
    let (now, offset) = now_and_offset();
    if state.consent() == Consent::Allowed {
        let paused = state.lock().is_paused(now);
        if pause && !paused {
            state.pause_until(now, now + crate::tray::PAUSE_MS, offset);
        } else if !pause && paused {
            state.resume();
        }
        crate::tray::refresh(&app);
        tell_page(&app);
    }
    state.status(now)
}

/// When the confirm was last answered (any way: at start, the tray, the page).
static LAST_ANSWER: Mutex<Option<std::time::Instant>> = Mutex::new(None);
/// How long after an answer the page's Turn on shows no confirm.
pub const PAGE_ASK_PAUSE: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether the page's Turn on shows the confirm: not when tracking is already allowed, nor within [`PAGE_ASK_PAUSE`] of
/// the last answer (`since_answer`).
pub fn page_may_ask(consent: Consent, since_answer: Option<std::time::Duration>) -> bool {
    consent != Consent::Allowed && since_answer.is_none_or(|d| d >= PAGE_ASK_PAUSE)
}

/// The tracker loop's watch on the pause: true once when it starts or ends (by the tray or by its hour running out).
#[derive(Debug, Default)]
pub struct PauseWatch(Option<bool>);
impl PauseWatch {
    pub fn changed(&mut self, paused: bool) -> bool {
        let changed = self.0.is_some_and(|p| p != paused);
        self.0 = Some(paused);
        changed
    }
}

/// At start (the autostart launch hidden in the tray too): asks when the person never answered. Debug builds only (the
/// window check's lab part): `OLS_TRACKING_CONSENT=allow|decline` answers for this run without a dialog and without
/// writing over the stored answer.
pub fn ask_consent_at_start(app: &tauri::AppHandle) {
    use tauri::Manager;
    let state = app.state::<Tracking>();
    #[cfg(debug_assertions)]
    if let Ok(a) = std::env::var("OLS_TRACKING_CONSENT") {
        state.set_consent_for_this_run(a == "allow");
        return;
    }
    if state.consent() == Consent::NotAsked {
        ask_consent(app);
    }
}

/// How long Quit and a Windows shutdown wait for the page to take the last records.
pub const LAST_TAKE_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// The page's nudge: records wait (it calls `tracker_take`).
pub const NUDGE_JS: &str = "window.dispatchEvent(new Event('olsscreentime'))";

/// Windows asks whether it may end the session (it can still be cancelled): the open session's seconds so far go to
/// the outbox and the page is nudged; tracking goes on.
pub fn flush_now(app: &tauri::AppHandle) {
    use tauri::Manager;
    if let Some(t) = app.try_state::<Tracking>() {
        t.lock().settle(&zone);
        t.persist();
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.eval(NUDGE_JS);
    }
}

/// Keeps what still waits for the page (Quit and the end of the Windows session, after the last take's wait).
pub fn persist(app: &tauri::AppHandle) {
    use tauri::Manager;
    if let Some(t) = app.try_state::<Tracking>() {
        t.persist();
    }
}

/// Quit or Windows shutting down: the open session ends into the outbox, and the page is nudged to take it.
pub fn finish(app: &tauri::AppHandle) {
    use tauri::Manager;
    let (now, _) = now_and_offset();
    if let Some(t) = app.try_state::<Tracking>() {
        t.lock().quit(now, &zone);
        // kept now too: if the wait below is cut short, nothing recorded is lost
        t.persist();
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.eval(NUDGE_JS);
    }
}

/// Whether records still wait for the page (taken and acked: no).
pub fn waiting(app: &tauri::AppHandle) -> bool {
    use tauri::Manager;
    app.try_state::<Tracking>().is_some_and(|t| t.lock().outbox.waiting())
}

/// The page takes what waits (and acks the batch it stored last).
#[tauri::command]
pub fn tracker_take(state: tauri::State<'_, Tracking>, ack: Option<u64>) -> Batch {
    let b = state.lock().take(ack, &zone);
    // the kept copy follows every take: an acked batch must not come back after a restart under a new id
    state.persist();
    b
}

/// This computer's time zone, as a function of the instant (for [`crate::tracker::Offset`]).
pub fn zone(t: i64) -> i64 {
    #[cfg(windows)]
    {
        use crate::tracker::Os;
        crate::tracker_win::Windows::default().local_offset_ms(t)
    }
    #[cfg(not(windows))]
    {
        let _ = t;
        0
    }
}

/// The "Apps to ignore" list: read it, or (with `ignored`) replace it.
#[tauri::command]
pub fn tracker_settings(state: tauri::State<'_, Tracking>, ignored: Option<Vec<String>>) -> Result<TrackerView, String> {
    let (now, offset) = now_and_offset();
    if let Some(list) = ignored {
        let kept = state.ignored.save(&list)?;
        state.lock().set_ignored(&kept, now, offset);
    }
    Ok(state.view(now))
}

/// Debug builds only (the window check's lab part, like `OLS_API_BASE`): `OLS_TRACKER_SCRIPT=a.exe,b.exe` plays those
/// apps in front, two samples each in turn, with input at every sample, so a headless run records real sessions.
/// A release build never reads it.
pub struct Scripted {
    apps: Vec<String>,
    n: usize,
}

impl Scripted {
    pub fn from_env() -> Option<Self> {
        #[cfg(debug_assertions)]
        {
            let s = std::env::var("OLS_TRACKER_SCRIPT").ok()?;
            let apps: Vec<String> = s.split(',').map(|a| a.trim().to_ascii_lowercase()).filter(|a| !a.is_empty()).collect();
            (!apps.is_empty()).then_some(Self { apps, n: 0 })
        }
        #[cfg(not(debug_assertions))]
        {
            None
        }
    }
}

impl crate::tracker::Os for Scripted {
    fn now_ms(&self) -> i64 {
        now_and_offset().0
    }
    fn foreground(&mut self) -> Option<crate::tracker::App> {
        let id = &self.apps[(self.n / 2) % self.apps.len()];
        self.n += 1;
        Some(crate::tracker::App::new(id, &format!("{} (scripted)", id.trim_end_matches(".exe"))))
    }
    fn idle_ms(&self) -> u64 {
        0
    }
    fn local_offset_ms(&self, _at: i64) -> i64 {
        now_and_offset().1
    }
}

/// One reading of the OS. Which app is in front is asked only when the person allowed tracking (PR #8 follow-up 2); the
/// idle time is read always (presence, `presence.rs`: nothing is recorded from it).
pub fn read_os(os: &mut dyn crate::tracker::Os, allowed: bool) -> crate::tracker::Sample {
    let at = os.now_ms();
    let app = if allowed { os.foreground() } else { None };
    crate::tracker::Sample { at, app, idle_ms: os.idle_ms() }
}

/// Every 5 s: a sample, the tray's line, and a nudge to the page when records wait (at most once a minute).
#[cfg(windows)]
pub fn run_loop(app: tauri::AppHandle) {
    use std::time::Duration;
    use tauri::Manager;

    use crate::tracker::{today_label, MinuteFlush, Os, POLL_MS};

    std::thread::Builder::new()
        .name("tracker".into())
        .spawn(move || {
            let mut os: Box<dyn Os> = match Scripted::from_env() {
                Some(s) => Box::new(s),
                None => Box::new(crate::tracker_win::Windows::default()),
            };
            let mut nudger = Nudger::default();
            let mut flush = MinuteFlush::default();
            let mut keep = MinuteFlush::default();
            let mut input = crate::presence::InputFeed::default();
            let mut pause = PauseWatch::default();
            loop {
                let state = app.state::<Tracking>();
                // nothing at all about the app in front until the person allowed it (PR #8 follow-up 2)
                let sample = read_os(os.as_mut(), state.consent() == Consent::Allowed);
                let now = sample.at;
                // the time zone as a function: each piece counts with the offset in force then (DST)
                let zone = |t: i64| os.local_offset_ms(t);
                // nothing at all until the person allowed it (PR #8 follow-up 2)
                let recorded = state.record(&sample, &zone);
                let (label, paused, waiting, takes) = {
                    let mut t = state.lock();
                    // once a minute the open session's seconds go to the outbox: a crash loses at most a minute
                    if recorded && flush.due(now) {
                        t.settle(&zone);
                    }
                    (today_label(t.today_ms(now, &zone)), t.is_paused(now), t.outbox.waiting(), t.outbox.takes())
                };
                // once a minute what waits is kept (encrypted, issue #28): a crash or a Quit signed out loses at most a minute
                if keep.due(now) {
                    state.persist();
                }
                crate::tray::show_state(&app, &label, paused, state.consent() == Consent::Allowed);
                // a pause's hour ran out (or the tray started or ended one): the page shows it again
                if pause.changed(paused) {
                    tell_page(&app);
                }
                // presence: input anywhere on this computer since the last reading counts for the page (presence.rs);
                // the same idle reading, nothing recorded, and only while tracking is allowed (PR #10 follow-up 7)
                if crate::presence::passes_on(state.consent() == Consent::Allowed, input.reading(now, sample.idle_ms)) {
                    if let Some(w) = app.get_webview_window("main") {
                        let _ = w.eval(crate::presence::INPUT_JS);
                    }
                }
                if nudger.due(now, waiting, takes, state.sign_ins()) {
                    if let Some(w) = app.get_webview_window("main") {
                        let _ = w.eval(NUDGE_JS);
                    }
                }
                std::thread::sleep(Duration::from_millis(POLL_MS));
            }
        })
        .expect("tracker thread");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;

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

    /// The outbox's file, in memory, shared across "restarts".
    #[derive(Clone, Default)]
    struct MemFile(Arc<Mutex<Option<Vec<u8>>>>, Arc<Mutex<u32>>);
    impl OutboxFile for MemFile {
        fn read(&self) -> Result<Option<Vec<u8>>, String> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn write(&self, b: &[u8]) -> Result<(), String> {
            *self.1.lock().unwrap() += 1;
            *self.0.lock().unwrap() = Some(b.to_vec());
            Ok(())
        }
        fn delete(&self) -> Result<(), String> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    #[test]
    fn usage_recorded_signed_out_is_delivered_after_a_restart_and_a_sign_in() {
        // issue #28 I1: tracking on, signed out (the page takes nothing), Quit; the next start, the person signs in: the
        // page is nudged again and gets every second and session once
        use crate::tracker::{App, Sample};
        const M: i64 = 60_000;
        let (v, file) = (FakeVault::default(), MemFile::default());
        let start = |now| Tracking::start_with(IgnoredApps::new(Box::new(v.clone()), ignored_target()), Box::new(v.clone()), Box::new(file.clone()), now, 0);
        let t = start(1_000_000);
        t.set_consent(true);
        let mut n = Nudger::default();
        let mut nudges = 0;
        // ten minutes in a.exe; the page is at Sign in and never takes
        for i in 0..=120 {
            let at = 1_000_000 + i * 5_000;
            t.record(&Sample { at, app: Some(App::new("a.exe", "A")), idle_ms: 0 }, 0);
            if i % 12 == 0 {
                t.lock().settle(0);
                t.persist();
            }
            let (waiting, takes) = {
                let g = t.lock();
                (g.outbox.waiting(), g.outbox.takes())
            };
            nudges += n.due(at, waiting, takes, t.sign_ins()) as u32;
        }
        assert_eq!(nudges, MAX_UNANSWERED_NUDGES, "signed out: the nudges stop after three");
        // Quit: the open session ends into the outbox, the page doesn't take it in time, it is kept
        t.lock().quit(1_000_000 + 10 * M, 0);
        t.persist();
        drop(t);
        let kept = file.0.lock().unwrap().clone().expect("kept at Quit");
        assert!(String::from_utf8_lossy(&kept).contains("a.exe"), "this fake keeps it plain; the app's file is DPAPI (below)");

        // the next start (an update in between): it is all there, nothing taken yet
        let t = start(2_000_000_000);
        assert!(t.lock().outbox.waiting());
        let mut n = Nudger::default();
        let at = 2_000_000_000;
        let (waiting, takes) = {
            let g = t.lock();
            (g.outbox.waiting(), g.outbox.takes())
        };
        for k in 0..3 {
            assert!(n.due(at + k * M, waiting, takes, t.sign_ins()));
        }
        assert!(!n.due(at + 3 * M, waiting, takes, t.sign_ins()), "still signed out: quiet");
        // the person signs in (account.rs tells lib.rs, lib.rs tells tracking): nudged at once
        t.signed_in();
        assert!(n.due(at + 3 * M + 5_000, waiting, takes, t.sign_ins()));
        // the page takes, stores, acks
        let b = t.lock().take(None, 0);
        t.persist();
        assert_eq!(b.hours.iter().map(|h| h.seconds).sum::<u64>(), 600, "ten minutes");
        assert_eq!(b.sessions.len(), 1);
        assert_eq!((b.sessions[0].start, b.sessions[0].end), (1_000_000, 1_000_000 + 10 * M));
        assert_eq!(b.apps, vec![crate::tracker::AppName { app_id: "a.exe".into(), name: "A".into() }]);
        assert!(b.id >= 2_000_000_000, "a new run's ids come from its clock");
        // Quit before the ack: the same batch, same id, comes again after a restart (the page applies an id once)
        drop(t);
        let t = start(2_100_000_000);
        let again = t.lock().take(None, 0);
        assert_eq!(again, b);
        let empty = t.lock().take(Some(b.id), 0);
        assert!(empty.is_empty());
        t.persist();
        assert!(file.0.lock().unwrap().is_none(), "nothing waits: the file goes");
        drop(t);
        // and a restart after that delivers nothing twice
        let t = start(2_200_000_000);
        assert!(!t.lock().outbox.waiting());
        assert!(t.lock().take(None, 0).is_empty());
    }

    #[test]
    fn the_kept_outbox_is_written_only_when_it_changed_and_a_reset_deletes_it() {
        let (v, file) = (FakeVault::default(), MemFile::default());
        let t = Tracking::start_with(IgnoredApps::new(Box::new(v.clone()), ignored_target()), Box::new(v.clone()), Box::new(file.clone()), 0, 0);
        t.persist();
        assert_eq!(*file.1.lock().unwrap(), 0, "nothing waits: nothing written");
        t.set_consent(true);
        for i in 0..4 {
            t.record(&crate::tracker::Sample { at: i * 5_000, app: Some(crate::tracker::App::new("a.exe", "A")), idle_ms: 0 }, 0);
        }
        t.lock().settle(0);
        t.persist();
        t.persist();
        assert_eq!(*file.1.lock().unwrap(), 1, "written once for one change");
        t.reset(30_000, false);
        assert!(file.0.lock().unwrap().is_none());
    }

    /// Its writes fail; reads give `content`; counts deletes and set-asides.
    #[derive(Default)]
    struct BadFile {
        content: Option<Vec<u8>>,
        deletes: Arc<Mutex<u32>>,
        asides: Arc<Mutex<u32>>,
    }
    impl OutboxFile for BadFile {
        fn read(&self) -> Result<Option<Vec<u8>>, String> {
            Ok(self.content.clone())
        }
        fn write(&self, _: &[u8]) -> Result<(), String> {
            Err("disk full".into())
        }
        fn delete(&self) -> Result<(), String> {
            *self.deletes.lock().unwrap() += 1;
            Ok(())
        }
        fn set_aside(&self) {
            *self.asides.lock().unwrap() += 1;
        }
    }

    #[test]
    fn a_failed_write_takes_the_out_of_date_copy_away() {
        // review: a stale copy could hold a batch the page already took as loose hours, sent again after a restart
        let v = FakeVault::default();
        let f = BadFile::default();
        let deletes = f.deletes.clone();
        let t = Tracking::start_with(IgnoredApps::new(Box::new(v.clone()), ignored_target()), Box::new(v.clone()), Box::new(f), 0, 0);
        t.set_consent(true);
        for i in 0..4 {
            t.record(&crate::tracker::Sample { at: i * 5_000, app: Some(crate::tracker::App::new("a.exe", "A")), idle_ms: 0 }, 0);
        }
        t.lock().settle(0);
        t.persist();
        assert_eq!(*deletes.lock().unwrap(), 1);
    }

    #[test]
    fn a_copy_this_run_cant_read_is_set_aside_not_deleted() {
        let v = FakeVault::default();
        for content in [b"not json".to_vec(), br#"{"version":99,"hours":[],"sessions":[],"apps":[],"in_flight":null,"next_id":1}"#.to_vec()] {
            let f = BadFile { content: Some(content), ..Default::default() };
            let (deletes, asides) = (f.deletes.clone(), f.asides.clone());
            let t = Tracking::start_with(IgnoredApps::new(Box::new(v.clone()), ignored_target()), Box::new(v.clone()), Box::new(f), 0, 0);
            assert_eq!(*asides.lock().unwrap(), 1);
            t.persist();
            assert_eq!(*deletes.lock().unwrap(), 0, "an empty outbox deleted the copy it couldn't read");
        }
    }

    #[test]
    fn a_lab_build_keeps_its_outbox_apart_from_the_owners() {
        assert_eq!(outbox_file_name("com.onelifestack.desktop/"), "screen-time.bin");
        assert_eq!(outbox_file_name("com.onelifestack.desktop.lab/"), "screen-time-com-onelifestack-desktop-lab.bin");
        // and it is kept next to the WebView data, not in the scratch folder emptied at every start
        let lib = include_str!("lib.rs");
        assert!(lib.contains("local.join(tracking::outbox_file_name(tokens::prefix()))"));
        assert_ne!(outbox_file_name(crate::tokens::prefix()), crate::files::FOLDER);
        // the open-file copies too (cleared at start and by the erase): a lab build never clears the real app's
        assert!(lib.contains(r#"if tokens::prefix() == tokens::TARGET_PREFIX { local.clone() } else { local.join("lab") }"#));
        assert!(lib.contains("files::OpenFiles::start(&files_base)"));
    }

    #[cfg(windows)]
    #[test]
    fn the_kept_outbox_is_encrypted_for_this_windows_user() {
        let dir = std::env::temp_dir().join(format!("ols-outbox-test-{}", std::process::id()));
        let f = ProtectedFile { path: dir.join("screen-time.bin") };
        assert_eq!(f.read().unwrap(), None);
        let plain = br#"{"hours":[["planted-app.exe",0,1000]]}"#;
        f.write(plain).unwrap();
        let on_disk = std::fs::read(&f.path).unwrap();
        assert!(!String::from_utf8_lossy(&on_disk).contains("planted-app"), "a plain file");
        assert_eq!(f.read().unwrap().as_deref(), Some(plain.as_slice()));
        f.write(b"second").unwrap();
        assert_eq!(f.read().unwrap().as_deref(), Some(b"second".as_slice()));
        f.delete().unwrap();
        f.delete().unwrap();
        assert!(!f.path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_erase_deletes_the_copy_set_aside_too() {
        // review of #32: an unreadable copy set aside (`screen-time.bin.unreadable`) is screen time too; the erase's reset
        // deletes it with the kept outbox
        let dir = std::env::temp_dir().join(format!("ols-aside-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("screen-time.bin");
        std::fs::write(&path, b"not DPAPI").unwrap();
        let file = ProtectedFile { path: path.clone() };
        file.set_aside();
        let aside = dir.join("screen-time.bin.unreadable");
        assert!(aside.exists() && !path.exists());
        let t = Tracking::start_with(IgnoredApps::new(Box::new(FakeVault::default()), ignored_target()), Box::new(FakeVault::default()), Box::new(ProtectedFile { path }), 0, 0);
        t.reset(60_000, false);
        assert!(!aside.exists(), "the copy set aside outlived the erase");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_ignore_list_is_kept_in_the_vault_and_applied_at_start() {
        let v = FakeVault::default();
        let list = IgnoredApps::new(Box::new(v.clone()), ignored_target());
        assert_eq!(list.save(&[" Steam.exe ".into(), "steam.exe".into(), "".into(), "zoom.exe".into()]).unwrap(), vec!["steam.exe", "zoom.exe"]);
        assert_eq!(v.0.lock().unwrap().get("com.onelifestack.desktop/settings/ignored-apps").map(String::as_str), Some(r#"["steam.exe","zoom.exe"]"#));
        // a restart: the tracker starts with it
        let t = Tracking::start(IgnoredApps::new(Box::new(v.clone()), ignored_target()), Box::new(FakeVault::default()), 0, 0);
        assert_eq!(t.lock().ignored(), vec!["steam.exe", "zoom.exe"]);
        assert_eq!(t.view(0).notice, NOTICE);
        // emptied: the credential goes
        list.save(&[]).unwrap();
        assert!(v.0.lock().unwrap().is_empty());
    }

    #[test]
    fn a_pause_survives_a_restart_and_a_resume_clears_it() {
        // PR #8 follow-up 12: the pause's end is kept with the settings (Credential Manager)
        let v = FakeVault::default();
        let start = |now| Tracking::start(IgnoredApps::new(Box::new(v.clone()), ignored_target()), Box::new(v.clone()), now, 0);
        let t = start(1_000);
        t.pause_until(1_000, 3_601_000, 0);
        assert!(t.lock().is_paused(2_000));
        assert_eq!(v.0.lock().unwrap().get("com.onelifestack.desktop/settings/paused-until").map(String::as_str), Some("3601000"));
        drop(t);
        // a restart within the hour: still paused, until the same time
        let t = start(5_000);
        assert!(t.lock().is_paused(5_000));
        assert_eq!(t.lock().paused_until(), Some(3_601_000));
        // resumed: nothing kept; a restart isn't paused
        t.resume();
        assert!(v.0.lock().unwrap().is_empty());
        assert!(!start(6_000).lock().is_paused(6_000));
        // a pause that ended while the app was closed is dropped at start
        start(7_000).pause_until(7_000, 8_000, 0);
        assert!(!start(9_000).lock().is_paused(9_000));
    }

    #[test]
    fn nothing_is_recorded_until_the_person_allows_it() {
        // PR #8 follow-up 2: no stored opt-in, no samples; an opt-in is kept (Credential Manager) and holds after a
        // restart; "Not now" is kept too, so the confirm doesn't come back at every start
        use crate::tracker::{App, Sample};
        let v = FakeVault::default();
        let start = || Tracking::start(IgnoredApps::new(Box::new(v.clone()), ignored_target()), Box::new(v.clone()), 0, 0);
        let busy = |t: &Tracking, from: i64| {
            for i in 0..12 {
                t.record(&Sample { at: from + i * 5_000, app: Some(App::new("a.exe", "A")), idle_ms: 0 }, 0);
            }
            t.record(&Sample { at: from + 60_000, app: None, idle_ms: 0 }, 0);
        };
        let t = start();
        assert_eq!(t.consent(), Consent::NotAsked);
        busy(&t, 1_000_000);
        assert!(!t.lock().outbox.waiting(), "recorded with no opt-in");
        assert!(t.lock().seen().is_empty(), "not even the app names");
        t.set_consent(true);
        assert_eq!(v.0.lock().unwrap().get("com.onelifestack.desktop/settings/tracking").map(String::as_str), Some("on"));
        busy(&t, 2_000_000);
        assert!(t.lock().outbox.waiting());
        drop(t);
        let t = start();
        assert_eq!(t.consent(), Consent::Allowed);
        t.set_consent(false);
        assert_eq!(start().consent(), Consent::Declined);
        busy(&start(), 3_000_000);
    }

    #[test]
    fn without_consent_the_app_in_front_is_never_asked_for() {
        // follow-up 2 at the loop's level: the OS side isn't asked which app is in front until tracking is allowed;
        // the idle time (presence) still is
        use crate::tracker::{App, Os};
        #[derive(Default)]
        struct Counting {
            fronts: u32,
            idles: std::cell::Cell<u32>,
        }
        impl Os for Counting {
            fn now_ms(&self) -> i64 {
                1_000
            }
            fn foreground(&mut self) -> Option<App> {
                self.fronts += 1;
                Some(App::new("a.exe", "A"))
            }
            fn idle_ms(&self) -> u64 {
                self.idles.set(self.idles.get() + 1);
                0
            }
            fn local_offset_ms(&self, _: i64) -> i64 {
                0
            }
        }
        let mut os = Counting::default();
        let s = read_os(&mut os, false);
        assert_eq!((os.fronts, s.app.is_none()), (0, true), "asked which app is in front without consent");
        assert_eq!(os.idles.get(), 1);
        let s = read_os(&mut os, true);
        assert_eq!((os.fronts, s.app.map(|a| a.id)), (1, Some("a.exe".to_string())));
        assert!(include_str!("tracking.rs").contains("read_os(os.as_mut(), state.consent() == Consent::Allowed)"), "the loop reads through it");
    }

    #[test]
    fn the_first_run_confirm_says_exactly_the_notice() {
        let src = include_str!("tracking.rs");
        let ask = src.split("pub fn ask_consent").nth(1).expect("ask_consent");
        assert!(ask.contains(".message(NOTICE)"), "the confirm's words are tracker::NOTICE");
        // the autostart launch (hidden in the tray) asks too: setup asks whatever the window's state
        let lib = include_str!("lib.rs");
        let setup = lib.split(".setup(").nth(1).unwrap();
        assert!(setup.contains("tracking::ask_consent_at_start("));
    }

    #[test]
    fn a_reset_whose_deletes_fail_still_asks_again_after_a_restart() {
        // review: the answer must not come back as "on" after a revoke because Credential Manager refused the delete
        #[derive(Clone, Default)]
        struct NoDelete(FakeVault);
        impl Vault for NoDelete {
            fn read(&self, t: &str) -> Result<Option<String>, String> {
                self.0.read(t)
            }
            fn write(&self, t: &str, s: &str) -> Result<(), String> {
                self.0.write(t, s)
            }
            fn delete(&self, _: &str) -> Result<(), String> {
                Err("Windows error 5".into())
            }
        }
        let v = NoDelete::default();
        let start = || Tracking::start(IgnoredApps::new(Box::new(v.clone()), ignored_target()), Box::new(v.clone()), 0, 0);
        let t = start();
        t.set_consent(true);
        t.ignored.save(&["steam.exe".into()]).unwrap();
        t.pause_until(0, 9_000_000, 0);
        t.reset(1_000, false);
        let again = start();
        assert_eq!(again.consent(), Consent::NotAsked);
        assert!(again.lock().ignored().is_empty());
        assert!(!again.lock().is_paused(2_000));
    }

    #[test]
    fn a_list_too_long_for_credential_manager_is_refused() {
        let list = IgnoredApps::new(Box::new(FakeVault::default()), ignored_target());
        let many: Vec<String> = (0..200).map(|i| format!("some-long-program-name-{i}.exe")).collect();
        assert!(list.save(&many).is_err());
    }

    #[test]
    fn the_scripted_source_plays_each_app_for_two_samples_and_only_in_debug_builds() {
        use crate::tracker::Os;
        std::env::set_var("OLS_TRACKER_SCRIPT", "Lab-One.exe, lab-two.exe");
        let s = Scripted::from_env();
        std::env::remove_var("OLS_TRACKER_SCRIPT");
        if !cfg!(debug_assertions) {
            assert!(s.is_none());
            return;
        }
        let mut s = s.unwrap();
        let ids: Vec<String> = (0..6).map(|_| s.foreground().unwrap().id).collect();
        assert_eq!(ids, ["lab-one.exe", "lab-one.exe", "lab-two.exe", "lab-two.exe", "lab-one.exe", "lab-one.exe"]);
        assert_eq!(s.idle_ms(), 0);
        assert!(include_str!("tracking.rs").contains("#[cfg(not(debug_assertions))]"), "release builds never read it");
    }

    #[test]
    fn nudges_stop_after_three_with_no_pull_until_records_wait_afresh() {
        // PR #8 ruling: an old SPA that never pulls isn't poked once a minute for ever
        const M: i64 = 60_000;
        let mut n = Nudger::default();
        let mut takes = 0;
        let sent: Vec<bool> = (0..6).map(|i| n.due(i * M, true, takes, 0)).collect();
        assert_eq!(sent, [true, true, true, false, false, false]);
        // the page pulls (a new SPA): nudges again
        takes += 1;
        assert!(n.due(6 * M, true, takes, 0));
        // under a minute since the last: no
        assert!(!n.due(6 * M + 30_000, true, takes, 0));
        // three more without a pull, then quiet; nothing waits for a while, then records wait again: nudged again
        assert!(n.due(7 * M, true, takes, 0) && n.due(8 * M, true, takes, 0));
        assert!(!n.due(9 * M, true, takes, 0));
        assert!(!n.due(10 * M, false, takes, 0));
        assert!(n.due(11 * M, true, takes, 0));
        // issue #28: quiet after three with no pull (signed out), then a sign-in: nudged at once, even within the minute
        assert!(n.due(12 * M, true, takes, 0) && n.due(13 * M, true, takes, 0));
        assert!(!n.due(14 * M, true, takes, 0) && !n.due(15 * M, true, takes, 0));
        assert!(n.due(15 * M + 1_000, true, takes, 1), "a sign-in starts the nudges again");
        assert!(!n.due(15 * M + 2_000, true, takes, 1));
    }

    #[test]
    fn tracker_status_says_the_answer_and_the_pause_in_the_pages_words() {
        // issue #19: the page shows "Tracking is off on this computer" from this
        let v = FakeVault::default();
        let start = || Tracking::start(IgnoredApps::new(Box::new(v.clone()), ignored_target()), Box::new(v.clone()), 1_000, 0);
        let t = start();
        assert_eq!(serde_json::to_value(t.status(1_000)).unwrap(), serde_json::json!({ "consent": "not_asked", "pausedUntil": null }));
        t.set_consent(false);
        assert_eq!(serde_json::to_value(t.status(1_000)).unwrap(), serde_json::json!({ "consent": "declined", "pausedUntil": null }));
        t.set_consent(true);
        t.pause_until(1_000, 3_601_000, 0);
        assert_eq!(serde_json::to_value(t.status(2_000)).unwrap(), serde_json::json!({ "consent": "allowed", "pausedUntil": 3_601_000 }));
        // the hour is over: no pause
        assert_eq!(t.status(3_601_000).paused_until, None);
        // after a restart, the same
        assert_eq!(start().status(2_000), TrackerStatus { consent: Consent::Allowed, paused_until: Some(3_601_000) });
    }

    #[test]
    fn the_page_can_only_ask_and_hears_of_every_change() {
        let src = include_str!("tracking.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap();
        // the page's command shows the confirm; it never sets the answer itself
        let ask = code.split("pub fn tracker_ask_consent(").nth(1).unwrap().split("pub struct PauseWatch").next().unwrap();
        assert!(ask.contains("ask_consent(&app)"));
        assert!(!ask.contains("set_consent"), "the page set the answer");
        let status = code.split("pub fn tracker_status(").nth(1).unwrap().split("#[tauri::command]").next().unwrap();
        assert!(!status.contains("set_consent") && !status.contains("ask_consent"));
        // only the confirm's press sets it, then the page is told
        let shown = code.split("pub fn ask_consent(").nth(1).unwrap().split("pub const STATUS_JS").next().unwrap();
        assert!(shown.contains(".message(NOTICE)") && shown.contains("set_consent(allow)") && shown.contains("tell_page(&answer)"));
        assert_eq!(STATUS_JS, "window.dispatchEvent(new Event('olstracking'))");
        // a pause from the tray, a pause's end in the loop
        let tray = include_str!("tray.rs");
        let pr = tray.split("fn pause_or_resume(").nth(1).unwrap().split("pub fn quit(").next().unwrap();
        assert!(pr.contains("ask_consent(app)") && pr.contains("crate::tracking::tell_page(app)"));
        let lp = code.split("pub fn run_loop(").nth(1).unwrap();
        assert!(lp.contains("if pause.changed(paused) {\n                    tell_page(&app);"));
        // both commands are registered for the window
        let lib = include_str!("lib.rs");
        assert!(lib.contains("tracking::tracker_status,") && lib.contains("tracking::tracker_ask_consent,"));
    }

    #[test]
    fn the_page_cant_put_the_confirm_back_up_at_once() {
        use std::time::Duration;
        // review: after "Not now", a page asking again straight away gets no confirm for PAGE_ASK_PAUSE
        assert!(page_may_ask(Consent::NotAsked, None));
        assert!(page_may_ask(Consent::Declined, None));
        assert!(!page_may_ask(Consent::Declined, Some(Duration::from_secs(1))));
        assert!(!page_may_ask(Consent::Declined, Some(PAGE_ASK_PAUSE - Duration::from_millis(1))));
        assert!(page_may_ask(Consent::Declined, Some(PAGE_ASK_PAUSE)));
        assert!(!page_may_ask(Consent::Allowed, None), "already allowed: no confirm");
        assert!(!page_may_ask(Consent::Allowed, Some(Duration::from_secs(3600))));
    }

    #[test]
    fn a_pause_starting_or_ending_is_told_once() {
        let mut w = PauseWatch::default();
        assert!(!w.changed(false), "the first reading is no change");
        assert!(!w.changed(false));
        assert!(w.changed(true), "a pause started");
        assert!(!w.changed(true));
        assert!(w.changed(false), "it ended");
        assert!(!w.changed(false));
    }

    #[test]
    fn the_notice_says_what_is_recorded_and_what_never_is() {
        assert!(NOTICE.contains("file name") && NOTICE.contains("product name"));
        assert!(NOTICE.contains("never records window titles, what is on your screen or what you type"));
    }
}
