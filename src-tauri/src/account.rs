//! The account's sign-in on this computer (plan p1c, Task 2). The refresh token (365 days, rotated on every use) is kept
//! in Windows Credential Manager under `<prefix>refresh/<accounts origin>` (`tokens::refresh_target`), so the app stays
//! signed in across Quit, restarts and updates; the access token (15 minutes) lives in memory only. The bridge asks
//! [`Account::bearer`] for it on every account call.
//!
//! Server rules this follows (p1a final review, M-1 / R21):
//! - **One refresh at a time.** A rotated-out refresh token coming back ends the whole sign-in, so at most one
//!   `refresh_token` request is in flight; every other caller waits for its result. The refresh runs as a task of its
//!   own holding the gate, so a caller that gives up can't lose the rotated token or let a second refresh start.
//! - **Only `invalid_grant` (or 401 `device_unlinked`: [`Bearer::Unlinked`], issue #29) signs out.** No network, a timeout or a 5xx keeps the refresh token (it may be fine once the
//!   computer is back online, Review Focus 3).
//! - **Sign out on the server first** (`DELETE /api/auth/session` with the access token, the bridge's part), then the
//!   tokens go here ([`Account::forget`]); offline, they go all the same.
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use url::Url;

use crate::signin::{token_request, TokenError, Tokens, CLIENT_ID};
use crate::tokens::TokenStore;

/// An access token with less than this left is refreshed before it is used.
pub const REFRESH_BEFORE: i64 = 60;
/// After the API refused an access token and a refresh was made for it, no other refresh for a refusal for this long
/// (review M-5): an API that keeps refusing good tokens can't run the app into `/oauth2/token`'s 60 per 10 minutes.
pub const REFUSAL_COOL_DOWN: i64 = 30;
/// How many tokens of this run are kept for redaction (review M-6), besides the ones held now: an access token lives
/// 900 s and a refusal may refresh every 30 s, so 30 refreshes (access and refresh token each) fit in one's life.
pub const SEEN_MAX: usize = 64;
/// A refresh with no answer is sent again after this, once: well inside the 30 s in which accounts answers the token
/// rotated out last with the same successor (a lost reply, AppRefreshTokens.ReuseDetector).
pub const LOST_REPLY_RETRY: std::time::Duration = std::time::Duration::from_millis(500);

/// What an account call may carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bearer {
    /// an access token
    Token(String),
    /// not signed in, or accounts ended the sign-in now: the page is signed out
    Ended,
    /// signed in, but no token now (accounts unreachable, a 5xx or 429, a cool-down): the call must not go out bare,
    /// or its 401 would read as signed out to the page (review I-1)
    Unavailable,
    /// accounts answered the refresh 401 `device_unlinked` (issue #29): this computer's device was unlinked from another
    /// device. The tokens are still held: the caller (the bridge) judges the erase, keeps it as pending, and only then
    /// calls [`Account::forget`] (issue #36 ruling 1)
    Unlinked,
}

impl Bearer {
    pub fn token(self) -> Option<String> {
        match self {
            Self::Token(t) => Some(t),
            _ => None,
        }
    }
}

/// What a refresh came to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Refreshed {
    /// a fresh access token
    Access(String),
    /// accounts ended the sign-in (`invalid_grant`): signed out here too
    SignedOut,
    /// accounts said this computer's device was unlinked elsewhere (`device_unlinked`); nothing forgotten yet
    Unlinked,
    /// nothing now (no network, no refresh token): try again later, keep everything
    Nothing,
}

/// Told `true` when a sign-in starts here, `false` when it ends.
type OnChange = Box<dyn Fn(bool) + Send + Sync>;
/// Given the access token of a session nobody here can hold any more, to end it on the server.
type OnOrphan = Box<dyn Fn(String) + Send + Sync>;

pub struct Account {
    accounts: Url,
    client: reqwest::Client,
    /// the refresh token: Credential Manager in the app
    refresh: Arc<dyn TokenStore>,
    /// the access token and when it ends (Unix seconds): memory only
    access: Arc<Mutex<Option<(String, i64)>>>,
    /// held by the one refresh in flight
    gate: Arc<tokio::sync::Mutex<()>>,
    /// bumped by every sign-in and sign-out: a refresh that started before one stores nothing
    generation: Arc<AtomicU64>,
    /// no refresh for a refusal before this (Unix seconds; review M-5)
    cooled_until: Arc<AtomicI64>,
    /// held around a generation check or bump and the writes that follow it (review nit 5): a sign-out or new sign-in
    /// never lands between a refresh's check and its store
    writing: Arc<Mutex<()>>,
    /// every token held this run, so no answer to the page can carry one (bridge.rs `redact_values`)
    seen: Arc<Mutex<Vec<String>>>,
    /// told whenever the sign-in starts or ends here (the `olsaccount` event to the page)
    changed: Arc<OnceLock<OnChange>>,
    /// told the access token of a session refreshed here that can't be kept (the bridge ends it on the server)
    orphaned: Arc<OnceLock<OnOrphan>>,
    now: fn() -> i64,
}

impl Account {
    pub fn new(accounts: Url, refresh: Box<dyn TokenStore>) -> Self {
        Self::with_clock(accounts, refresh, crate::signin::now_secs)
    }

    pub fn with_clock(accounts: Url, refresh: Box<dyn TokenStore>, now: fn() -> i64) -> Self {
        let refresh: Arc<dyn TokenStore> = Arc::from(refresh);
        let seen = refresh.get().into_iter().collect();
        Self {
            accounts,
            client: crate::signin::refresh_client(),
            refresh,
            access: Arc::new(Mutex::new(None)),
            gate: Arc::new(tokio::sync::Mutex::new(())),
            generation: Arc::new(AtomicU64::new(0)),
            cooled_until: Arc::new(AtomicI64::new(0)),
            writing: Arc::new(Mutex::new(())),
            seen: Arc::new(Mutex::new(seen)),
            changed: Arc::new(OnceLock::new()),
            orphaned: Arc::new(OnceLock::new()),
            now,
        }
    }

    pub fn accounts(&self) -> &Url {
        &self.accounts
    }

    /// What to do when the sign-in starts or ends (set once, at start): tell the page.
    pub fn on_change(&self, f: OnChange) {
        let _ = self.changed.set(f);
    }

    /// How to end a session nobody here can hold (set once, at start: the bridge's `DELETE /api/auth/session`).
    pub fn on_orphan(&self, f: OnOrphan) {
        let _ = self.orphaned.set(f);
    }

    /// Signed in on this computer: a refresh token is held.
    pub fn signed_in(&self) -> bool {
        self.refresh.get().is_some()
    }

    /// The last [`SEEN_MAX`] tokens of this run, newest last (one seen again moves to the end).
    fn remember(seen: &Mutex<Vec<String>>, t: &str) {
        if t.is_empty() {
            return;
        }
        let mut s = seen.lock().unwrap_or_else(|p| p.into_inner());
        s.retain(|x| x != t);
        s.push(t.to_string());
        let over = s.len().saturating_sub(SEEN_MAX);
        s.drain(..over);
    }

    /// The tokens held now and the last ones of this run (access and refresh), for the bridge's redaction.
    pub fn secrets(&self) -> Vec<String> {
        let mut all = self.seen.lock().unwrap_or_else(|p| p.into_inner()).clone();
        for t in [self.refresh.get(), self.held_access()].into_iter().flatten() {
            if !all.contains(&t) {
                all.push(t);
            }
        }
        all
    }

    /// A sign-in finished: the refresh token goes to Credential Manager first, then the access token is used. False when
    /// Credential Manager didn't take it (then nothing is kept: a sign-in that wouldn't survive a restart isn't one).
    pub fn signed_in_with(&self, t: Tokens) -> bool {
        Self::remember(&self.seen, &t.access);
        Self::remember(&self.seen, &t.refresh);
        {
            let _w = self.writing.lock().unwrap_or_else(|p| p.into_inner());
            self.generation.fetch_add(1, Ordering::SeqCst);
            self.cooled_until.store(0, Ordering::SeqCst);
            self.refresh.set(Some(t.refresh.clone()));
            if self.refresh.get().as_deref() != Some(t.refresh.as_str()) {
                *self.access.lock().unwrap_or_else(|p| p.into_inner()) = None;
                return false;
            }
            *self.access.lock().unwrap_or_else(|p| p.into_inner()) = Some((t.access, t.expires_at));
        }
        if let Some(f) = self.changed.get() {
            f(true);
        }
        true
    }

    /// Signed out (the bridge ended the server's session first, or accounts said `invalid_grant`): both tokens go, and a
    /// refresh on its way stores nothing.
    pub fn forget(&self) {
        let was = {
            let _w = self.writing.lock().unwrap_or_else(|p| p.into_inner());
            let was = self.signed_in() || self.access.lock().unwrap_or_else(|p| p.into_inner()).is_some();
            self.generation.fetch_add(1, Ordering::SeqCst);
            *self.access.lock().unwrap_or_else(|p| p.into_inner()) = None;
            self.refresh.set(None);
            was
        };
        if was {
            if let Some(f) = self.changed.get() {
                f(false);
            }
        }
    }

    /// The access token held now, if it has more than [`REFRESH_BEFORE`] seconds left.
    fn fresh(&self) -> Option<String> {
        let a = self.access.lock().unwrap_or_else(|p| p.into_inner());
        a.as_ref().filter(|(_, until)| *until - (self.now)() > REFRESH_BEFORE).map(|(t, _)| t.clone())
    }

    /// The access token held now, however old (the one an answer may be about).
    pub fn held_access(&self) -> Option<String> {
        self.access.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|(t, _)| t.clone())
    }

    /// What a refresh came to, for a caller: ended only when the sign-in is over now.
    fn as_bearer(&self, r: Refreshed) -> Bearer {
        match r {
            Refreshed::Access(t) => Bearer::Token(t),
            Refreshed::SignedOut => Bearer::Ended,
            Refreshed::Unlinked => Bearer::Unlinked,
            Refreshed::Nothing if self.signed_in() => Bearer::Unavailable,
            Refreshed::Nothing => Bearer::Ended,
        }
    }

    /// An access token for an API call: the one held when it has more than a minute left, else a refreshed one.
    /// [`Bearer::Ended`] when not signed in or accounts ended the sign-in; [`Bearer::Unavailable`] when no refresh is
    /// possible now (no network, a 5xx, a 429).
    pub async fn bearer(&self) -> Bearer {
        if !self.signed_in() {
            return Bearer::Ended;
        }
        if let Some(t) = self.fresh() {
            return Bearer::Token(t);
        }
        let r = self.refresh_now(None).await;
        self.as_bearer(r)
    }

    /// The API refused `stale` (401): a new access token, unless the sign-in is over. When another caller already
    /// replaced `stale` meanwhile, that one is used without a second refresh. At most one refresh for a refusal per
    /// [`REFUSAL_COOL_DOWN`]; within it, [`Bearer::Unavailable`].
    pub async fn after_refusal(&self, stale: &str) -> Bearer {
        if !self.signed_in() {
            return Bearer::Ended;
        }
        let r = self.refresh_now(Some(stale.to_string())).await;
        self.as_bearer(r)
    }

    /// One refresh at a time. Waits for the gate; then, if a refresh that finished meanwhile already gave a usable token
    /// (fresh, and not the refused `stale`), that is the answer; else this one refreshes, as a task of its own that keeps
    /// the gate until its result is stored, so a caller that gives up loses nothing.
    async fn refresh_now(&self, stale: Option<String>) -> Refreshed {
        let guard = self.gate.clone().lock_owned().await;
        if let Some(t) = self.fresh().filter(|t| stale.as_deref() != Some(t.as_str())) {
            return Refreshed::Access(t);
        }
        let Some(sent) = self.refresh.get() else { return Refreshed::Nothing };
        // the cool-down before this refresh armed it, put back if the refresh brings no token (a lost reply must be
        // retried within accounts' 30 s, not after a cool-down of the same length: issue #28)
        let mut cooled_before = None;
        if stale.is_some() {
            // an API that refuses even a fresh token: one refresh per cool-down, so the token endpoint's limit holds
            let now = (self.now)();
            let before = self.cooled_until.load(Ordering::SeqCst);
            if now < before {
                eprintln!("account: the API refused a fresh token again; no refresh for {REFUSAL_COOL_DOWN} s");
                return Refreshed::Nothing;
            }
            self.cooled_until.store(now + REFUSAL_COOL_DOWN, Ordering::SeqCst);
            cooled_before = Some(before);
        }
        let cooled_until = self.cooled_until.clone();
        let orphaned = self.orphaned.clone();
        let (client, accounts, refresh, access, generation, writing, seen, changed, now) = (
            self.client.clone(),
            self.accounts.clone(),
            self.refresh.clone(),
            self.access.clone(),
            self.generation.clone(),
            self.writing.clone(),
            self.seen.clone(),
            self.changed.clone(),
            self.now,
        );
        let task = tauri::async_runtime::spawn(async move {
            let _gate = guard;
            let started = generation.load(Ordering::SeqCst);
            let form = [("grant_type", "refresh_token"), ("refresh_token", sent.as_str()), ("client_id", CLIENT_ID)];
            let mut answer = token_request(&client, &accounts, &form, Some(&sent), now()).await;
            if matches!(answer, Err(TokenError::NoAnswer | TokenError::Network)) {
                // no answer, or a 5xx with no code (a proxy's 502/504): accounts may have rotated the token and the
                // reply was lost. The same token again within 30 s gets the same successor
                // (AppRefreshTokens.ReuseDetector), so it is sent again now, once, rather than later, when it would end
                // the sign-in
                tokio::time::sleep(LOST_REPLY_RETRY).await;
                answer = token_request(&client, &accounts, &form, Some(&sent), now()).await;
            }
            // still no answer at all: this refresh reached nobody, so it doesn't count against the cool-down (a 5xx,
            // a 429 or another refusal does: accounts answered)
            if matches!(answer, Err(TokenError::NoAnswer)) {
                if let Some(before) = cooled_before {
                    cooled_until.store(before, Ordering::SeqCst);
                }
            }
            match answer {
                Ok(t) => {
                    Self::remember(&seen, &t.access);
                    Self::remember(&seen, &t.refresh);
                    {
                        let _w = writing.lock().unwrap_or_else(|p| p.into_inner());
                        // a sign-out (or a new sign-in) since this started wins: what came back is not kept
                        if generation.load(Ordering::SeqCst) != started || refresh.get().as_deref() != Some(sent.as_str()) {
                            return Refreshed::Nothing;
                        }
                        // the rotated refresh token is stored before the access token is handed out
                        refresh.set(Some(t.refresh.clone()));
                        if refresh.get().as_deref() == Some(t.refresh.as_str()) {
                            *access.lock().unwrap_or_else(|p| p.into_inner()) = Some((t.access.clone(), t.expires_at));
                            return Refreshed::Access(t.access);
                        }
                        // Credential Manager refused it (review M-1): the old refresh token is rotated out, so this
                        // sign-in can't survive a restart; it ends here now, as a refused first sign-in does
                        generation.fetch_add(1, Ordering::SeqCst);
                        *access.lock().unwrap_or_else(|p| p.into_inner()) = None;
                        refresh.set(None);
                    }
                    eprintln!("account: Credential Manager didn't take the new refresh token; signed out here");
                    // the new session is live on the server and nobody holds it: it ends there too
                    if let Some(f) = orphaned.get() {
                        f(t.access.clone());
                    }
                    if let Some(f) = changed.get() {
                        f(false);
                    }
                    Refreshed::SignedOut
                }
                // issue #36 ruling 1: device_unlinked deletes nothing here. The refresh token stays until the bridge has
                // judged the answer and kept the erase as pending (revoke.rs); then it forgets the sign-in
                // ([`Account::forget`]). A crash in between finds the token or the pending mark, never neither
                Err(TokenError::DeviceUnlinked) => {
                    let _w = writing.lock().unwrap_or_else(|p| p.into_inner());
                    if generation.load(Ordering::SeqCst) == started && refresh.get().as_deref() == Some(sent.as_str()) {
                        eprintln!("account: accounts answered device_unlinked; the bridge ends this sign-in");
                        Refreshed::Unlinked
                    } else {
                        Refreshed::Nothing
                    }
                }
                Err(e @ TokenError::InvalidGrant) => {
                    let ended = {
                        let _w = writing.lock().unwrap_or_else(|p| p.into_inner());
                        let ours = generation.load(Ordering::SeqCst) == started && refresh.get().as_deref() == Some(sent.as_str());
                        if ours {
                            generation.fetch_add(1, Ordering::SeqCst);
                            *access.lock().unwrap_or_else(|p| p.into_inner()) = None;
                            refresh.set(None);
                        }
                        ours
                    };
                    if ended {
                        eprintln!("account: accounts ended this sign-in ({e:?}); signed out here");
                        if let Some(f) = changed.get() {
                            f(false);
                        }
                        Refreshed::SignedOut
                    } else {
                        Refreshed::Nothing
                    }
                }
                Err(e) => {
                    eprintln!("account: refresh failed ({e:?}); the sign-in is kept");
                    Refreshed::Nothing
                }
            }
        });
        task.await.unwrap_or(Refreshed::Nothing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signin::tests::{fake_accounts, token_json};
    use crate::tokens::{refresh_target, PersistentTokenStore, Vault};
    use std::collections::HashMap;
    use std::time::Duration;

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

    fn run<T>(f: impl std::future::Future<Output = T>) -> T {
        tauri::async_runtime::block_on(f)
    }

    fn signed_in(accounts: &Url, v: &FakeVault, access_until: i64) -> Account {
        let a = Account::new(accounts.clone(), Box::new(PersistentTokenStore::load(v.clone(), refresh_target(accounts))));
        assert!(a.signed_in_with(Tokens { access: "access-old".into(), refresh: "refresh-old".into(), expires_at: access_until }));
        a
    }

    #[test]
    fn refresh_stored_under_prefix() {
        let accounts = Url::parse("https://homelab.tail38d2ad.ts.net:8447").unwrap();
        assert_eq!(refresh_target(&accounts), "com.onelifestack.desktop/refresh/https://homelab.tail38d2ad.ts.net:8447");
        let v = FakeVault::default();
        let a = signed_in(&accounts, &v, crate::signin::now_secs() + 900);
        assert_eq!(v.read(&refresh_target(&accounts)).unwrap().as_deref(), Some("refresh-old"));
        assert_eq!(v.0.lock().unwrap().len(), 1, "the access token is never written down");
        // Quit and start again: still signed in
        drop(a);
        let again = Account::new(accounts.clone(), Box::new(PersistentTokenStore::load(v.clone(), refresh_target(&accounts))));
        assert!(again.signed_in());
        assert!(again.secrets().contains(&"refresh-old".to_string()), "a loaded token is redacted too");
    }

    #[test]
    fn a_fresh_access_token_is_used_without_a_refresh() {
        let acc = fake_accounts(vec![], Duration::ZERO);
        let v = FakeVault::default();
        let a = signed_in(&acc.base, &v, crate::signin::now_secs() + 900);
        assert_eq!(run(a.bearer()), Bearer::Token("access-old".into()));
        assert!(acc.forms.lock().unwrap().is_empty());
    }

    #[test]
    fn an_access_token_near_its_end_is_refreshed_and_the_rotation_stored_first() {
        let acc = fake_accounts(vec![(200, token_json("access-new", "refresh-new"))], Duration::ZERO);
        let v = FakeVault::default();
        let a = signed_in(&acc.base, &v, crate::signin::now_secs() + 30);
        assert_eq!(run(a.bearer()), Bearer::Token("access-new".into()));
        assert_eq!(v.read(&refresh_target(&acc.base)).unwrap().as_deref(), Some("refresh-new"));
        let form = acc.forms.lock().unwrap()[0].clone();
        assert!(form.contains("grant_type=refresh_token") && form.contains("refresh_token=refresh-old") && form.contains("client_id=ols-desktop"), "{form}");
        assert!(a.secrets().contains(&"access-new".to_string()) && a.secrets().contains(&"refresh-new".to_string()));
    }

    #[test]
    fn network_error_keeps_refresh_token() {
        // nobody listens on accounts' port: no answer at all
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = crate::bridge::parse_base(&format!("http://127.0.0.1:{}", l.local_addr().unwrap().port())).unwrap();
        std::thread::spawn(move || {
            for c in l.incoming() {
                drop(c);
            }
        });
        let v = FakeVault::default();
        let a = signed_in(&base, &v, crate::signin::now_secs() - 1);
        assert_eq!(run(a.bearer()), Bearer::Unavailable, "offline is not signed out");
        assert!(a.signed_in(), "offline is not signed out");
        assert_eq!(v.read(&refresh_target(&base)).unwrap().as_deref(), Some("refresh-old"));
        // a 5xx with no error code is the same, and so is a 429 (review I-1)
        for status in [503, 429] {
            let acc = fake_accounts(vec![(status, String::new())], Duration::ZERO);
            let v = FakeVault::default();
            let a = signed_in(&acc.base, &v, 0);
            assert_eq!(run(a.bearer()), Bearer::Unavailable, "{status}");
            assert!(a.signed_in(), "{status}");
        }
    }

    #[test]
    fn a_proxys_504_is_sent_again_at_once_and_keeps_the_sign_in() {
        // review (issue #28): a gateway timeout after accounts rotated the token is a lost reply too
        let acc = fake_accounts(vec![(504, String::new()), (200, token_json("access-new", "refresh-new"))], Duration::ZERO);
        let v = FakeVault::default();
        let a = signed_in(&acc.base, &v, 0);
        assert_eq!(run(a.bearer()), Bearer::Token("access-new".into()));
        assert_eq!(acc.forms.lock().unwrap().len(), 2);
        assert_eq!(v.read(&refresh_target(&acc.base)).unwrap().as_deref(), Some("refresh-new"));
    }

    #[test]
    fn invalid_grant_signs_out_and_deletes() {
        let acc = fake_accounts(vec![(400, r#"{"error":"invalid_grant"}"#.into())], Duration::ZERO);
        let v = FakeVault::default();
        let a = signed_in(&acc.base, &v, crate::signin::now_secs() + 900);
        let told = Arc::new(Mutex::new(Vec::new()));
        let t = told.clone();
        a.on_change(Box::new(move |on| t.lock().unwrap().push(on)));
        // the API said 401 (signed out everywhere): the refresh is refused for good
        assert_eq!(run(a.after_refusal("access-old")), Bearer::Ended);
        assert!(!a.signed_in());
        assert!(v.0.lock().unwrap().is_empty(), "the refresh token stayed in Credential Manager");
        assert_eq!(a.held_access(), None);
        assert_eq!(*told.lock().unwrap(), vec![false], "the page is told");
        // another refused answer (not invalid_grant) keeps it
        let acc = fake_accounts(vec![(400, r#"{"error":"invalid_client"}"#.into())], Duration::ZERO);
        let v = FakeVault::default();
        let a = signed_in(&acc.base, &v, 0);
        assert_eq!(run(a.bearer()), Bearer::Unavailable);
        assert!(a.signed_in());
    }

    /// The server's answer to a refresh of a sign-in whose device was unlinked from another device (#791).
    const UNLINKED: &str = r#"{"status":401,"title":"Unauthorized","code":"device_unlinked","detail":"This device was unlinked from your account"}"#;

    #[test]
    fn device_unlinked_on_a_refresh_says_so_and_leaves_the_forget_to_the_caller() {
        // issue #29: accounts answers the refresh 401 device_unlinked: the caller learns why. Issue #36 ruling 1 (this
        // replaces "signed out here at once"): the refresh token stays in Credential Manager until the caller (the
        // bridge) has kept the erase as pending; its forget ends the sign-in
        let acc = fake_accounts(vec![(401, UNLINKED.into())], Duration::ZERO);
        let v = FakeVault::default();
        let a = signed_in(&acc.base, &v, 0);
        let told = Arc::new(Mutex::new(Vec::new()));
        let t = told.clone();
        a.on_change(Box::new(move |on| t.lock().unwrap().push(on)));
        assert_eq!(run(a.bearer()), Bearer::Unlinked);
        assert!(a.signed_in(), "the refresh token went before the caller could keep the erase as pending");
        assert_eq!(v.read(&refresh_target(&acc.base)).unwrap().as_deref(), Some("refresh-old"));
        assert!(told.lock().unwrap().is_empty());
        a.forget();
        assert!(!a.signed_in());
        assert!(v.0.lock().unwrap().is_empty(), "the refresh token stayed in Credential Manager");
        assert_eq!(*told.lock().unwrap(), vec![false]);
        // a later caller finds nobody signed in (the erase is the first caller's to start, once)
        assert_eq!(run(a.bearer()), Bearer::Ended);
        // after an API refusal too
        let acc = fake_accounts(vec![(401, UNLINKED.into())], Duration::ZERO);
        let v = FakeVault::default();
        let a = signed_in(&acc.base, &v, crate::signin::now_secs() + 900);
        assert_eq!(run(a.after_refusal("access-old")), Bearer::Unlinked);
        // a bare 401 from accounts is no unlink: kept, tried later
        let acc = fake_accounts(vec![(401, String::new())], Duration::ZERO);
        let v = FakeVault::default();
        let a = signed_in(&acc.base, &v, 0);
        assert_eq!(run(a.bearer()), Bearer::Unavailable);
        assert!(a.signed_in());
    }

    #[test]
    fn concurrent_bearers_share_one_refresh() {
        let acc = fake_accounts(vec![(200, token_json("access-new", "refresh-new")), (200, token_json("access-2nd", "refresh-2nd"))], Duration::from_millis(300));
        let v = FakeVault::default();
        let a = Arc::new(signed_in(&acc.base, &v, crate::signin::now_secs() + 10));
        let mut handles = Vec::new();
        for _ in 0..6 {
            let a = a.clone();
            handles.push(std::thread::spawn(move || run(a.bearer()).token()));
        }
        for h in handles {
            assert_eq!(h.join().unwrap().as_deref(), Some("access-new"));
        }
        assert_eq!(acc.forms.lock().unwrap().len(), 1, "more than one refresh went out");
        // two 401s for the same stale token: one refresh, both get its answer
        let acc = fake_accounts(vec![(200, token_json("access-b", "refresh-b")), (200, token_json("access-c", "refresh-c"))], Duration::from_millis(200));
        let v = FakeVault::default();
        let a = Arc::new(signed_in(&acc.base, &v, crate::signin::now_secs() + 900));
        let (a1, a2) = (a.clone(), a.clone());
        let h1 = std::thread::spawn(move || run(a1.after_refusal("access-old")).token());
        let h2 = std::thread::spawn(move || run(a2.after_refusal("access-old")).token());
        assert_eq!(h1.join().unwrap().as_deref(), Some("access-b"));
        assert_eq!(h2.join().unwrap().as_deref(), Some("access-b"));
        assert_eq!(acc.forms.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_caller_that_gives_up_loses_no_rotated_token() {
        let acc = fake_accounts(vec![(200, token_json("access-new", "refresh-new"))], Duration::from_millis(400));
        let v = FakeVault::default();
        let a = Arc::new(signed_in(&acc.base, &v, 0));
        // the caller is dropped while the refresh is in flight
        let a1 = a.clone();
        run(async move {
            let _ = tokio_timeout(Duration::from_millis(50), a1.bearer()).await;
        });
        // the next caller waits for that refresh instead of sending the old (rotated-out) token again
        assert_eq!(run(a.bearer()), Bearer::Token("access-new".into()));
        assert_eq!(acc.forms.lock().unwrap().len(), 1, "the old refresh token was sent twice");
        assert_eq!(v.read(&refresh_target(&acc.base)).unwrap().as_deref(), Some("refresh-new"));
    }

    /// Races `f` against a sleep on another thread: dropped (not finished) when the time runs out.
    async fn tokio_timeout<T>(d: Duration, f: impl std::future::Future<Output = T>) -> Option<T> {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        std::thread::spawn(move || {
            std::thread::sleep(d);
            let _ = tx.send(());
        });
        tokio::select! {
            v = f => Some(v),
            _ = rx => None,
        }
    }

    #[test]
    fn a_sign_out_during_a_refresh_keeps_nothing_it_brings() {
        let acc = fake_accounts(vec![(200, token_json("access-late", "refresh-late"))], Duration::from_millis(300));
        let v = FakeVault::default();
        let a = Arc::new(signed_in(&acc.base, &v, 0));
        let a1 = a.clone();
        let h = std::thread::spawn(move || run(a1.bearer()));
        // the sign-out lands while the refresh is out (a fixed sleep lost that race under a loaded full run)
        let by = std::time::Instant::now() + Duration::from_secs(10);
        while acc.forms.lock().unwrap().is_empty() && std::time::Instant::now() < by {
            std::thread::sleep(Duration::from_millis(5));
        }
        a.forget();
        assert_eq!(h.join().unwrap(), Bearer::Ended);
        assert!(!a.signed_in());
        assert!(v.0.lock().unwrap().is_empty(), "a late refresh brought the sign-in back");
        assert!(a.secrets().contains(&"access-late".to_string()), "still redacted");
    }

    #[test]
    fn credential_manager_refusing_the_sign_in_keeps_none() {
        struct Refuses;
        impl Vault for Refuses {
            fn read(&self, _: &str) -> Result<Option<String>, String> {
                Ok(None)
            }
            fn write(&self, _: &str, _: &str) -> Result<(), String> {
                Err("1312".into())
            }
            fn delete(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
        }
        let accounts = Url::parse("https://a.test").unwrap();
        let a = Account::new(accounts.clone(), Box::new(PersistentTokenStore::load(Refuses, refresh_target(&accounts))));
        assert!(!a.signed_in_with(Tokens { access: "x".into(), refresh: "y".into(), expires_at: i64::MAX }));
        assert!(!a.signed_in());
        assert_eq!(a.held_access(), None);
    }

    #[test]
    fn credential_manager_refusing_the_rotated_token_signs_out_and_tells_the_page() {
        // review M-1: the first write (the sign-in) is taken, the rotation's is refused
        #[derive(Clone, Default)]
        struct RefusesSecond(FakeVault, Arc<Mutex<u32>>);
        impl Vault for RefusesSecond {
            fn read(&self, t: &str) -> Result<Option<String>, String> {
                self.0.read(t)
            }
            fn write(&self, t: &str, s: &str) -> Result<(), String> {
                let mut n = self.1.lock().unwrap();
                *n += 1;
                if *n > 1 {
                    return Err("1312".into());
                }
                self.0.write(t, s)
            }
            fn delete(&self, t: &str) -> Result<(), String> {
                self.0.delete(t)
            }
        }
        let acc = fake_accounts(vec![(200, token_json("access-new", "refresh-new"))], Duration::ZERO);
        let v = RefusesSecond::default();
        let a = Account::new(acc.base.clone(), Box::new(PersistentTokenStore::load(v.clone(), refresh_target(&acc.base))));
        assert!(a.signed_in_with(Tokens { access: "access-old".into(), refresh: "refresh-old".into(), expires_at: 0 }));
        let told = Arc::new(Mutex::new(Vec::new()));
        let t = told.clone();
        a.on_change(Box::new(move |on| t.lock().unwrap().push(on)));
        let ended = Arc::new(Mutex::new(Vec::new()));
        let e = ended.clone();
        a.on_orphan(Box::new(move |access| e.lock().unwrap().push(access)));
        assert_eq!(run(a.bearer()), Bearer::Ended);
        assert!(!a.signed_in());
        assert_eq!(a.held_access(), None, "an access token handed out for a sign-in that can't last");
        assert_eq!(*ended.lock().unwrap(), vec!["access-new".to_string()], "the new session was left live on the server");
        assert_eq!(*told.lock().unwrap(), vec![false], "the page is told signed-in = false");
        assert!(v.0 .0.lock().unwrap().is_empty(), "the rotated-out refresh token stayed");
        assert!(a.secrets().contains(&"refresh-new".to_string()), "still redacted");
    }

    /// Accounts' refresh rule (onelifestack-app AppRefreshTokens.ReuseDetector): the current token rotates; the token
    /// rotated out last, repeated within `leeway` while its successor is unused, gets the same successor (a new access
    /// token); any other token ends the sign-in (`invalid_grant`, and nothing works after). `lose[i]`: the i-th
    /// request's reply is lost (the connection closes) after the server did its part.
    struct RotatingAccounts {
        base: Url,
        forms: Arc<Mutex<Vec<String>>>,
        ended: Arc<Mutex<bool>>,
    }

    fn rotating_accounts(first: &str, leeway: Duration, lose: Vec<bool>) -> RotatingAccounts {
        use std::io::{Read, Write};
        struct State {
            current: Option<String>,
            previous: Option<(String, std::time::Instant)>,
            n: u32,
        }
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = crate::bridge::parse_base(&format!("http://127.0.0.1:{}", l.local_addr().unwrap().port())).unwrap();
        let forms = Arc::new(Mutex::new(Vec::new()));
        let ended = Arc::new(Mutex::new(false));
        let state = Arc::new(Mutex::new(State { current: Some(first.into()), previous: None, n: 0 }));
        let (log, end) = (forms.clone(), ended.clone());
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut s) = conn else { return };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = s.read(&mut chunk).unwrap_or(0);
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(e) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..e]).to_ascii_lowercase();
                        let len = head.lines().find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                        if buf.len() >= e + 4 + len {
                            break;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
                let at = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|e| e + 4).unwrap_or(buf.len());
                let form = String::from_utf8_lossy(&buf[at..]).into_owned();
                let i = {
                    let mut f = log.lock().unwrap();
                    f.push(form.clone());
                    f.len() - 1
                };
                let sent = form.split('&').find_map(|p| p.strip_prefix("refresh_token=")).unwrap_or("").to_string();
                let (status, body) = {
                    let mut st = state.lock().unwrap();
                    st.n += 1;
                    let n = st.n;
                    if st.current.as_deref() == Some(sent.as_str()) {
                        let next = format!("refresh-{n}");
                        st.previous = Some((sent, std::time::Instant::now()));
                        st.current = Some(next.clone());
                        (200, token_json(&format!("access-{n}"), &next))
                    } else if st.previous.as_ref().is_some_and(|(p, t)| *p == sent && t.elapsed() < leeway) {
                        // its successor is unused: a use of it would have rotated it, replacing `previous`
                        let next = st.current.clone().unwrap();
                        (200, token_json(&format!("access-{n}"), &next))
                    } else {
                        st.current = None;
                        st.previous = None;
                        *end.lock().unwrap() = true;
                        (400, r#"{"error":"invalid_grant"}"#.to_string())
                    }
                };
                if lose.get(i).copied().unwrap_or(false) {
                    drop(s);
                    continue;
                }
                let head = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body.as_bytes()));
            }
        });
        RotatingAccounts { base, forms, ended }
    }

    #[test]
    fn a_lost_refresh_reply_is_sent_again_in_time_and_keeps_the_sign_in() {
        // issue #28: accounts rotated the token but the reply never came. The same token, sent again within 30 s, gets
        // the same successor: the sign-in stays and the successor is what is kept
        // a reply lost to the timeout is sent again inside accounts' 30 s too
        assert!(crate::signin::REFRESH_TIMEOUT + LOST_REPLY_RETRY < Duration::from_secs(25));
        let acc = rotating_accounts("refresh-old", Duration::from_secs(30), vec![true]);
        let v = FakeVault::default();
        let a = signed_in(&acc.base, &v, 0);
        assert_eq!(run(a.bearer()), Bearer::Token("access-2".into()));
        let forms = acc.forms.lock().unwrap().clone();
        assert_eq!(forms.len(), 2);
        assert!(forms.iter().all(|f| f.contains("refresh_token=refresh-old")), "{forms:?}");
        assert!(a.signed_in() && !*acc.ended.lock().unwrap());
        assert_eq!(v.read(&refresh_target(&acc.base)).unwrap().as_deref(), Some("refresh-1"), "the successor is kept");
        // and it works: the next refresh rotates it normally
        assert_eq!(run(a.after_refusal("access-2")), Bearer::Token("access-3".into()));
        assert_eq!(v.read(&refresh_target(&acc.base)).unwrap().as_deref(), Some("refresh-3"));
        assert!(!*acc.ended.lock().unwrap());
    }

    #[test]
    fn a_refused_tokens_lost_refresh_is_not_held_back_by_the_cool_down() {
        // issue #28: the API refused the access token; its refresh's reply is lost twice (accounts unreachable for a
        // moment). The next refusal refreshes at once, inside accounts' 30 s, instead of after a 30 s cool-down (by then
        // the token rotated out would end the sign-in)
        let acc = rotating_accounts("refresh-old", Duration::from_secs(30), vec![true, true]);
        let v = FakeVault::default();
        let a = Account::with_clock(acc.base.clone(), Box::new(PersistentTokenStore::load(v.clone(), refresh_target(&acc.base))), crate::signin::now_secs);
        assert!(a.signed_in_with(Tokens { access: "access-old".into(), refresh: "refresh-old".into(), expires_at: crate::signin::now_secs() + 900 }));
        assert_eq!(run(a.after_refusal("access-old")), Bearer::Unavailable, "no answer: not signed out");
        assert!(a.signed_in());
        assert_eq!(run(a.after_refusal("access-old")), Bearer::Token("access-3".into()));
        assert!(a.signed_in() && !*acc.ended.lock().unwrap());
        assert_eq!(v.read(&refresh_target(&acc.base)).unwrap().as_deref(), Some("refresh-1"));
        // a refresh that did give a token still cools down (review M-5)
        assert_eq!(run(a.after_refusal("access-3")), Bearer::Unavailable);
        assert_eq!(acc.forms.lock().unwrap().len(), 3);
    }

    #[test]
    fn racing_refreshes_keep_the_sign_in() {
        // issue #28: a plain call whose token is near its end and a refused call's refresh, at once: one refresh goes,
        // both use its answer, nothing rotated out is ever sent, the sign-in stays
        let acc = rotating_accounts("refresh-old", Duration::from_secs(30), vec![]);
        let v = FakeVault::default();
        let a = Arc::new(signed_in(&acc.base, &v, crate::signin::now_secs() + 10));
        let (a1, a2) = (a.clone(), a.clone());
        let h1 = std::thread::spawn(move || run(a1.bearer()));
        let h2 = std::thread::spawn(move || run(a2.after_refusal("access-old")));
        let (b1, b2) = (h1.join().unwrap(), h2.join().unwrap());
        assert_eq!((b1.clone(), b2), (Bearer::Token("access-1".into()), Bearer::Token("access-1".into())), "{b1:?}");
        assert_eq!(acc.forms.lock().unwrap().len(), 1);
        assert!(a.signed_in() && !*acc.ended.lock().unwrap());
        assert_eq!(v.read(&refresh_target(&acc.base)).unwrap().as_deref(), Some("refresh-1"));
    }

    #[test]
    fn the_fake_accounts_ends_a_sign_in_whose_old_token_comes_back_late() {
        // the rule the tests above lean on, checked on its own: past the leeway the old token ends the sign-in
        let acc = rotating_accounts("refresh-old", Duration::from_millis(200), vec![true]);
        let v = FakeVault::default();
        let a = signed_in(&acc.base, &v, 0);
        // the lost-reply retry comes after LOST_REPLY_RETRY (500 ms): past this fake's 200 ms
        assert_eq!(run(a.bearer()), Bearer::Ended);
        assert!(!a.signed_in() && *acc.ended.lock().unwrap());
    }

    static CLOCK: AtomicI64 = AtomicI64::new(1_000_000);
    fn clock() -> i64 {
        CLOCK.load(Ordering::SeqCst)
    }

    #[test]
    fn refusals_of_fresh_tokens_refresh_at_most_once_per_cool_down() {
        // review M-5: an API that keeps refusing good tokens can't run the app into the token endpoint's limit
        let acc = fake_accounts(vec![(200, token_json("access-new", "refresh-new")), (200, token_json("access-2nd", "refresh-2nd"))], Duration::ZERO);
        let v = FakeVault::default();
        let a = Account::with_clock(acc.base.clone(), Box::new(PersistentTokenStore::load(v.clone(), refresh_target(&acc.base))), clock);
        assert!(a.signed_in_with(Tokens { access: "access-old".into(), refresh: "refresh-old".into(), expires_at: clock() + 900 }));
        assert_eq!(run(a.after_refusal("access-old")), Bearer::Token("access-new".into()));
        // the brand-new token refused at once: no second refresh within the cool-down; the sign-in is kept
        assert_eq!(run(a.after_refusal("access-new")), Bearer::Unavailable);
        assert_eq!(run(a.after_refusal("access-new")), Bearer::Unavailable);
        assert_eq!(acc.forms.lock().unwrap().len(), 1);
        assert!(a.signed_in());
        // a plain call still gets the held token
        assert_eq!(run(a.bearer()), Bearer::Token("access-new".into()));
        CLOCK.fetch_add(REFUSAL_COOL_DOWN, Ordering::SeqCst);
        assert_eq!(run(a.after_refusal("access-new")), Bearer::Token("access-2nd".into()));
        assert_eq!(acc.forms.lock().unwrap().len(), 2);
    }

    #[test]
    fn the_tokens_kept_for_redaction_are_capped_but_the_held_ones_stay() {
        // review M-6: a long run keeps the last few; a refresh token that never rotates stays redacted however many
        // access tokens came after it
        let acc = fake_accounts(vec![], Duration::ZERO);
        let v = FakeVault::default();
        let a = signed_in(&acc.base, &v, crate::signin::now_secs() + 900);
        for i in 0..100 {
            Account::remember(&a.seen, &format!("access-{i}"));
        }
        let s = a.secrets();
        assert!(s.len() <= SEEN_MAX + 2, "{}", s.len());
        assert!(s.contains(&"access-99".to_string()) && !s.contains(&"access-0".to_string()));
        assert!(s.contains(&"refresh-old".to_string()) && s.contains(&"access-old".to_string()), "a held token went unredacted");
        // one seen again moves to the end instead of being dropped as the oldest
        Account::remember(&a.seen, "access-42");
        for i in 100..(100 + SEEN_MAX - 1) {
            Account::remember(&a.seen, &format!("access-{i}"));
        }
        let s = a.secrets();
        assert!(s.contains(&"access-42".to_string()) && !s.contains(&"access-43".to_string()));
    }
}
