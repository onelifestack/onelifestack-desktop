//! Signing in through accounts, once (plan p1c, spec 4.1): the RFC 8252 loopback flow with PKCE. A listener on
//! `127.0.0.1:<any port>` takes the browser's redirect; `${accounts}/oauth2/authorize` opens in the system browser as the
//! public client `ols-desktop` (PKCE S256, `state` checked); the code that comes back on `/callback` is traded at
//! `${accounts}/oauth2/token` with the verifier. The listener takes one answer that carries this sign-in's `state` and
//! closes; anything else (another path, another state, a socket that says nothing) is refused and it keeps waiting, at
//! most [`WAIT`]. Nothing here reaches the page: the command answers `{signedIn, email}` only.
//!
//! The refresh token is kept by `account.rs` (Credential Manager); the access token lives in memory only.
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

/// The desktop's public client at accounts (registered by the API, `AuthServerConfig`).
pub const CLIENT_ID: &str = "ols-desktop";
/// What the desktop asks for (the client's registered scopes).
pub const SCOPE: &str = "openid profile";
/// Builds sign in at production accounts (owner, 14 Dec 2026; debug builds: unless `OLS_ACCOUNTS_BASE` says otherwise,
/// e.g. the homelab snapshot https://accounts.dev.onelifestack.com).
pub const DEFAULT_ACCOUNTS_BASE: &str = "https://accounts.onelifestack.com";
/// How long the browser has to come back (Review Focus 1).
pub const WAIT: Duration = Duration::from_secs(5 * 60);
/// How long one connection to the listener may take to say what it wants (browsers open sockets that say nothing).
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// At most this many connections are served at once (review M-7); more wait in the listener's backlog, unaccepted.
const MAX_CONNECTIONS: usize = 8;
const AUTHORIZE: &str = "/oauth2/authorize";
const TOKEN: &str = "/oauth2/token";
const CALLBACK: &str = "/callback";

/// Accounts' origin: the override when it is set and valid (https, or http to this computer), else
/// [`DEFAULT_ACCOUNTS_BASE`].
pub fn resolve_accounts(env: Option<&str>) -> Url {
    env.and_then(|s| crate::bridge::parse_base(s).ok())
        .unwrap_or_else(|| crate::bridge::parse_base(DEFAULT_ACCOUNTS_BASE).expect("default accounts is valid"))
}

/// `OLS_ACCOUNTS_BASE`, read in debug builds only (the lab's fake accounts); a release build always signs in at its
/// built-in accounts.
pub fn accounts_override() -> Option<String> {
    #[cfg(debug_assertions)]
    {
        std::env::var("OLS_ACCOUNTS_BASE").ok()
    }
    #[cfg(not(debug_assertions))]
    {
        None
    }
}

/// What a sign-in or a refresh brings back. `expires_at` is the access token's end, in Unix seconds.
#[derive(Clone, PartialEq, Eq)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
    pub expires_at: i64,
}

impl std::fmt::Debug for Tokens {
    // never the tokens themselves, not even in a test's failure
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tokens").field("expires_at", &self.expires_at).finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInError {
    /// the browser never came back (closed tab, walked away) within [`WAIT`]
    TimedOut,
    /// the person (or accounts) said no: `error=access_denied`
    Denied,
    /// anything else: another error from accounts, a refused code, no network, a newer sign-in started
    Refused(String),
}

impl SignInError {
    /// What the page is told: `timed_out`, `denied` or `refused` (never accounts' own words).
    pub fn code(&self) -> &'static str {
        match self {
            Self::TimedOut => "timed_out",
            Self::Denied => "denied",
            Self::Refused(_) => "refused",
        }
    }
}

/// `n` random bytes, base64url without padding.
fn random(n: usize) -> String {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).expect("the system's random source");
    URL_SAFE_NO_PAD.encode(b)
}

/// PKCE (RFC 7636): a 43-character verifier and its S256 challenge.
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn new() -> Self {
        let verifier = random(32);
        let challenge = challenge_for(&verifier);
        Self { verifier, challenge }
    }
}

impl Default for Pkce {
    fn default() -> Self {
        Self::new()
    }
}

pub fn challenge_for(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// The name the session gets in Signed-in devices (`device_name`): this computer's name, else "Desktop app".
pub fn device_name() -> String {
    let n = std::env::var("COMPUTERNAME").unwrap_or_default();
    let n: String = n.trim().chars().filter(|c| !c.is_control()).take(60).collect();
    if n.is_empty() {
        "Desktop app".into()
    } else {
        format!("My Digital Well Being on {n}")
    }
}

/// `${accounts}/oauth2/authorize?...` for this sign-in.
pub fn authorize_url(accounts: &Url, redirect: &str, state: &str, challenge: &str, device_name: &str) -> Url {
    let mut u = accounts.join(AUTHORIZE).expect("a path on accounts");
    u.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", CLIENT_ID)
        .append_pair("redirect_uri", redirect)
        .append_pair("scope", SCOPE)
        .append_pair("state", state)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("device_name", device_name);
    u
}

/// What one request to the listener said.
#[derive(Debug, PartialEq, Eq)]
enum Callback {
    /// the right path and this sign-in's state: the code
    Code(String),
    /// the right path and state, with an error from accounts
    Error(String),
    /// anything else: another path, method or state (another local process, a favicon, a stale tab)
    NotOurs,
}

/// Reads a request line (`GET /callback?code=..&state=.. HTTP/1.1`) against the expected state.
fn judge(request_line: &str, state: &str) -> Callback {
    let mut parts = request_line.split(' ');
    let (Some("GET"), Some(target)) = (parts.next(), parts.next()) else { return Callback::NotOurs };
    let Ok(u) = Url::parse("http://127.0.0.1").and_then(|b| b.join(target)) else { return Callback::NotOurs };
    if u.path() != CALLBACK {
        return Callback::NotOurs;
    }
    let mut got_state = None;
    let mut code = None;
    let mut error = None;
    for (k, v) in u.query_pairs() {
        match k.as_ref() {
            // a value given twice is not trusted
            "state" if got_state.is_none() => got_state = Some(v.into_owned()),
            "code" if code.is_none() => code = Some(v.into_owned()),
            "error" if error.is_none() => error = Some(v.into_owned()),
            "state" | "code" | "error" => return Callback::NotOurs,
            _ => {}
        }
    }
    // a constant-time compare is not needed: the state is single-use and the listener closes after it
    if got_state.as_deref() != Some(state) {
        return Callback::NotOurs;
    }
    match (code, error) {
        (_, Some(e)) => Callback::Error(e),
        (Some(c), None) if !c.is_empty() => Callback::Code(c),
        _ => Callback::NotOurs,
    }
}

/// The Material 3 look of desktop.js (the web app's tokens: surface `#f9f9ff`, brand blue `#1a73e8`, a tinted card; this
/// page is always light, desktop.js's dark follows the SPA's chosen theme), inline: the page loads nothing.
macro_rules! result_page {
    ($title:literal, $words:literal) => {
        concat!(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"color-scheme\" content=\"light\">",
            "<title>My Digital Well Being</title><style>",
            "body{margin:0;font:16px/24px Roboto,\"Google Sans\",\"Segoe UI\",system-ui,sans-serif;background:#f9f9ff;color:#1a1b20;",
            "display:grid;place-items:center;min-height:90vh}",
            "main{max-width:30rem;margin:24px;padding:32px;border-radius:28px;background:#dae2f9}",
            "b{display:block;font:500 14px/20px Roboto,\"Google Sans\",\"Segoe UI\",system-ui,sans-serif;color:#1a73e8;margin-bottom:12px}",
            "h1{margin:0 0 12px;font:400 28px/36px Roboto,\"Google Sans\",\"Segoe UI\",system-ui,sans-serif;color:#1a1b20}p{margin:0;color:#44474f}",
            "</style></head><body><main><b>My Digital Well Being</b><h1>",
            $title,
            "</h1><p>",
            $words,
            "</p></main></body></html>"
        )
    };
}
const DONE_PAGE: &str = result_page!("You're signed in", "You can close this tab and go back to My Digital Well Being.");
const STOPPED_PAGE: &str = result_page!("Sign-in didn't finish", "Close this tab and try again in My Digital Well Being.");

fn answer(s: &mut TcpStream, status: &str, page: &str) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        page.len()
    );
    let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(page.as_bytes()));
}

/// The connections being served: how many at once, at most `max`, each for at most `timeout`.
struct Conns {
    max: usize,
    timeout: Duration,
    active: std::sync::atomic::AtomicUsize,
    /// the most served at once (tests)
    peak: std::sync::atomic::AtomicUsize,
}

impl Conns {
    fn new(max: usize, timeout: Duration) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self { max, timeout, active: 0.into(), peak: 0.into() })
    }
    fn full(&self) -> bool {
        self.active.load(Ordering::SeqCst) >= self.max
    }
}

/// Frees a connection's place when its thread ends, however it ends.
struct Place(std::sync::Arc<Conns>);
impl Place {
    fn take(c: &std::sync::Arc<Conns>) -> Self {
        let n = c.active.fetch_add(1, Ordering::SeqCst) + 1;
        c.peak.fetch_max(n, Ordering::SeqCst);
        Self(c.clone())
    }
}
impl Drop for Place {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// One connection: read its request line (within `timeout` from the start, 8 KiB), judge it, answer. Ours goes to
/// `found`.
fn serve(mut s: TcpStream, state: &str, found: &mpsc::Sender<Callback>, timeout: Duration) {
    let _ = s.set_nonblocking(false);
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    // one deadline for the whole request line, so a client that trickles a byte at a time can't keep its place
    let deadline = Instant::now() + timeout;
    while !buf.windows(2).any(|w| w == b"\r\n") && buf.len() < 8192 {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || s.set_read_timeout(Some(left)).is_err() {
            return;
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => return, // said nothing in time: dropped
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let line = String::from_utf8_lossy(&buf).lines().next().unwrap_or("").to_string();
    match judge(&line, state) {
        Callback::NotOurs => answer(&mut s, "404 Not Found", ""),
        c @ Callback::Code(_) => {
            answer(&mut s, "200 OK", DONE_PAGE);
            let _ = found.send(c);
        }
        c @ Callback::Error(_) => {
            answer(&mut s, "200 OK", STOPPED_PAGE);
            let _ = found.send(c);
        }
    }
}

/// Waits on `listener` for this sign-in's callback: each connection on its own thread, so a silent socket can't hold up
/// the real one, at most `conns.max` at once (the rest wait unaccepted until a place frees, at most `conns.timeout`).
/// Returns at the first answer with the right state, at `wait`, or when `cancelled()`; the listener is dropped (the port
/// closes) as this returns.
fn wait_for_callback(listener: TcpListener, state: String, wait: Duration, cancelled: &dyn Fn() -> bool, conns: std::sync::Arc<Conns>) -> Result<String, SignInError> {
    listener.set_nonblocking(true).map_err(|e| SignInError::Refused(e.to_string()))?;
    let (tx, rx) = mpsc::channel::<Callback>();
    let until = Instant::now() + wait;
    loop {
        if let Ok(c) = rx.try_recv() {
            return match c {
                Callback::Code(code) => Ok(code),
                Callback::Error(e) if e == "access_denied" => Err(SignInError::Denied),
                Callback::Error(e) => Err(SignInError::Refused(e)),
                Callback::NotOurs => continue,
            };
        }
        if cancelled() {
            return Err(SignInError::Refused("a newer sign-in started".into()));
        }
        if Instant::now() >= until {
            return Err(SignInError::TimedOut);
        }
        if conns.full() {
            std::thread::sleep(Duration::from_millis(25));
            continue;
        }
        match listener.accept() {
            Ok((s, _)) => {
                let (tx, state, place) = (tx.clone(), state.clone(), Place::take(&conns));
                let timeout = conns.timeout;
                std::thread::spawn(move || {
                    let _place = place;
                    serve(s, &state, &tx, timeout)
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(25)),
            Err(_) => std::thread::sleep(Duration::from_millis(25)),
        }
    }
}

#[derive(Deserialize)]
struct TokenAnswer {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
}

#[derive(Deserialize)]
struct ErrorAnswer {
    error: Option<String>,
    /// a problem detail's code (`device_unlinked`, onelifestack-app #791)
    code: Option<String>,
}

/// The problem code the server answers (401) to every call and refresh of a sign-in whose device was unlinked from
/// another device (onelifestack-app #791, API.md Errors). A sign-out, a password change or "sign out everywhere" answer
/// a plain 401 (a refresh: 400 `invalid_grant`), and this computer unlinking itself does too.
pub const DEVICE_UNLINKED: &str = "device_unlinked";

/// Whether an answer is the server's 401 `device_unlinked`.
pub fn is_device_unlinked(status: u16, body: &[u8]) -> bool {
    status == 401 && serde_json::from_slice::<ErrorAnswer>(body).ok().and_then(|e| e.code).as_deref() == Some(DEVICE_UNLINKED)
}

/// Why a call to the token endpoint gave no tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenError {
    /// accounts refused the grant itself (`invalid_grant`): the code or the refresh token is dead
    InvalidGrant,
    /// this computer's device was unlinked from another device (401 `device_unlinked`): the sign-in is over, and this
    /// computer's data is erased (revoke.rs) unless it signed out here
    DeviceUnlinked,
    /// any other answer from accounts (with its `error`, or the status)
    Refused(String),
    /// accounts can't answer now (a 5xx with no error code): try again later
    Network,
    /// no answer at all: no network, a timeout, the connection closed before the answer (the request may have been
    /// handled: a lost reply)
    NoAnswer,
}

pub fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// A client for accounts: no cookies, no redirects, short timeouts.
pub fn accounts_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("OneLifeStack-desktop/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("http client")
}

/// How long a refresh may wait for accounts' answer: short enough that a lost reply is sent again (account.rs) well
/// inside the 30 s in which accounts answers the token rotated out last with the same successor.
pub const REFRESH_TIMEOUT: Duration = Duration::from_secs(10);

/// The client for refreshes: [`accounts_client`] with [`REFRESH_TIMEOUT`].
pub fn refresh_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(REFRESH_TIMEOUT)
        .user_agent(concat!("OneLifeStack-desktop/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("http client")
}

/// POSTs a form to `${accounts}/oauth2/token`. `refresh_fallback` is the refresh token to keep when the answer carries
/// none (a server that doesn't rotate).
pub async fn token_request(client: &reqwest::Client, accounts: &Url, form: &[(&str, &str)], refresh_fallback: Option<&str>, now: i64) -> Result<Tokens, TokenError> {
    let url = accounts.join(TOKEN).expect("a path on accounts");
    let res = client.post(url).form(form).header("accept", "application/json").send().await.map_err(|_| TokenError::NoAnswer)?;
    let status = res.status();
    let body = res.bytes().await.map_err(|_| TokenError::NoAnswer)?;
    if !status.is_success() {
        if is_device_unlinked(status.as_u16(), &body) {
            return Err(TokenError::DeviceUnlinked);
        }
        let e = serde_json::from_slice::<ErrorAnswer>(&body).ok().and_then(|e| e.error);
        return Err(match e.as_deref() {
            Some("invalid_grant") => TokenError::InvalidGrant,
            Some(e) => TokenError::Refused(e.to_string()),
            None if status.is_server_error() => TokenError::Network,
            None => TokenError::Refused(status.as_u16().to_string()),
        });
    }
    let t: TokenAnswer = serde_json::from_slice(&body).map_err(|_| TokenError::Refused("not a token answer".into()))?;
    let access = t.access_token.filter(|a| !a.is_empty()).ok_or_else(|| TokenError::Refused("no access token".into()))?;
    let refresh = t
        .refresh_token
        .filter(|r| !r.is_empty())
        .or_else(|| refresh_fallback.map(str::to_string))
        .ok_or_else(|| TokenError::Refused("no refresh token".into()))?;
    Ok(Tokens { access, refresh, expires_at: now + t.expires_in.unwrap_or(300).max(0) })
}

/// The whole sign-in, with what tests and the command choose: how long to wait, how to open the browser, and when a
/// newer sign-in has taken over.
pub async fn sign_in_with(
    client: &reqwest::Client,
    accounts: &Url,
    open: impl Fn(&Url) -> Result<(), String>,
    wait: Duration,
    cancelled: impl Fn() -> bool + Send + 'static,
) -> Result<Tokens, SignInError> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| SignInError::Refused(e.to_string()))?;
    let port = listener.local_addr().map_err(|e| SignInError::Refused(e.to_string()))?.port();
    let redirect = format!("http://127.0.0.1:{port}{CALLBACK}");
    let state = random(24);
    let pkce = Pkce::new();
    // no browser, no sign-in: it fails now (the port closes), not after WAIT (review M-2)
    open(&authorize_url(accounts, &redirect, &state, &pkce.challenge, &device_name())).map_err(|e| SignInError::Refused(format!("the browser didn't open: {e}")))?;
    let conns = Conns::new(MAX_CONNECTIONS, READ_TIMEOUT);
    let code = tauri::async_runtime::spawn_blocking(move || wait_for_callback(listener, state, wait, &cancelled, conns))
        .await
        .map_err(|e| SignInError::Refused(e.to_string()))??;
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", redirect.as_str()),
        ("client_id", CLIENT_ID),
        ("code_verifier", pkce.verifier.as_str()),
    ];
    token_request(client, accounts, &form, None, now_secs()).await.map_err(|e| match e {
        TokenError::InvalidGrant => SignInError::Refused("invalid_grant".into()),
        TokenError::DeviceUnlinked => SignInError::Refused(DEVICE_UNLINKED.into()),
        TokenError::Refused(r) => SignInError::Refused(r),
        TokenError::Network | TokenError::NoAnswer => SignInError::Refused("network".into()),
    })
}

/// Signs in at `accounts`, waiting at most [`WAIT`] for the browser; `open` shows the authorize page.
pub async fn sign_in(accounts: &Url, open: impl Fn(&Url) -> Result<(), String>) -> Result<Tokens, SignInError> {
    let mine = begin();
    sign_in_with(&accounts_client(), accounts, open, WAIT, move || !current(mine)).await
}

/// Numbers sign-ins: a newer one ends the one waiting (its port closes), so two never listen at once.
static SIGN_INS: AtomicU64 = AtomicU64::new(0);
fn begin() -> u64 {
    SIGN_INS.fetch_add(1, Ordering::SeqCst) + 1
}
fn current(n: u64) -> bool {
    SIGN_INS.load(Ordering::SeqCst) == n
}

/// What the page is told about the sign-in: never a token.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatus {
    pub signed_in: bool,
    pub email: Option<String>,
}

/// The page's "Sign in with your browser" (desktop.js): opens accounts in the system browser, waits for it (at most
/// [`WAIT`]; a second press starts it over), keeps the tokens natively and answers who is signed in. Errors are
/// `timed_out`, `denied` or `refused`; the page shows "Sign-in didn't finish" with Try again.
#[tauri::command]
pub async fn account_sign_in(app: tauri::AppHandle, bridge: tauri::State<'_, crate::bridge::Bridge>) -> Result<AccountStatus, String> {
    use tauri_plugin_opener::OpenerExt;
    // no new sign-in until an erase is done (issue #36 ruling 4): its clear would take it, or the old store open again
    if crate::revoke::wiping() {
        return Err("refused".into());
    }
    let account = bridge.signin().cloned().ok_or_else(|| "refused".to_string())?;
    let opener = app.clone();
    let tokens = sign_in(account.accounts(), move |u| opener.opener().open_url(u.as_str(), None::<&str>).map_err(|e| e.to_string()))
    .await
    .map_err(|e| {
        eprintln!("sign-in: didn't finish ({e:?})");
        e.code().to_string()
    })?;
    // an erase started while the browser was open: these tokens aren't kept (nobody holds them, so the session ends)
    if crate::revoke::wiping() {
        bridge.end_session_soon(tokens.access);
        return Err("refused".into());
    }
    // signed in before (a sign-in that still held a token): that session ends now, so it doesn't stay listed
    let before = account.held_access();
    if !account.signed_in_with(tokens) {
        return Err("refused".into());
    }
    if let Some(old) = before {
        bridge.end_session_soon(old);
    }
    crate::focus_main(&app);
    let email = bridge.account_email().await;
    Ok(AccountStatus { signed_in: true, email })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    /// A fake accounts token endpoint: answers each POST /oauth2/token in turn and records the forms it got.
    pub(crate) struct FakeAccounts {
        pub base: Url,
        pub forms: Arc<Mutex<Vec<String>>>,
    }

    /// `answers`: (status, JSON body) per token request, in order; `delay` before each answer.
    pub(crate) fn fake_accounts(answers: Vec<(u16, String)>, delay: Duration) -> FakeAccounts {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = crate::bridge::parse_base(&format!("http://127.0.0.1:{}", l.local_addr().unwrap().port())).unwrap();
        let forms = Arc::new(Mutex::new(Vec::new()));
        let log = forms.clone();
        let answers = Arc::new(Mutex::new(answers.into_iter()));
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut s) = conn else { return };
                let (log, answers) = (log.clone(), answers.clone());
                std::thread::spawn(move || {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let n = s.read(&mut chunk).unwrap_or(0);
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                            let len = head.lines().find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                            if buf.len() >= end + 4 + len {
                                break;
                            }
                        }
                        if n == 0 {
                            break;
                        }
                    }
                    let end = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|e| e + 4).unwrap_or(buf.len());
                    log.lock().unwrap().push(String::from_utf8_lossy(&buf[end..]).into_owned());
                    std::thread::sleep(delay);
                    let (status, body) = answers.lock().unwrap().next().unwrap_or((500, String::new()));
                    let head = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body.as_bytes()));
                });
            }
        });
        FakeAccounts { base, forms }
    }

    pub(crate) fn token_json(access: &str, refresh: &str) -> String {
        format!(r#"{{"access_token":"{access}","refresh_token":"{refresh}","token_type":"Bearer","expires_in":900,"id_token":"x.y.z"}}"#)
    }

    /// Plays the browser: GETs `path_and_query` on the listener's port, returns the status line.
    fn browser_get(port: u16, path_and_query: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(s, "GET {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out.lines().next().unwrap_or("").to_string()
    }

    fn query(u: &Url, k: &str) -> String {
        u.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned()).unwrap()
    }

    /// What `open` saw: the authorize URL.
    type Opened = Arc<Mutex<Option<Url>>>;
    fn opener() -> (Opened, impl Fn(&Url) -> Result<(), String>) {
        let seen: Opened = Arc::new(Mutex::new(None));
        let s = seen.clone();
        (seen, move |u: &Url| {
            *s.lock().unwrap() = Some(u.clone());
            Ok(())
        })
    }
    fn wait_opened(o: &Opened) -> Url {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if let Some(u) = o.lock().unwrap().clone() {
                return u;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the browser was never opened");
    }

    fn run<T>(f: impl std::future::Future<Output = T>) -> T {
        tauri::async_runtime::block_on(f)
    }

    #[test]
    fn the_browser_result_pages_use_the_material_3_look() {
        // issue #28 M3: the palette desktop.js and bridge.js use, light and dark
        let desktop = include_str!("desktop.js");
        for page in [DONE_PAGE, STOPPED_PAGE] {
            for colour in ["#f9f9ff", "#1a1b20", "#1a73e8", "#44474f", "#dae2f9"] {
                assert!(page.contains(colour), "{colour}");
                assert!(desktop.contains(colour), "{colour} is not desktop.js's");
            }
            // light by default (owner, 13 Dec 2026): the native page never follows the OS's dark mode
            assert!(!page.contains("prefers-color-scheme") && !page.contains("light dark"));
            for night in ["#e3e2e9", "#adc6ff", "#121318"] {
                assert!(!page.contains(night), "{night}");
            }
            assert!(page.contains("font:16px/24px Roboto"));
            for old in ["#f2f7f1", "#1b2b21", "#2f6b4a", "Newsreader", "Figtree"] {
                assert!(!page.contains(old), "{old}");
            }
            // still nothing loaded from anywhere
            assert!(!page.contains("http") && !page.contains("<script") && !page.contains("<link"));
        }
        assert!(DONE_PAGE.contains("<h1>You're signed in</h1>") && STOPPED_PAGE.contains("<h1>Sign-in didn't finish</h1>"));
    }

    #[test]
    fn the_challenge_is_s256_of_the_verifier() {
        // RFC 7636 appendix B
        assert_eq!(challenge_for("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        let p = Pkce::new();
        assert_eq!(p.verifier.len(), 43);
        assert_ne!(Pkce::new().verifier, p.verifier);
    }

    #[test]
    fn the_authorize_url_asks_for_the_desktop_client_with_pkce() {
        let a = resolve_accounts(None);
        assert_eq!(a.as_str(), "https://accounts.onelifestack.com/");
        let u = authorize_url(&a, "http://127.0.0.1:5123/callback", "st", "ch", "My Digital Well Being on PC");
        assert_eq!(u.origin(), a.origin());
        assert_eq!(u.path(), "/oauth2/authorize");
        for (k, v) in [
            ("response_type", "code"),
            ("client_id", "ols-desktop"),
            ("redirect_uri", "http://127.0.0.1:5123/callback"),
            ("scope", "openid profile"),
            ("state", "st"),
            ("code_challenge", "ch"),
            ("code_challenge_method", "S256"),
            ("device_name", "My Digital Well Being on PC"),
        ] {
            assert_eq!(query(&u, k), v, "{k}");
        }
        // only https (or this computer) for accounts, as for the API
        assert_eq!(resolve_accounts(Some("http://evil.test")), a);
        assert_eq!(resolve_accounts(Some("http://127.0.0.1:9")).as_str(), "http://127.0.0.1:9/");
    }

    #[test]
    fn only_the_callback_with_this_state_counts() {
        assert_eq!(judge("GET /callback?code=c1&state=s HTTP/1.1", "s"), Callback::Code("c1".into()));
        assert_eq!(judge("GET /callback?error=access_denied&state=s HTTP/1.1", "s"), Callback::Error("access_denied".into()));
        for line in [
            "GET /callback?code=c1&state=other HTTP/1.1",
            "GET /callback?code=c1 HTTP/1.1",
            "GET /favicon.ico HTTP/1.1",
            "GET /callbackx?code=c1&state=s HTTP/1.1",
            "POST /callback?code=c1&state=s HTTP/1.1",
            "GET /callback?code=c1&state=s&state=x HTTP/1.1",
            "GET /callback?code=c1&code=c2&state=s HTTP/1.1",
            "GET /callback?code=&state=s HTTP/1.1",
            "",
            "garbage",
        ] {
            assert_eq!(judge(line, "s"), Callback::NotOurs, "{line}");
        }
    }

    #[test]
    fn round_trip_gives_tokens() {
        let acc = fake_accounts(vec![(200, token_json("access-1", "refresh-1"))], Duration::ZERO);
        let (opened, open) = opener();
        let base = acc.base.clone();
        let done = std::thread::spawn(move || run(sign_in_with(&accounts_client(), &base, open, Duration::from_secs(10), || false)));
        let u = wait_opened(&opened);
        assert_eq!(u.path(), "/oauth2/authorize");
        let redirect = Url::parse(&query(&u, "redirect_uri")).unwrap();
        assert_eq!(redirect.host_str(), Some("127.0.0.1"));
        assert_eq!(redirect.path(), "/callback");
        let state = query(&u, "state");
        let line = browser_get(redirect.port().unwrap(), &format!("/callback?code=the-code&state={state}"));
        assert!(line.contains("200"), "{line}");
        let t = done.join().unwrap().unwrap();
        assert_eq!((t.access.as_str(), t.refresh.as_str()), ("access-1", "refresh-1"));
        assert!(t.expires_at > now_secs() + 800);
        let form = acc.forms.lock().unwrap()[0].clone();
        let f: Vec<(String, String)> = url::form_urlencoded::parse(form.as_bytes()).into_owned().collect();
        let get = |k: &str| f.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap();
        assert_eq!(get("grant_type"), "authorization_code");
        assert_eq!(get("code"), "the-code");
        assert_eq!(get("client_id"), "ols-desktop");
        assert_eq!(get("redirect_uri"), redirect.as_str());
        assert_eq!(challenge_for(&get("code_verifier")), query(&u, "code_challenge"), "the verifier matches the challenge sent");
        // the port is closed once it is done
        assert!(TcpStream::connect(("127.0.0.1", redirect.port().unwrap())).is_err());
    }

    #[test]
    fn wrong_state_ignored_then_real_one_accepted() {
        let acc = fake_accounts(vec![(200, token_json("access-2", "refresh-2"))], Duration::ZERO);
        let (opened, open) = opener();
        let base = acc.base.clone();
        let done = std::thread::spawn(move || run(sign_in_with(&accounts_client(), &base, open, Duration::from_secs(10), || false)));
        let u = wait_opened(&opened);
        let port = Url::parse(&query(&u, "redirect_uri")).unwrap().port().unwrap();
        let state = query(&u, "state");
        // a socket that says nothing must not hold the real answer up
        let _silent = TcpStream::connect(("127.0.0.1", port)).unwrap();
        // another local process, guessing; a favicon; another path
        assert!(browser_get(port, "/callback?code=evil&state=guess").contains("404"));
        assert!(browser_get(port, "/favicon.ico").contains("404"));
        assert!(browser_get(port, &format!("/other?code=evil&state={state}")).contains("404"));
        assert!(browser_get(port, &format!("/callback?code=real&state={state}")).contains("200"));
        let t = done.join().unwrap().unwrap();
        assert_eq!(t.access, "access-2");
        let forms = acc.forms.lock().unwrap();
        assert_eq!(forms.len(), 1, "only the real code was traded");
        assert!(forms[0].contains("code=real"));
    }

    #[test]
    fn times_out_and_closes_port() {
        let acc = fake_accounts(vec![], Duration::ZERO);
        let (opened, open) = opener();
        let base = acc.base.clone();
        let done = std::thread::spawn(move || run(sign_in_with(&accounts_client(), &base, open, Duration::from_millis(400), || false)));
        let u = wait_opened(&opened);
        let port = Url::parse(&query(&u, "redirect_uri")).unwrap().port().unwrap();
        assert_eq!(done.join().unwrap(), Err(SignInError::TimedOut));
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "the port stayed open");
        assert!(acc.forms.lock().unwrap().is_empty());
        assert_eq!(SignInError::TimedOut.code(), "timed_out");
    }

    #[test]
    fn denied_maps_to_denied() {
        let acc = fake_accounts(vec![], Duration::ZERO);
        let (opened, open) = opener();
        let base = acc.base.clone();
        let done = std::thread::spawn(move || run(sign_in_with(&accounts_client(), &base, open, Duration::from_secs(10), || false)));
        let u = wait_opened(&opened);
        let port = Url::parse(&query(&u, "redirect_uri")).unwrap().port().unwrap();
        let state = query(&u, "state");
        assert!(browser_get(port, &format!("/callback?error=access_denied&state={state}")).contains("200"));
        assert_eq!(done.join().unwrap(), Err(SignInError::Denied));
        assert!(acc.forms.lock().unwrap().is_empty());
    }

    #[test]
    fn a_refused_code_and_another_error_are_refused() {
        let acc = fake_accounts(vec![(400, r#"{"error":"invalid_grant"}"#.into())], Duration::ZERO);
        let (opened, open) = opener();
        let base = acc.base.clone();
        let done = std::thread::spawn(move || run(sign_in_with(&accounts_client(), &base, open, Duration::from_secs(10), || false)));
        let u = wait_opened(&opened);
        let port = Url::parse(&query(&u, "redirect_uri")).unwrap().port().unwrap();
        browser_get(port, &format!("/callback?code=old&state={}", query(&u, "state")));
        assert_eq!(done.join().unwrap(), Err(SignInError::Refused("invalid_grant".into())));
        // accounts' other errors (login_required...) are refused, not denied
        let (opened, open) = opener();
        let base = acc.base.clone();
        let done = std::thread::spawn(move || run(sign_in_with(&accounts_client(), &base, open, Duration::from_secs(10), || false)));
        let u = wait_opened(&opened);
        let port = Url::parse(&query(&u, "redirect_uri")).unwrap().port().unwrap();
        browser_get(port, &format!("/callback?error=server_error&state={}", query(&u, "state")));
        assert_eq!(done.join().unwrap(), Err(SignInError::Refused("server_error".into())));
    }

    #[test]
    fn a_newer_sign_in_closes_the_waiting_one() {
        let acc = fake_accounts(vec![], Duration::ZERO);
        let (opened, open) = opener();
        let base = acc.base.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let done = std::thread::spawn(move || run(sign_in_with(&accounts_client(), &base, open, Duration::from_secs(30), move || s.load(Ordering::SeqCst))));
        let u = wait_opened(&opened);
        let port = Url::parse(&query(&u, "redirect_uri")).unwrap().port().unwrap();
        stop.store(true, Ordering::SeqCst);
        assert!(matches!(done.join().unwrap(), Err(SignInError::Refused(_))));
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
        // the command's numbering: only the last begun is current
        let a = begin();
        let b = begin();
        assert!(!current(a) && current(b));
    }

    #[test]
    fn a_browser_that_does_not_open_fails_the_sign_in_at_once() {
        // review M-2: refused now, not after five minutes, and the port is closed
        let acc = fake_accounts(vec![], Duration::ZERO);
        let port = Arc::new(Mutex::new(None));
        let p = port.clone();
        let started = Instant::now();
        let r = run(sign_in_with(
            &accounts_client(),
            &acc.base,
            move |u: &Url| {
                *p.lock().unwrap() = Url::parse(&query(u, "redirect_uri")).unwrap().port();
                Err("no default browser".into())
            },
            Duration::from_secs(30),
            || false,
        ));
        assert!(matches!(&r, Err(SignInError::Refused(_))), "{r:?}");
        assert_eq!(r.unwrap_err().code(), "refused");
        assert!(started.elapsed() < Duration::from_secs(5), "it waited for the browser");
        assert!(TcpStream::connect(("127.0.0.1", port.lock().unwrap().unwrap())).is_err(), "the port stayed open");
        assert!(acc.forms.lock().unwrap().is_empty());
    }

    #[test]
    fn the_listener_serves_a_few_connections_at_once_and_still_takes_the_real_one() {
        // review M-7: a flood of silent sockets starts at most `max` threads; the callback is taken once a place frees
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let conns = Conns::new(2, Duration::from_millis(300));
        let c = conns.clone();
        let done = std::thread::spawn(move || wait_for_callback(listener, "st".into(), Duration::from_secs(20), &|| false, c));
        let silent: Vec<TcpStream> = (0..12).map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap()).collect();
        std::thread::sleep(Duration::from_millis(150));
        assert!(conns.peak.load(Ordering::SeqCst) <= 2, "{} served at once", conns.peak.load(Ordering::SeqCst));
        assert!(browser_get(port, "/callback?code=real&state=st").contains("200"));
        assert_eq!(done.join().unwrap(), Ok("real".to_string()));
        assert!(conns.peak.load(Ordering::SeqCst) <= 2, "{} served at once", conns.peak.load(Ordering::SeqCst));
        drop(silent);
    }

    #[test]
    fn a_client_that_trickles_bytes_loses_its_place_at_the_deadline() {
        // independent review: a byte every 100 ms resets no clock; the one place frees after the timeout
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let conns = Conns::new(1, Duration::from_millis(300));
        let c = conns.clone();
        let done = std::thread::spawn(move || wait_for_callback(listener, "st".into(), Duration::from_secs(20), &|| false, c));
        let trickle = std::thread::spawn(move || {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            for _ in 0..50 {
                if s.write_all(b"G").is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        std::thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        assert!(browser_get(port, "/callback?code=real&state=st").contains("200"));
        assert!(started.elapsed() < Duration::from_secs(3), "the trickling client held the place for {:?}", started.elapsed());
        assert_eq!(done.join().unwrap(), Ok("real".to_string()));
        trickle.join().unwrap();
    }

    #[test]
    fn the_pages_after_the_callback_echo_nothing_from_the_request() {
        let src = include_str!("signin.rs");
        let serve_fn = src.split("fn serve(").nth(1).unwrap().split("fn wait_for_callback").next().unwrap();
        assert!(!serve_fn.contains("format!"), "the answer pages are fixed text");
    }

    #[test]
    fn tokens_never_show_in_debug_output() {
        let t = Tokens { access: "planted-access-77".into(), refresh: "planted-refresh-77".into(), expires_at: 1 };
        let d = format!("{t:?}");
        assert!(!d.contains("planted"), "{d}");
    }
}
