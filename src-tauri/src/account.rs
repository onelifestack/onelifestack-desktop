//! The account's sign-in on this computer (plan p1c, Task 2). The refresh token (365 days, rotated on every use) is kept
//! in Windows Credential Manager under `<prefix>refresh/<accounts origin>` (`tokens::refresh_target`), so the app stays
//! signed in across Quit, restarts and updates; the access token (15 minutes) lives in memory only. The bridge asks
//! [`Account::bearer`] for it on every account call.
//!
//! Server rules this follows (p1a final review, M-1 / R21):
//! - **One refresh at a time.** A rotated-out refresh token coming back ends the whole sign-in, so at most one
//!   `refresh_token` request is in flight; every other caller waits for its result. The refresh runs as a task of its
//!   own holding the gate, so a caller that gives up can't lose the rotated token or let a second refresh start.
//! - **Only `invalid_grant` signs out.** No network, a timeout or a 5xx keeps the refresh token (it may be fine once the
//!   computer is back online, Review Focus 3).
//! - **Sign out on the server first** (`DELETE /api/auth/session` with the access token, the bridge's part), then the
//!   tokens go here ([`Account::forget`]); offline, they go all the same.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use url::Url;

use crate::signin::{token_request, TokenError, Tokens, CLIENT_ID};
use crate::tokens::TokenStore;

/// An access token with less than this left is refreshed before it is used.
pub const REFRESH_BEFORE: i64 = 60;

/// What a refresh came to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Refreshed {
    /// a fresh access token
    Access(String),
    /// accounts ended the sign-in (`invalid_grant`): signed out here too
    SignedOut,
    /// nothing now (no network, no refresh token): try again later, keep everything
    Nothing,
}

/// Told `true` when a sign-in starts here, `false` when it ends.
type OnChange = Box<dyn Fn(bool) + Send + Sync>;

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
    /// held around a generation check or bump and the writes that follow it (review nit 5): a sign-out or new sign-in
    /// never lands between a refresh's check and its store
    writing: Arc<Mutex<()>>,
    /// every token held this run, so no answer to the page can carry one (bridge.rs `redact_values`)
    seen: Arc<Mutex<Vec<String>>>,
    /// told whenever the sign-in starts or ends here (the `olsaccount` event to the page)
    changed: Arc<OnceLock<OnChange>>,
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
            client: crate::signin::accounts_client(),
            refresh,
            access: Arc::new(Mutex::new(None)),
            gate: Arc::new(tokio::sync::Mutex::new(())),
            generation: Arc::new(AtomicU64::new(0)),
            writing: Arc::new(Mutex::new(())),
            seen: Arc::new(Mutex::new(seen)),
            changed: Arc::new(OnceLock::new()),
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

    /// Signed in on this computer: a refresh token is held.
    pub fn signed_in(&self) -> bool {
        self.refresh.get().is_some()
    }

    fn remember(seen: &Mutex<Vec<String>>, t: &str) {
        let mut s = seen.lock().unwrap_or_else(|p| p.into_inner());
        if !t.is_empty() && !s.iter().any(|x| x == t) {
            s.push(t.to_string());
        }
    }

    /// Every token held this run (access and refresh), for the bridge's redaction.
    pub fn secrets(&self) -> Vec<String> {
        self.seen.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// A sign-in finished: the refresh token goes to Credential Manager first, then the access token is used. False when
    /// Credential Manager didn't take it (then nothing is kept: a sign-in that wouldn't survive a restart isn't one).
    pub fn signed_in_with(&self, t: Tokens) -> bool {
        Self::remember(&self.seen, &t.access);
        Self::remember(&self.seen, &t.refresh);
        {
            let _w = self.writing.lock().unwrap_or_else(|p| p.into_inner());
            self.generation.fetch_add(1, Ordering::SeqCst);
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

    /// An access token for an API call: the one held when it has more than a minute left, else a refreshed one. None
    /// when not signed in, or when no refresh is possible now (no network) or accounts ended the sign-in.
    pub async fn bearer(&self) -> Option<String> {
        if !self.signed_in() {
            return None;
        }
        if let Some(t) = self.fresh() {
            return Some(t);
        }
        match self.refresh_now(None).await {
            Refreshed::Access(t) => Some(t),
            _ => None,
        }
    }

    /// The API refused `stale` (401): a new access token, unless the sign-in is over. When another caller already
    /// replaced `stale` meanwhile, that one is used without a second refresh.
    pub async fn after_refusal(&self, stale: &str) -> Option<String> {
        if !self.signed_in() {
            return None;
        }
        match self.refresh_now(Some(stale.to_string())).await {
            Refreshed::Access(t) => Some(t),
            _ => None,
        }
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
            match token_request(&client, &accounts, &form, Some(&sent), now()).await {
                Ok(t) => {
                    Self::remember(&seen, &t.access);
                    Self::remember(&seen, &t.refresh);
                    let _w = writing.lock().unwrap_or_else(|p| p.into_inner());
                    // a sign-out (or a new sign-in) since this started wins: what came back is not kept
                    if generation.load(Ordering::SeqCst) != started || refresh.get().as_deref() != Some(sent.as_str()) {
                        return Refreshed::Nothing;
                    }
                    // the rotated refresh token is stored before the access token is handed out
                    refresh.set(Some(t.refresh.clone()));
                    if refresh.get().as_deref() != Some(t.refresh.as_str()) {
                        eprintln!("account: Credential Manager didn't take the new refresh token; signed in until Quit");
                    }
                    *access.lock().unwrap_or_else(|p| p.into_inner()) = Some((t.access.clone(), t.expires_at));
                    Refreshed::Access(t.access)
                }
                Err(TokenError::InvalidGrant) => {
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
                        eprintln!("account: accounts ended this sign-in (invalid_grant); signed out here");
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
        assert_eq!(run(a.bearer()).as_deref(), Some("access-old"));
        assert!(acc.forms.lock().unwrap().is_empty());
    }

    #[test]
    fn an_access_token_near_its_end_is_refreshed_and_the_rotation_stored_first() {
        let acc = fake_accounts(vec![(200, token_json("access-new", "refresh-new"))], Duration::ZERO);
        let v = FakeVault::default();
        let a = signed_in(&acc.base, &v, crate::signin::now_secs() + 30);
        assert_eq!(run(a.bearer()).as_deref(), Some("access-new"));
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
        assert_eq!(run(a.bearer()), None);
        assert!(a.signed_in(), "offline is not signed out");
        assert_eq!(v.read(&refresh_target(&base)).unwrap().as_deref(), Some("refresh-old"));
        // a 5xx with no error code is the same
        let acc = fake_accounts(vec![(503, String::new())], Duration::ZERO);
        let v = FakeVault::default();
        let a = signed_in(&acc.base, &v, 0);
        assert_eq!(run(a.after_refusal("access-old")), None);
        assert!(a.signed_in());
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
        assert_eq!(run(a.after_refusal("access-old")), None);
        assert!(!a.signed_in());
        assert!(v.0.lock().unwrap().is_empty(), "the refresh token stayed in Credential Manager");
        assert_eq!(a.held_access(), None);
        assert_eq!(*told.lock().unwrap(), vec![false], "the page is told");
        // another refused answer (not invalid_grant) keeps it
        let acc = fake_accounts(vec![(400, r#"{"error":"invalid_client"}"#.into())], Duration::ZERO);
        let v = FakeVault::default();
        let a = signed_in(&acc.base, &v, 0);
        assert_eq!(run(a.bearer()), None);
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
            handles.push(std::thread::spawn(move || run(a.bearer())));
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
        let h1 = std::thread::spawn(move || run(a1.after_refusal("access-old")));
        let h2 = std::thread::spawn(move || run(a2.after_refusal("access-old")));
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
        assert_eq!(run(a.bearer()).as_deref(), Some("access-new"));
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
        std::thread::sleep(Duration::from_millis(100));
        a.forget();
        assert_eq!(h.join().unwrap(), None);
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
}
