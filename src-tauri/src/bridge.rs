//! The `/api` bridge. The pinned SPA calls its server two ways: relative, same-origin URLs (`fetch("/api/...")`, the
//! account calls) and absolute ones (`fetch(server + "/api/sync/...")` with `Authorization: Bearer`, device sync). In
//! this window the page's origin is the app itself and its CSP keeps `connect-src` to the app, so `bridge.js` (injected
//! before the page's own scripts) hands both kinds to [`api_fetch`], which sends them to the configured server. Only
//! `/api` paths, only that server's origin.
//!
//! Secrets stay on this side: the server's cookies (session, XSRF-TOKEN) live in this process's cookie jar, the XSRF
//! header is added here, and the bearer token comes from a [`TokenStore`]. A page-supplied `Authorization` is always
//! dropped; when the page asked for one, a stored token is sent instead. Tokens live in two slots (`tokens.rs`): the
//! device token (sync's `POST /api/auth/token` and its refreshes, kept in Windows Credential Manager) and the pairing
//! token (`GET /api/pair/{id}`, in memory, made the device token only when the pairing completes: a successful
//! `POST /api/devices` sent with it). The page gets a stand-in for each ([`page_token`]); the stand-in it sends back
//! picks the slot. Ending a session (`DELETE /api/auth/session`, `POST /api/auth/logout` with a bearer) or a 401 for a
//! token forgets that slot, and the device's credential is deleted; so does the account's Sign out (a cookie logout
//! while the jar holds a session), which also ends sync's session. Every answer is searched for every token this run
//! has held, which is replaced with its stand-in before the page sees it. Bodies travel as base64 both ways, so files
//! and form data keep their bytes.
//!
//! Sync's 401 (Ruling 2026-12-01): a sync call refused with this computer's own sign-in (a plain 401, no body: a sign-out,
//! a password change, "sign out everywhere") forgets that sign-in (token and cookies) and calls the session-ended hook
//! (sign in again; nothing erased).
//!
//! Unlink (owner decision 2026-12-05, issue #29): this computer's device unlinked **from another device** erases this
//! computer's data; the person's own Sign out here keeps it. The server says which: every call and every refresh of a
//! sign-in whose device was unlinked from elsewhere answers 401 `device_unlinked` (onelifestack-app #791, API.md
//! Errors), even when that sign-in had already ended, for as long as it would still have been valid; this computer
//! unlinking itself gets a plain 401. So a `device_unlinked` on any call carrying this computer's sign-in, or on its
//! refresh, calls the unlinked hook (revoke.rs: the erase): a lost computer erases as soon as it is back online, with
//! no sign-in needed. Nothing else erases: never a 404 `not_found` (the server answers a missing route the same) and
//! never a device missing from a list. As a guard, before the page's own `DELETE /api/devices/{this computer's id}` or
//! any sign-out call goes out, the bridge keeps that id as "signed out here" (the self sign-out mark, Credential
//! Manager, so a crash between the unlink and the logout still counts); while the mark is set, or a sign-out of this
//! computer is on its way, a `device_unlinked` only signs out. The answer that started the erase never reaches the page
//! (it fails as "network"); one that started none reaches it as a plain 401 (issue #36 ruling 5: the web app erases on
//! `device_unlinked`). An erase is kept as pending before any token goes (ruling 1). The mark goes when another device
//! id is learnt, when the device is seen still there after the sign-out, and with the erase.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::account::{Account, Bearer};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use reqwest::cookie::{CookieStore, Jar};
use serde::{Deserialize, Serialize};
use url::Url;

pub use crate::tokens::{page_token, MemoryTokenStore, Slot, TokenStore, HELD};

/// Builds talk to My Digital Well Being's production address (owner, 14 Dec 2026; debug builds: unless `OLS_API_BASE`
/// says otherwise, e.g. the homelab snapshot https://wellbeing.dev.onelifestack.com).
pub const DEFAULT_API_BASE: &str = "https://wellbeing.onelifestack.com";
/// The script the window runs before the SPA; [`bridge_script`] fills in the server's origin.
const BRIDGE_JS: &str = include_str!("bridge.js");
const ORIGIN_SLOT: &str = "__OLS_SERVER_ORIGIN__";

/// Request headers the page may set; everything else (Cookie, Authorization, Host, Origin...) is dropped.
/// `X-Pair-Secret` is the page's own one-time pairing secret (the new device's poll needs it).
const PASS_REQUEST: &[&str] = &["accept", "content-type", "x-xsrf-token", "x-pair-secret"];
/// Response headers the page sees. Set-Cookie never does. `Date` is the server's clock (the SPA's device re-bind uses it).
const PASS_RESPONSE: &[&str] = &["content-type", "cache-control", "retry-after", "location", "content-disposition", "date"];
const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];
const SIGN_IN_PATH: &str = "/api/auth/token";
const REFRESH_PATH: &str = "/api/auth/token/refresh";
const PAIR_PREFIX: &str = "/api/pair/";
const SIGN_OUT_PATH: &str = "/api/auth/session";
const LOGOUT_PATH: &str = "/api/auth/logout";
/// a browser's trade of its pairing token for a cookie session: the token is spent after it
const TRADE_PATH: &str = "/api/auth/token/session";
const DEVICES_PATH: &str = "/api/devices";
const PAIR_PATH: &str = "/api/pair";
/// How long the best-effort end of a late session may take.
const LATE_END_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the end of sync's session after the account's Sign out may take (in the background).
const ACCOUNT_END_TIMEOUT: Duration = Duration::from_secs(2);

/// The path as a server would route it: percent-decoded, without `;` parameters or trailing slashes. Used to
/// recognise the token calls however the page spells them.
fn canonical_path(path: &str) -> String {
    let decoded = percent_encoding::percent_decode_str(path).decode_utf8_lossy();
    let mut p: String = decoded.split('/').map(|seg| seg.split(';').next().unwrap_or("")).collect::<Vec<_>>().join("/");
    while p.len() > 1 && p.ends_with('/') {
        p.pop();
    }
    p
}

/// `/api/pair/{id}`: the new device's poll (the one that mints a token once).
fn is_pair_poll(canonical: &str) -> bool {
    canonical.strip_prefix(PAIR_PREFIX).is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

/// A call whose successful answer carries a bearer token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenCall {
    /// `POST /api/auth/token`: sync's sign-in, a device token
    SignIn,
    /// `POST /api/auth/token/refresh`: a new token for the slot whose token was sent
    Refresh,
    /// `GET /api/pair/{id}`: the new device's side of pairing, a pairing token
    PairPoll,
}

pub fn token_call(method: &reqwest::Method, path: &str) -> Option<TokenCall> {
    let p = canonical_path(path);
    match *method {
        reqwest::Method::POST if p == SIGN_IN_PATH => Some(TokenCall::SignIn),
        reqwest::Method::POST if p == REFRESH_PATH => Some(TokenCall::Refresh),
        reqwest::Method::GET if is_pair_poll(&p) => Some(TokenCall::PairPoll),
        _ => None,
    }
}

pub fn carries_token(method: &reqwest::Method, path: &str) -> bool {
    token_call(method, path).is_some()
}

/// The server answers HEAD with the GET handler, so a HEAD on the pairing poll would mint the token without a body to
/// take it from. The bridge answers it itself: 405, never sent.
pub fn refused_head(method: &reqwest::Method, path: &str) -> bool {
    *method == reqwest::Method::HEAD && is_pair_poll(&canonical_path(path))
}

/// A call that ends the session of the bearer it carries: the SPA's "stop syncing" (`DELETE /api/auth/session`) and
/// `POST /api/auth/logout` (with a bearer: the pairing page's `endTokenSession`).
pub fn ends_session(method: &reqwest::Method, path: &str) -> bool {
    let p = canonical_path(path);
    (*method == reqwest::Method::DELETE && p == SIGN_OUT_PATH) || (*method == reqwest::Method::POST && p == LOGOUT_PATH)
}

/// A browser's trade of an app token for a cookie session: a pairing token is spent by it.
fn spends_token(method: &reqwest::Method, path: &str) -> bool {
    *method == reqwest::Method::POST && canonical_path(path) == TRADE_PATH
}

/// Calls a signed-out device makes (API.md: public, or the new device's side of pairing): they never get this
/// computer's token as an account session. Sign-in, sign-up, password reset, e-mail checks, the trade, a new pairing,
/// its poll and its `ready`.
fn public_call(method: &reqwest::Method, path: &str) -> bool {
    let p = canonical_path(path);
    const PUBLIC: &[&str] = &[
        "/api/auth/login", "/api/auth/register", "/api/auth/token", "/api/auth/token/session", "/api/auth/forgot-password",
        "/api/auth/reset-password", "/api/auth/verify-email", "/api/auth/registration",
    ];
    if PUBLIC.contains(&p.as_str()) || (*method == reqwest::Method::POST && p == PAIR_PATH) || is_pair_poll(&p) {
        return true;
    }
    // POST /api/pair/{id}/ready: the new device's step (claim, claimer, reveal and approve are the signed-in device's)
    p.strip_prefix(PAIR_PREFIX).and_then(|rest| rest.strip_suffix("/ready")).is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

/// `POST /api/devices` (register) and `POST /api/pair` (a new device's pairing) name the device's kind.
fn names_kind(method: &reqwest::Method, path: &str) -> bool {
    let p = canonical_path(path);
    *method == reqwest::Method::POST && (p == DEVICES_PATH || p == PAIR_PATH)
}

/// The pinned SPA says `kind: "web"` wherever it runs; this is a desktop. Only a JSON object whose `kind` is exactly
/// `"web"` changes; anything else goes as it came.
pub fn desktop_kind(body: &[u8]) -> Vec<u8> {
    match serde_json::from_slice::<serde_json::Value>(body) {
        Ok(serde_json::Value::Object(mut o)) if o.get("kind").and_then(|k| k.as_str()) == Some("web") => {
            o.insert("kind".into(), serde_json::Value::String("desktop".into()));
            serde_json::to_vec(&o).unwrap_or_else(|_| body.to_vec())
        }
        _ => body.to_vec(),
    }
}

/// The page's own bearer value (`Authorization: Bearer <x>`), which is a stand-in at best.
fn page_bearer(h: &[(String, String)]) -> Option<String> {
    h.iter().find(|(k, _)| k.eq_ignore_ascii_case("authorization")).and_then(|(_, v)| {
        let v = v.trim();
        v.get(..7).filter(|p| p.eq_ignore_ascii_case("bearer ")).map(|_| v[7..].trim().to_string())
    })
}

/// A value shaped like a stand-in this side hands the page (`held-by-the-app…`, or a JWT's header and claims with
/// `held-by-the-app` for its signature), as opposed to a made-up bearer.
pub fn is_stand_in(v: &str) -> bool {
    v.starts_with(HELD) || v.rsplit_once('.').is_some_and(|(head, sig)| sig == HELD && head.split('.').count() == 2)
}

/// Which slot a page bearer asks for: exactly the stand-in of the token a slot holds now (the device's also answers to
/// the pairing stand-in it was promoted from). Anything else (a pairing that ended, a made-up value, a stand-in of a
/// token that is gone) gets no slot's token, so a stale stand-in can never act for, or sign out, the sync session.
/// (Signed in through accounts, a stand-in of a token that is gone carries the account's token instead, except on
/// calls that end a session or carry a token: `Bridge::send`, review I-3.)
pub fn bearer_slot(page: &str, pairing: Option<&str>, device: &[String]) -> Option<Slot> {
    if pairing == Some(page) {
        Some(Slot::Pairing)
    } else if device.iter().any(|d| d == page) {
        Some(Slot::Device)
    } else {
        None
    }
}

fn replace_bytes(hay: &[u8], needle: &[u8], with: &[u8]) -> Vec<u8> {
    if needle.is_empty() || hay.len() < needle.len() {
        return hay.to_vec();
    }
    let mut out = Vec::with_capacity(hay.len());
    let mut i = 0;
    while i < hay.len() {
        if hay[i..].starts_with(needle) {
            out.extend_from_slice(with);
            i += needle.len();
        } else {
            out.push(hay[i]);
            i += 1;
        }
    }
    out
}

fn contains_bytes(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

/// What to look for in an answer: each token, then a JWT's signature on its own (shorter ones are not looked for).
fn needles(secrets: &[(String, String)]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut out = Vec::new();
    for (secret, stand_in) in secrets {
        if secret.is_empty() {
            continue;
        }
        out.push((secret.as_bytes().to_vec(), stand_in.as_bytes().to_vec()));
    }
    for (secret, _) in secrets {
        let parts: Vec<&str> = secret.split('.').collect();
        if parts.len() == 3 && parts[2].len() >= 16 {
            out.push((parts[2].as_bytes().to_vec(), HELD.as_bytes().to_vec()));
        }
    }
    out
}

/// The base64 and base64url forms of each token, at each of the three byte alignments it can have inside a longer
/// encoded value (only the characters the token alone decides). Tokens shorter than 16 bytes are not looked for.
/// (Percent-encoded forms are found by decoding the answer instead: encoders differ in what they escape.)
fn encoded_needles(secrets: &[(String, String)]) -> Vec<Vec<u8>> {
    use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
    let mut out: Vec<Vec<u8>> = Vec::new();
    for (secret, _) in secrets {
        if secret.len() < 16 {
            continue;
        }
        for k in 0..3usize {
            let mut bytes = vec![0u8; k];
            bytes.extend_from_slice(secret.as_bytes());
            let start = [0, 2, 3][k];
            let full = bytes.len() / 3 * 4;
            for enc in [STANDARD_NO_PAD.encode(&bytes), URL_SAFE_NO_PAD.encode(&bytes)] {
                if full > start + 8 {
                    out.push(enc.as_bytes()[start..full].to_vec());
                }
            }
        }
    }
    out.retain(|n| !n.is_empty());
    out.dedup();
    out
}

/// Every token this run has held, replaced by its stand-in wherever it appears in an answer (body and headers), on
/// every status. Fails closed: a body that still holds one afterwards, as it is or encoded (base64, base64url,
/// percent-encoded), reaches the page empty; such a header is dropped.
pub fn redact_values(body: &[u8], headers: Vec<(String, String)>, secrets: &[(String, String)]) -> (Vec<u8>, Vec<(String, String)>) {
    let n = needles(secrets);
    let raw: Vec<Vec<u8>> = n.iter().map(|(needle, _)| needle.clone()).collect();
    let encoded = encoded_needles(secrets);
    // after the replacing: anything of a token left, as it is, encoded, or once percent-decoded
    let left = |v: &[u8]| {
        let decoded: Vec<u8> = percent_encoding::percent_decode(v).collect();
        raw.iter().chain(&encoded).any(|needle| contains_bytes(v, needle)) || raw.iter().any(|needle| contains_bytes(&decoded, needle))
    };
    let mut b = body.to_vec();
    for (needle, with) in &n {
        if contains_bytes(&b, needle) {
            b = replace_bytes(&b, needle, with);
        }
    }
    if left(&b) {
        b = Vec::new();
    }
    let headers = headers
        .into_iter()
        .filter_map(|(k, v)| {
            let mut v = v.into_bytes();
            for (needle, with) in &n {
                v = replace_bytes(&v, needle, with);
            }
            let gone = left(&v);
            String::from_utf8(v).ok().filter(|_| !gone).map(|v| (k, v))
        })
        .collect();
    (b, headers)
}

#[derive(Debug, PartialEq, Eq)]
pub enum BridgeError {
    BadBase(String),
    BadPath(String),
    BadMethod(String),
    BadBody,
}
impl std::fmt::Display for BridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadBase(s) => write!(f, "server address not allowed: {s}"),
            Self::BadPath(s) => write!(f, "only /api/ paths on the configured server go through the bridge: {s}"),
            Self::BadMethod(s) => write!(f, "method not allowed: {s}"),
            Self::BadBody => write!(f, "request body is not base64"),
        }
    }
}

/// A server address: https, or http to this computer only (a local dev server). No path, query or user info.
pub fn parse_base(s: &str) -> Result<Url, BridgeError> {
    let bad = || BridgeError::BadBase(s.to_string());
    let u = Url::parse(s.trim()).map_err(|_| bad())?;
    let local = matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    let scheme_ok = u.scheme() == "https" || (u.scheme() == "http" && local);
    if !scheme_ok || u.host_str().is_none() || !u.username().is_empty() || u.password().is_some() {
        return Err(bad());
    }
    if u.path() != "/" || u.query().is_some() || u.fragment().is_some() {
        return Err(bad());
    }
    Ok(u)
}

/// The override when it is set and valid, else [`DEFAULT_API_BASE`]. (A Settings field comes with sign-in, phase 2.)
pub fn resolve_base(env: Option<&str>) -> Url {
    env.and_then(|s| parse_base(s).ok())
        .unwrap_or_else(|| parse_base(DEFAULT_API_BASE).expect("default base is valid"))
}

/// `OLS_API_BASE`, read in debug builds only: a release build always talks to its built-in server.
pub fn base_override() -> Option<String> {
    #[cfg(debug_assertions)]
    {
        std::env::var("OLS_API_BASE").ok()
    }
    #[cfg(not(debug_assertions))]
    {
        None
    }
}

/// The server URL for a page path. Only `/api` and below, with no tricks that could leave the server or the prefix.
pub fn target_url(base: &Url, path_and_query: &str) -> Result<Url, BridgeError> {
    let bad = || BridgeError::BadPath(path_and_query.to_string());
    let path = path_and_query.split(['?', '#']).next().unwrap_or("");
    if !(path == "/api" || path.starts_with("/api/")) || path.contains('\\') || path_and_query.contains('#') {
        return Err(bad());
    }
    let lower = path.to_ascii_lowercase();
    // no `.`/`..` segments and no empty ones inside the path (`//`; a trailing `/` is fine), so the path means one
    // thing to this side and to the server
    let inner = path.trim_end_matches('/');
    let odd_segment = inner.split('/').skip(1).any(|seg| seg == ".." || seg == "." || seg.is_empty());
    if odd_segment || lower.contains("%2e") || lower.contains("%2f") || lower.contains("%5c") {
        return Err(bad());
    }
    let u = base.join(path_and_query).map_err(|_| bad())?;
    if u.origin() != base.origin() || !(u.path() == "/api" || u.path().starts_with("/api/")) {
        return Err(bad());
    }
    Ok(u)
}

/// What the page asked for: a same-origin path (`/api/...`) or an absolute URL. An absolute URL must begin with exactly
/// the server's origin and a `/` (so no user info, other port, scheme or host can slip in), and its path then passes
/// the same checks as a relative one.
pub fn resolve_target(base: &Url, requested: &str) -> Result<Url, BridgeError> {
    if requested.starts_with('/') && !requested.starts_with("//") {
        return target_url(base, requested);
    }
    let origin = base.origin().ascii_serialization();
    match requested.strip_prefix(origin.as_str()) {
        Some(rest) if rest.starts_with('/') && !rest.starts_with("//") => target_url(base, rest),
        _ => Err(BridgeError::BadPath(requested.to_string())),
    }
}

pub fn check_method(m: &str) -> Result<reqwest::Method, BridgeError> {
    let up = m.to_ascii_uppercase();
    if !METHODS.contains(&up.as_str()) {
        return Err(BridgeError::BadMethod(m.to_string()));
    }
    reqwest::Method::from_bytes(up.as_bytes()).map_err(|_| BridgeError::BadMethod(m.to_string()))
}

pub fn request_headers(h: &[(String, String)]) -> Vec<(String, String)> {
    h.iter()
        .filter(|(k, _)| PASS_REQUEST.contains(&k.to_ascii_lowercase().as_str()))
        .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
        .collect()
}

/// The page sent a bearer of its own: it wants an authorized call, which gets the stored token instead.
pub fn wants_bearer(h: &[(String, String)]) -> bool {
    h.iter().any(|(k, v)| k.eq_ignore_ascii_case("authorization") && v.trim_start().to_ascii_lowercase().starts_with("bearer "))
}

pub fn response_headers<'a>(h: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<(String, String)> {
    h.filter(|(k, _)| PASS_RESPONSE.contains(&k.to_ascii_lowercase().as_str()))
        .map(|(k, v)| (k.to_ascii_lowercase(), v.to_string()))
        .collect()
}

/// The server's answer, read whole (the page's headers only).
struct Answer {
    status: reqwest::StatusCode,
    headers: Vec<(String, String)>,
    bytes: Vec<u8>,
}

/// Reads an answer whole; no answer, or a body cut short, is "no answer" (the page's offline path).
async fn read_answer(res: Result<reqwest::Response, reqwest::Error>) -> Result<Answer, ()> {
    let res = res.map_err(|_| ())?;
    let status = res.status();
    let headers = response_headers(res.headers().iter().filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str(), v))));
    let bytes = res.bytes().await.map_err(|_| ())?.to_vec();
    Ok(Answer { status, headers, bytes })
}

/// The XSRF-TOKEN value from a `Cookie` header (`a=b; XSRF-TOKEN=c`).
pub fn xsrf_token(cookie_header: &str) -> Option<String> {
    cookie_header
        .split(';')
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, _)| *k == "XSRF-TOKEN")
        .map(|(_, v)| v.to_string())
        .filter(|v| !v.is_empty())
}

/// A successful answer to a token call: the body the page may see (with the stand-in for `slot`), and the token to
/// keep. Fails closed: an answer that isn't a JSON object reaches the page empty; a `token` that isn't a non-empty
/// string becomes null. An object without `token` (a pairing poll that isn't done yet) passes unchanged.
pub fn redact_token_answer(body: &[u8], stand_in: impl FnOnce(&str) -> String) -> (Vec<u8>, Option<String>) {
    let mut v = match serde_json::from_slice::<serde_json::Value>(body) {
        Ok(v @ serde_json::Value::Object(_)) => v,
        _ => return (Vec::new(), None),
    };
    let Some(t) = v.get("token") else { return (body.to_vec(), None) };
    let token = t.as_str().filter(|t| !t.is_empty()).map(str::to_string);
    v["token"] = match &token {
        Some(t) => serde_json::Value::String(stand_in(t)),
        None => serde_json::Value::Null,
    };
    (serde_json::to_vec(&v).unwrap_or_default(), token)
}

/// The bridge script with the server's origin in it, as a JSON string literal.
pub fn bridge_script(base: &Url) -> String {
    let origin = serde_json::to_string(&base.origin().ascii_serialization()).expect("a string serializes");
    BRIDGE_JS.replace(ORIGIN_SLOT, &origin)
}

#[derive(Debug, Deserialize)]
pub struct ApiRequest {
    pub method: String,
    /// `/api/...` (same origin) or `https://server/api/...`
    pub url: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// base64
    pub body: Option<String>,
    /// the page's `credentials` mode; `"omit"` sends no cookies from the jar and keeps none from the answer
    #[serde(default)]
    pub credentials: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ApiResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// base64
    pub body: String,
}

fn http_client(jar: Option<Arc<Jar>>) -> reqwest::Client {
    let mut b = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("OneLifeStack-desktop/", env!("CARGO_PKG_VERSION")));
    if let Some(jar) = jar {
        b = b.cookie_provider(jar);
    }
    b.build().expect("http client")
}

pub struct Bridge {
    base: Url,
    jar: Arc<Jar>,
    /// with the cookie jar
    client: reqwest::Client,
    /// without it: `credentials: "omit"`, and the late sign-out
    bare: reqwest::Client,
    /// sync's token: Credential Manager in the app (`tokens::device_store`)
    device: Box<dyn TokenStore>,
    /// pairing's token, until the pairing completes
    pairing: MemoryTokenStore,
    /// numbers the stand-ins of pairing tokens that are not JWTs, so no two pairings share one
    pairings: AtomicU64,
    /// bumped whenever the pairing slot ends; a refresh of the pairing token stores only if none happened since
    pairing_ends: AtomicU64,
    /// every token this run has held (with its stand-in), so no answer can carry one to the page
    seen: Mutex<Vec<(String, String)>>,
    /// bumped by every sign-out of the device slot; a token call stores its token only if none happened since it started
    sign_outs: AtomicU64,
    /// makes "check the count, then store" one step against a sign-out
    signed_out: Mutex<()>,
    /// called when sync's calls are refused with this computer's sign-in on them (401): the session ended (signed out
    /// elsewhere, a password change, or an unlink). Its token and cookies are forgotten here; the app
    /// reloads the start page to sign in again, and erases nothing (revoke::sign_in_again)
    session_ended: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>,
    /// this computer's device id on the server, learnt from its registration and the device list (`current`): the one
    /// an unlink is judged on
    device_id: Box<dyn TokenStore>,
    /// the account this computer's device was registered with (Credential Manager in the app): an unlink is judged only
    /// on that account's own answers (another account's list never has this device)
    paired_account: Box<dyn TokenStore>,
    /// the self sign-out mark: the device id this computer itself unlinked or signed out from (Credential Manager in the
    /// app, kept before the call goes out): that device gone erases nothing
    signed_out_here: Box<dyn TokenStore>,
    /// called when the unlink of this computer's device from somewhere else is seen: the erase (revoke.rs)
    unlinked: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>,
    /// called once that unlink is judged an erase, before any token goes: keeps the erase as pending (revoke.rs,
    /// issue #36 ruling 1), so a crash before the erase still erases at the next start
    erase_pending: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>,
    /// tests only: this bridge reads as shut by an erase, without the process-wide flag every other test shares
    #[cfg(test)]
    shut_here: std::sync::atomic::AtomicBool,
    /// bumped by every sign-out of this computer that sets the mark (issue #29)
    marks: AtomicU64,
    /// how many of those are on their way now: a list answered meanwhile may predate the unlink
    marking: AtomicU64,
    /// the account signed in here now (its `GET /api/auth/me`, sign-in or sign-up answer); goes with the sign-in
    account: Mutex<Option<String>>,
    /// bumped when a call that ends a session starts (a logout, a session's end): a sync call's 401 that comes back
    /// after one started is that sign-out's doing, not a revoke
    endings: AtomicU64,
    /// the sign-in through accounts (account.rs, plan p1c): its access token goes on the page's account calls
    signin: OnceLock<Arc<Account>>,
}

/// A sign-out of this computer on its way (counted while it lives).
struct Marking<'a>(&'a AtomicU64);
impl<'a> Marking<'a> {
    fn start(n: &'a AtomicU64) -> Self {
        n.fetch_add(1, Ordering::SeqCst);
        Marking(n)
    }
}
impl Drop for Marking<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Sync's calls: the relay (batches, presence), wellbeing's everyday log and presence (`/api/everyday/…`, issue #28 M1)
/// and the device list. A 401 on one of them with this computer's sign-in on it means this device is no longer the
/// account's.
pub fn is_sync_call(path: &str) -> bool {
    let p = canonical_path(path);
    p.starts_with("/api/relay/") || p.starts_with("/api/everyday/") || p == DEVICES_PATH || p.starts_with("/api/devices/")
}

impl Bridge {
    pub fn new(base: Url) -> Self {
        Self::with_store(base, Box::new(MemoryTokenStore::default()))
    }
    pub fn with_store(base: Url, device: Box<dyn TokenStore>) -> Self {
        Self::with_stores(base, device, Box::new(MemoryTokenStore::default()))
    }
    /// With the device id kept too (Credential Manager in the app).
    pub fn with_stores(base: Url, device: Box<dyn TokenStore>, device_id: Box<dyn TokenStore>) -> Self {
        Self::with_account_store(base, device, device_id, Box::new(MemoryTokenStore::default()))
    }
    /// With the account the device was paired with kept too (Credential Manager in the app).
    pub fn with_account_store(base: Url, device: Box<dyn TokenStore>, device_id: Box<dyn TokenStore>, paired_account: Box<dyn TokenStore>) -> Self {
        Self::with_all_stores(base, device, device_id, paired_account, Box::new(MemoryTokenStore::default()))
    }
    /// With the self sign-out mark kept too (Credential Manager in the app, issue #29).
    pub fn with_all_stores(
        base: Url,
        device: Box<dyn TokenStore>,
        device_id: Box<dyn TokenStore>,
        paired_account: Box<dyn TokenStore>,
        signed_out_here: Box<dyn TokenStore>,
    ) -> Self {
        let jar = Arc::new(Jar::default());
        let seen = device.get().map(|t| vec![(t.clone(), page_token(&t, Slot::Device))]).unwrap_or_default();
        Self {
            base,
            jar: jar.clone(),
            client: http_client(Some(jar)),
            bare: http_client(None),
            device,
            pairing: MemoryTokenStore::default(),
            pairings: AtomicU64::new(0),
            pairing_ends: AtomicU64::new(0),
            seen: Mutex::new(seen),
            sign_outs: AtomicU64::new(0),
            signed_out: Mutex::new(()),
            session_ended: std::sync::OnceLock::new(),
            device_id,
            paired_account,
            signed_out_here,
            unlinked: std::sync::OnceLock::new(),
            erase_pending: std::sync::OnceLock::new(),
            #[cfg(test)]
            shut_here: std::sync::atomic::AtomicBool::new(false),
            marks: AtomicU64::new(0),
            marking: AtomicU64::new(0),
            account: Mutex::new(None),
            endings: AtomicU64::new(0),
            signin: OnceLock::new(),
        }
    }
    pub fn base(&self) -> &Url {
        &self.base
    }

    /// The sign-in through accounts (set once, at start).
    pub fn set_signin(&self, a: Arc<Account>) {
        // a refreshed session that can't be kept (Credential Manager refused its refresh token) ends on the server
        if let Ok(url) = target_url(&self.base, SIGN_OUT_PATH) {
            let client = self.bare.clone();
            a.on_orphan(Box::new(move |token| {
                let (client, url) = (client.clone(), url.clone());
                tauri::async_runtime::spawn(async move {
                    let _ = client.delete(url).header("authorization", format!("Bearer {token}")).timeout(ACCOUNT_END_TIMEOUT).send().await;
                });
            }));
        }
        let _ = self.signin.set(a);
    }

    pub fn signin(&self) -> Option<&Arc<Account>> {
        self.signin.get()
    }

    /// The account signed in through accounts, as `GET /api/auth/me` answers it with its access token: its email.
    pub async fn account_email(&self) -> Option<String> {
        let a = self.signin.get()?;
        let marks_before = (self.marking.load(Ordering::SeqCst) == 0).then(|| self.marks.load(Ordering::SeqCst));
        let token = match a.bearer().await {
            Bearer::Token(t) => t,
            // its refresh answered device_unlinked (issue #29): as on a page's call, the erase, or a sign-out. Judged (and
            // an erase kept as pending) before the sign-in is forgotten (issue #36 ruling 1)
            Bearer::Unlinked => {
                let erase = self.device_unlinked(marks_before);
                a.forget();
                if erase {
                    self.erase_now();
                } else {
                    self.forget_sign_in();
                    if let Some(f) = self.session_ended.get() {
                        f();
                    }
                }
                return None;
            }
            _ => return None,
        };
        let url = target_url(&self.base, "/api/auth/me").ok()?;
        let res = self.bare.get(url).header("authorization", format!("Bearer {token}")).header("accept", "application/json").send().await.ok()?;
        let status = res.status();
        let body = res.bytes().await.ok()?;
        // its own answer says device_unlinked (issue #36 ruling 1), on the token still held: judged and kept as pending
        // before the sign-in goes, as on the page's calls
        if status == reqwest::StatusCode::UNAUTHORIZED && crate::signin::is_device_unlinked(401, &body) && a.held_access().as_deref() == Some(token.as_str()) {
            let erase = self.device_unlinked(marks_before);
            a.forget();
            if erase {
                self.erase_now();
            } else {
                self.forget_sign_in();
                if let Some(f) = self.session_ended.get() {
                    f();
                }
            }
            return None;
        }
        if !status.is_success() {
            return None;
        }
        self.learn_account(&body);
        serde_json::from_slice::<serde_json::Value>(&body).ok()?.get("email")?.as_str().map(str::to_string)
    }

    /// Signs the account out: the server's session first (`DELETE /api/auth/session` with the access token, refreshed
    /// when it has lapsed; that also ends its refresh token), then the tokens here, whatever the server answered (offline
    /// the session stays listed in Signed-in devices until ended there). The cookies go too.
    pub async fn sign_out_account(&self) {
        let Some(a) = self.signin.get() else { return };
        // a sign-out on this computer: its device gone after this is no unlink from elsewhere (issue #29)
        self.marks.fetch_add(1, Ordering::SeqCst);
        let _marking = Marking::start(&self.marking);
        self.mark_signed_out_here();
        self.endings.fetch_add(1, Ordering::SeqCst);
        if let (Some(token), Ok(url)) = (a.bearer().await.token(), target_url(&self.base, SIGN_OUT_PATH)) {
            let _ = self.bare.delete(url).header("authorization", format!("Bearer {token}")).timeout(LATE_END_TIMEOUT).send().await;
        }
        a.forget();
        self.clear_cookies();
        *self.account.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// What to do when this computer's sign-in is refused on sync (set once, at start): lock and ask to sign in.
    pub fn on_session_ended(&self, f: Box<dyn Fn() + Send + Sync>) {
        let _ = self.session_ended.set(f);
    }

    /// `DELETE /api/devices/{id}` for this computer's own device id (however the page spells the path).
    fn unlinks_this_device(&self, method: &reqwest::Method, path: &str) -> bool {
        if *method != reqwest::Method::DELETE {
            return false;
        }
        let p = canonical_path(path);
        let Some(id) = p.strip_prefix(DEVICES_PATH).and_then(|r| r.strip_prefix('/')) else { return false };
        !id.is_empty() && self.device_id.get().as_deref() == Some(id)
    }

    /// What to do when this computer's device is seen unlinked from somewhere else (set once, at start): the erase.
    pub fn on_unlinked(&self, f: Box<dyn Fn() + Send + Sync>) {
        let _ = self.unlinked.set(f);
    }

    /// How to keep an erase as pending before any token goes (set once, at start: revoke's pending mark).
    pub fn on_erase_pending(&self, f: Box<dyn Fn() + Send + Sync>) {
        let _ = self.erase_pending.set(f);
    }

    /// The self sign-out mark: this computer's device id as "signed out here", kept before the unlink or sign-out call
    /// goes out (so a crash right after it still counts). Nothing to mark before a device id is known. False when the
    /// mark couldn't be kept (Credential Manager refused it).
    fn mark_signed_out_here(&self) -> bool {
        let Some(id) = self.device_id.get() else { return true };
        if self.signed_out_here.get().as_deref() != Some(id.as_str()) {
            self.signed_out_here.set(Some(id.clone()));
        }
        self.signed_out_here.get().as_deref() == Some(id.as_str())
    }

    /// The device id the self sign-out mark names (none: no sign-out here since the device was registered).
    pub fn signed_out_here(&self) -> Option<String> {
        self.signed_out_here.get()
    }

    /// A new sign-in through accounts finished (perhaps as another account): who is signed in isn't known until its own
    /// `/api/auth/me`, so no device list is judged on the account before (issue #29: never erase on a switch).
    pub fn account_signed_in(&self) {
        *self.account.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    fn signed_in_account(&self) -> Option<String> {
        self.account.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// An account answer (`/api/auth/me`, a sign-in, a sign-up) on this computer's sign-in: who is signed in here.
    fn learn_account(&self, body: &[u8]) {
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else { return };
        if let (Some(id), Some(_)) = (v.get("id").and_then(|i| i.as_str()), v.get("email").and_then(|e| e.as_str())) {
            if !id.is_empty() {
                *self.account.lock().unwrap_or_else(|p| p.into_inner()) = Some(id.to_string());
            }
        }
    }

    /// This computer's device id as last learnt (none before its first registration or list).
    pub fn device_id(&self) -> Option<String> {
        self.device_id.get()
    }

    /// An erase runs (revoke.rs): the bridge sends nothing, and an answer to a call already on its way when it started
    /// stores nothing, since forget_all may have run already (review of PR #38, 4).
    fn wiping(&self) -> bool {
        #[cfg(test)]
        if self.shut_here.load(Ordering::SeqCst) {
            return true;
        }
        crate::revoke::wiping()
    }

    fn learn_device_id(&self, id: &str) {
        if self.wiping() {
            return;
        }
        if !id.is_empty() && self.device_id.get().as_deref() != Some(id) {
            self.device_id.set(Some(id.to_string()));
        }
        // another device is this computer's now: the mark of the old one has done its work
        if !id.is_empty() && self.signed_out_here.get().is_some_and(|m| m != id) {
            self.signed_out_here.set(None);
        }
    }

    /// Registered (or re-bound): the device, and the account it now belongs to (a different account registering this
    /// computer, after the page's own sign-out and sign-in, replaces both). Nothing is erased.
    fn learn_registration(&self, id: &str) {
        if self.wiping() {
            return;
        }
        self.learn_device_id(id);
        if let Some(a) = self.signed_in_account() {
            if self.paired_account.get().as_deref() != Some(a.as_str()) {
                self.paired_account.set(Some(a));
            }
        }
    }

    /// No sign-out of this computer on its way now, and none since `marks_before` was taken (none: one was on its way
    /// when the call started): an answer to that call can't be a sign-out's doing.
    fn settled(&self, marks_before: Option<u64>) -> bool {
        marks_before.is_some_and(|m| m == self.marks.load(Ordering::SeqCst) && self.marking.load(Ordering::SeqCst) == 0)
    }

    /// The server answered a call or a refresh carrying this computer's sign-in with 401 `device_unlinked` (issue #29,
    /// onelifestack-app #791): this computer's device was unlinked from another device. An erase unless this computer
    /// signed out here: the self sign-out mark is set, or a sign-out of this computer was on its way during the call
    /// (`marks_before`, see [`Self::settled`]). True when it is an erase: then it is kept as pending now, before the
    /// caller forgets any token, and the caller then calls [`Self::erase_now`] (issue #36 ruling 1). False: the caller
    /// signs out, as for a plain 401.
    fn device_unlinked(&self, marks_before: Option<u64>) -> bool {
        if let Some(m) = self.signed_out_here.get() {
            eprintln!("bridge: device_unlinked after a sign-out here (device {m}); nothing erased, the page asks to sign in");
            return false;
        }
        if !self.settled(marks_before) {
            eprintln!("bridge: device_unlinked while this computer was signing out; nothing erased");
            return false;
        }
        eprintln!("bridge: this computer's device was unlinked from another device (device_unlinked); erasing this computer's data");
        if let Some(f) = self.erase_pending.get() {
            f();
        }
        true
    }

    /// The erase [`Self::device_unlinked`] judged and kept as pending, once the caller has forgotten the tokens.
    fn erase_now(&self) {
        if let Some(f) = self.unlinked.get() {
            f();
        }
    }

    /// Everything the bridge holds for this server goes (the erase, revoke.rs): the sign-in through accounts (its
    /// session ended on the server in the background, best effort), sync's token, a pairing's, the cookies, the device
    /// id, the account it was registered with and the self sign-out mark.
    pub fn forget_all(&self) {
        if let Some(a) = self.signin.get() {
            let access = a.held_access();
            a.forget();
            if let Some(t) = access {
                self.end_session_later(t);
            }
        }
        self.forget_sign_in();
        self.device_id.set(None);
        self.paired_account.set(None);
        self.signed_out_here.set(None);
    }

    /// A device list (`DeviceView[]`) answered on this computer's own sign-in: learns the id of the device that is this
    /// sign-in's (`current`). Erases nothing: a device missing from a list is no unlink (issue #29: only the server's
    /// `device_unlinked` is). `marks_before`: the sign-out count when the list went out with none under way (else none).
    fn judge_device_list(&self, body: &[u8], marks_before: Option<u64>) {
        let Ok(serde_json::Value::Array(list)) = serde_json::from_slice::<serde_json::Value>(body) else { return };
        let ids: Vec<&str> = list.iter().filter_map(|d| d.get("id").and_then(|v| v.as_str())).collect();
        if ids.len() != list.len() {
            return; // not a device list after all: nothing learnt from it
        }
        let current = list.iter().find(|d| d.get("current").and_then(|c| c.as_bool()) == Some(true)).and_then(|d| d.get("id")?.as_str());
        match self.device_id.get() {
            // the device held isn't this account's (any more): this sign-in's own device (a new registration after the
            // Sign out here, or another account's) is this computer's now, and so is the account signed in (issue #28 M2)
            Some(known) if !ids.contains(&known.as_str()) => {
                if let Some(c) = current {
                    self.learn_registration(c);
                }
            }
            Some(known) => {
                // still listed after the sign-out here was done (its unlink never reached the server, or it was a logout
                // only): the mark is stale, and an unlink from elsewhere later must erase. Only for a list that went out
                // with no sign-out under way and none since: one answered meanwhile may predate the unlink (issue #29)
                if self.settled(marks_before) && self.signed_out_here.get().as_deref() == Some(known.as_str()) {
                    self.signed_out_here.set(None);
                }
                // listed: the signed-in account is the one it belongs to (an install from before the paired account
                // was kept, or a registration answered before the account was known, records it now)
                if let (Some(a), None) = (self.signed_in_account(), self.paired_account.get()) {
                    self.paired_account.set(Some(a));
                }
                if let Some(c) = current.filter(|c| *c != known) {
                    self.learn_device_id(c);
                }
            }
            _ => {
                if let Some(c) = current {
                    self.learn_device_id(c);
                }
            }
        }
    }

    /// Empties the cookie jar for the server (the account's session and the XSRF cookie): each cookie it sends is
    /// replaced by an expired one.
    pub fn clear_cookies(&self) {
        let Some(header) = self.jar.cookies(&self.base).and_then(|h| h.to_str().ok().map(str::to_string)) else { return };
        for name in header.split(';').filter_map(|c| c.split('=').next()).map(str::trim).filter(|n| !n.is_empty()) {
            self.jar.add_cookie_str(&format!("{name}=; Max-Age=0; Path=/"), &self.base);
        }
    }

    /// The sign-in goes (sync's token, a pairing's, the cookies); the device id stays.
    pub fn forget_sign_in(&self) {
        self.forget(Slot::Device);
        self.retire_pairing(None);
        self.clear_cookies();
        *self.account.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    fn store(&self, slot: Slot) -> &dyn TokenStore {
        match slot {
            Slot::Device => self.device.as_ref(),
            Slot::Pairing => &self.pairing,
        }
    }

    /// The page's stand-in for `token`: the one it was given before, else a new one. A pairing token that is not a JWT
    /// gets a numbered one of its own (`held-by-the-app-for-pairing-<n>`); a JWT keeps its claims either way.
    fn stand_in(&self, token: &str, slot: Slot) -> String {
        let mut seen = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((_, s)) = seen.iter().find(|(t, _)| t == token) {
            return s.clone();
        }
        let mut s = page_token(token, slot);
        if s == crate::tokens::HELD_PAIRING {
            s = format!("{s}-{}", self.pairings.fetch_add(1, Ordering::SeqCst) + 1);
        }
        seen.push((token.to_string(), s.clone()));
        s
    }

    /// The stand-in for a token held in no slot (a refresh the page sent with no token of ours): numbered and unlike any
    /// slot's (`held-by-the-app-for-nothing-<n>`), so it maps to no slot and gets no token. A JWT keeps its claims as
    /// usual (its new session id already sets it apart).
    fn dead_stand_in(&self, token: &str) -> String {
        let mut seen = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((_, s)) = seen.iter().find(|(t, _)| t == token) {
            return s.clone();
        }
        let mut s = page_token(token, Slot::Device);
        if s == crate::tokens::HELD {
            s = format!("{}-for-nothing-{}", crate::tokens::HELD, self.pairings.fetch_add(1, Ordering::SeqCst) + 1);
        }
        seen.push((token.to_string(), s.clone()));
        s
    }

    fn secrets(&self) -> Vec<(String, String)> {
        for (slot, t) in [(Slot::Device, self.device.get()), (Slot::Pairing, self.pairing.get())] {
            if let Some(t) = t {
                self.stand_in(&t, slot);
            }
        }
        let mut all = self.seen.lock().unwrap_or_else(|p| p.into_inner()).clone();
        // the account's access and refresh tokens (every one held this run): the page never gets a stand-in for them,
        // it never holds them at all
        if let Some(a) = self.signin.get() {
            all.extend(a.secrets().into_iter().map(|t| (t, HELD.to_string())));
        }
        all
    }

    /// The slot the page's bearer stands for (none when it stands for nothing held now).
    fn slot_of(&self, page: &str) -> Option<Slot> {
        let pairing = self.pairing.get().map(|t| self.stand_in(&t, Slot::Pairing));
        let device: Vec<String> = self.device.get().map(|t| self.stand_in(&t, Slot::Device)).into_iter().collect();
        bearer_slot(page, pairing.as_deref(), &device)
    }

    /// Forgets a slot. The device slot's credential is deleted, and a token call already on its way won't store its
    /// token afterwards.
    fn forget(&self, slot: Slot) {
        match slot {
            Slot::Device => {
                let _g = self.signed_out.lock().unwrap_or_else(|p| p.into_inner());
                self.sign_outs.fetch_add(1, Ordering::SeqCst);
                self.device.set(None);
            }
            Slot::Pairing => self.retire_pairing(None),
        }
    }

    /// Ends the pairing slot without making it the device's (spent, signed out, refused). With `only`, just when that
    /// is still the token held.
    fn retire_pairing(&self, only: Option<&str>) {
        let _g = self.signed_out.lock().unwrap_or_else(|p| p.into_inner());
        let Some(t) = self.pairing.get() else { return };
        if only.is_some_and(|o| o != t) {
            return;
        }
        self.pairing_ends.fetch_add(1, Ordering::SeqCst);
        self.pairing.set(None);
    }

    /// The server refused `token` (401): signed out elsewhere, unlinked or expired. Forget it if it is still the one
    /// held (true then). Not a sign-out: a refresh already on its way still stores its new token.
    fn refused(&self, slot: Slot, token: &str) -> bool {
        match slot {
            Slot::Device => {
                let _g = self.signed_out.lock().unwrap_or_else(|p| p.into_inner());
                if self.device.get().as_deref() == Some(token) {
                    self.device.set(None);
                    return true;
                }
                false
            }
            Slot::Pairing => {
                let held = self.pairing.get().as_deref() == Some(token);
                self.retire_pairing(Some(token));
                held
            }
        }
    }

    /// Stores a pairing token unless the pairing slot ended after `started` (a refresh racing a sign-out). A refresh of
    /// a pairing token that became the device's meanwhile (`sent` is the device token now) goes to the device slot: the
    /// refresh ended the session of the token it sent, so the device slot would otherwise hold an ended session.
    fn keep_pairing_token(&self, token: String, started: Option<u64>, sent: Option<&str>, sign_outs: u64) -> bool {
        let _g = self.signed_out.lock().unwrap_or_else(|p| p.into_inner());
        if self.wiping() {
            return false;
        }
        if started.is_some_and(|s| self.pairing_ends.load(Ordering::SeqCst) != s) {
            let promoted = sent.is_some_and(|s| self.device.get().as_deref() == Some(s));
            if promoted && self.sign_outs.load(Ordering::SeqCst) == sign_outs {
                self.device.set(Some(token.clone()));
                // Credential Manager may refuse it: then not kept, and its session gets ended
                return self.device.get() == Some(token);
            }
            return false;
        }
        self.pairing.set(Some(token));
        true
    }

    /// The pairing completed: its token becomes the device's (unless a sign-out started after `started`, or the
    /// pairing slot no longer holds it). Counts as an end of the pairing slot, so a refresh of it on its way follows it.
    fn promote_pairing(&self, token: &str, started: u64) -> bool {
        let _g = self.signed_out.lock().unwrap_or_else(|p| p.into_inner());
        if self.wiping() {
            return false;
        }
        if self.pairing.get().as_deref() != Some(token) || self.device.get().is_some() {
            return false;
        }
        self.pairing_ends.fetch_add(1, Ordering::SeqCst);
        self.pairing.set(None);
        if self.sign_outs.load(Ordering::SeqCst) != started {
            return false;
        }
        self.device.set(Some(token.to_string()));
        // Credential Manager may refuse it (the slot then stays empty): not kept
        self.device.get().as_deref() == Some(token)
    }

    /// Stores a device token unless a sign-out started after `started`; false when it did.
    fn keep_device_token(&self, token: String, started: u64) -> bool {
        let _g = self.signed_out.lock().unwrap_or_else(|p| p.into_inner());
        if self.wiping() {
            return false;
        }
        if self.sign_outs.load(Ordering::SeqCst) != started {
            return false;
        }
        self.device.set(Some(token.clone()));
        // Credential Manager may refuse it (the slot then stays empty): not kept, so its session gets ended
        self.device.get() == Some(token)
    }

    /// The jar holds the account's session cookie (`ols_session`) for this server.
    fn has_session_cookie(&self, url: &Url) -> bool {
        self.session_cookie(url).is_some()
    }

    /// The value of the account's session cookie in the jar for this server, if any.
    fn session_cookie(&self, url: &Url) -> Option<String> {
        let header = self.jar.cookies(url)?;
        let s = header.to_str().ok()?;
        s.split(';').find_map(|c| c.trim_start().strip_prefix("ols_session=").map(str::to_string))
    }

    /// A token that arrived after its slot was signed out still stands for a live session on the server: end it (best
    /// effort; it runs out on its own otherwise). No cookies.
    async fn end_late_session(&self, token: &str) {
        let Ok(url) = target_url(&self.base, SIGN_OUT_PATH) else { return };
        let _ = self.bare.delete(url).header("authorization", format!("Bearer {token}")).timeout(LATE_END_TIMEOUT).send().await;
    }

    /// A session nobody holds any more (an earlier sign-in replaced by a new one) ends on the server, in the background.
    pub fn end_session_soon(&self, token: String) {
        self.end_session_later(token);
    }

    /// The account's cookie session in the jar ends on the server (`POST /api/auth/logout` with the jar's cookies and
    /// its XSRF header), best effort, at most [`LATE_END_TIMEOUT`].
    async fn end_cookie_session(&self) {
        let Ok(url) = target_url(&self.base, LOGOUT_PATH) else { return };
        let mut rb = self.client.post(url.clone()).header("accept", "application/json").timeout(LATE_END_TIMEOUT);
        if let Some(t) = self.jar.cookies(&url).and_then(|h| h.to_str().ok().and_then(xsrf_token)) {
            rb = rb.header("x-xsrf-token", t);
        }
        let _ = rb.send().await;
    }

    /// Like [`Bridge::end_late_session`], but nobody waits for it: it runs on its own, for at most [`ACCOUNT_END_TIMEOUT`].
    fn end_session_later(&self, token: String) {
        let Ok(url) = target_url(&self.base, SIGN_OUT_PATH) else { return };
        let client = self.bare.clone();
        tauri::async_runtime::spawn(async move {
            let _ = client.delete(url).header("authorization", format!("Bearer {token}")).timeout(ACCOUNT_END_TIMEOUT).send().await;
        });
    }

    pub async fn send(&self, req: ApiRequest) -> Result<ApiResponse, String> {
        if crate::revoke::wiping() {
            return Err("network".into());
        }
        let url = resolve_target(&self.base, &req.url).map_err(|e| e.to_string())?;
        let method = check_method(&req.method).map_err(|e| e.to_string())?;
        let path = url.path().to_string();
        if refused_head(&method, &path) {
            return Ok(ApiResponse { status: 405, headers: vec![("allow".into(), "GET".into())], body: String::new() });
        }
        // plan p1c: this computer signs in through the browser only (account_sign_in); a password typed into the page is
        // never sent (the old sign-in, sync's device token and sign-up are answered here)
        if password_sign_in(&method, &path) {
            return Ok(signs_in_in_browser());
        }
        let omit = req.credentials.as_deref() == Some("omit");
        let changes = !matches!(method, reqwest::Method::GET | reqwest::Method::HEAD);
        let body = match (changes, req.body.as_deref()) {
            (true, Some(b)) => {
                let raw = B64.decode(b).map_err(|_| BridgeError::BadBody.to_string())?;
                Some(if names_kind(&method, &path) { desktop_kind(&raw) } else { raw })
            }
            _ => None,
        };
        let mut headers = request_headers(&req.headers);
        if changes && !omit && !headers.iter().any(|(k, _)| k == "x-xsrf-token") {
            let cookies = self.jar.cookies(&url).and_then(|h| h.to_str().ok().map(str::to_string));
            if let Some(t) = cookies.as_deref().and_then(xsrf_token) {
                headers.push(("x-xsrf-token".into(), t));
            }
        }
        // the sign-out count before the token: a sign-out between the two then always counts as "after this started"
        let started = self.sign_outs.load(Ordering::SeqCst);
        // the same for calls that end a session (a logout, a session's end): counted from before this one goes out
        let endings_before = self.endings.load(Ordering::SeqCst);
        if ends_session(&method, &path) || (method == reqwest::Method::POST && canonical_path(&path) == LOGOUT_PATH) {
            self.endings.fetch_add(1, Ordering::SeqCst);
        }
        let pairing_started = self.pairing_ends.load(Ordering::SeqCst);
        let page_sent = page_bearer(&req.headers);
        let mut slot = page_sent.as_deref().and_then(|b| self.slot_of(b));
        // the page's own Sign out unlinks this computer's device, then signs out (issue #29): kept as "signed out here"
        // before either goes out, so that device gone later erases nothing. Not a pairing's session end (the pairing
        // page's endTokenSession) or a call without credentials: neither signs this computer out. An unlink whose mark
        // can't be kept doesn't go out (it would be taken for one from elsewhere); the page's sign-out goes on
        let unlinking = self.unlinks_this_device(&method, &path);
        let marking = unlinking || (ends_session(&method, &path) && !omit && slot != Some(Slot::Pairing));
        let _marking = marking.then(|| {
            self.marks.fetch_add(1, Ordering::SeqCst);
            Marking::start(&self.marking)
        });
        if marking && !self.mark_signed_out_here() && unlinking {
            return Err("network".into());
        }
        // a device list started with no sign-out of this computer under way (issue #29: a list that still has the
        // marked device clears the mark only then)
        let marks_before = (self.marking.load(Ordering::SeqCst) == 0).then(|| self.marks.load(Ordering::SeqCst));
        // the pinned SPA's PairPage trades the pairing token for a cookie session; on the server that spends it, and
        // the jar's cookie ends at Quit, so this computer would hold nothing after a restart. With no sync token here
        // the bridge answers the trade itself: the token becomes this computer's (Credential Manager) and stands in for
        // the cookie session from then on (below).
        if slot == Some(Slot::Pairing) && spends_token(&method, &path) && self.device.get().is_none() {
            if let Some(t) = self.pairing.get() {
                if self.promote_pairing(&t, started) {
                    return Ok(ApiResponse { status: 204, headers: vec![], body: String::new() });
                }
                // not kept (a sign-out came first, or Credential Manager refused it): nobody holds the token now, so its
                // session ends, and the page's trade fails as a spent token's would
                if self.pairing.get().is_none() {
                    self.end_late_session(&t).await;
                    return Ok(ApiResponse { status: 401, headers: vec![], body: String::new() });
                }
            }
        }
        // signed in through accounts, the page's stand-in that stands for nothing held now (the device token it stood
        // for went with a sign-out or a 401) is no bearer of the page's: the call takes the account's token (review
        // I-3). Never for a call that ends a session or carries or spends a token: a stale stand-in never signs the
        // account out, and never trades or refreshes with the account's token.
        let signed_in = self.signin.get().filter(|a| a.signed_in()).cloned();
        let dead_stand_in = slot.is_none()
            && signed_in.is_some()
            && !omit
            && page_sent.as_deref().is_some_and(is_stand_in)
            && !ends_session(&method, &path)
            && !carries_token(&method, &path)
            && !spends_token(&method, &path);
        let page_sent = if dead_stand_in { None } else { page_sent };
        // an account call: same origin (or a dead stand-in's sync call), no bearer of the page's, never on the public
        // sign-in and new-device pairing calls, never with credentials "omit". Signed in through accounts, its token
        // goes whatever cookie session the jar holds (review I-2); else, with no cookie session here, this computer's
        // token (a QR-paired desktop).
        let from_here = page_sent.is_none() && !omit && (req.url.starts_with('/') || dead_stand_in) && !public_call(&method, &path);
        let account_call = from_here && !self.has_session_cookie(&url);
        let signin = signed_in.filter(|_| from_here);
        if signin.is_some() {
            // the page's Sign out (`POST /api/auth/logout`) or "stop syncing" (`DELETE /api/auth/session`): the server's
            // session ends with the access token first, then the tokens here go, whatever it answered (p1a M-1). A
            // cookie session in the jar is logged out on the server too, before the cookies go.
            if ends_session(&method, &path) {
                if self.has_session_cookie(&url) {
                    self.end_cookie_session().await;
                }
                self.sign_out_account().await;
                // a QR pairing's token, if this computer still holds one, goes with it (its session is ended later)
                if let Some(t) = self.device.get() {
                    self.forget(Slot::Device);
                    self.end_session_later(t);
                }
                return Ok(ApiResponse { status: 204, headers: vec![], body: String::new() });
            }
        } else if account_call {
            slot = self.device.get().map(|_| Slot::Device);
        }
        // the account's access token for this call (refreshed first when it has under a minute left)
        let account_bearer = match &signin {
            Some(a) => a.bearer().await,
            None => Bearer::Ended,
        };
        // signed in, but no token now (accounts unreachable, a 5xx or 429): the call doesn't go out bare, whose 401 the
        // page would read as signed out; it fails as offline, so the page's offline path runs (review I-1)
        if signin.is_some() && account_bearer == Bearer::Unavailable {
            return Err("network".into());
        }
        // that refresh refused (invalid_grant): accounts ended the sign-in, handled below as a 401's refresh would be.
        // No token goes.
        let mut account_ended = signin.is_some() && account_bearer == Bearer::Ended;
        // that refresh answered device_unlinked (issue #29): the erase, and this call never goes out; signed out here
        // meanwhile, a plain sign-out. Judged (an erase kept as pending) before the refresh token goes (#36 ruling 1)
        if let (Some(a), Bearer::Unlinked) = (&signin, &account_bearer) {
            let erase = self.device_unlinked(marks_before);
            a.forget();
            if erase {
                self.erase_now();
                return Err("network".into());
            }
            account_ended = true;
        }
        let account_sent = account_bearer.token();
        let sent = slot.and_then(|s| self.store(s).get());
        if let Some(t) = &sent {
            headers.push(("authorization".into(), format!("Bearer {t}")));
        }
        let ending = ends_session(&method, &path);
        // the page ends a session it holds a stand-in for (stop syncing, endTokenSession): it is done with it whatever
        // the server answers (the SPA forgets its copy on failure too), so the slot goes now
        if let (true, Some(s), Some(_)) = (ending, slot, &page_sent) {
            self.forget(s);
        }
        // the account's Sign out on this computer's token (no cookie session here): like the cookie one below, the
        // logout goes first and the token goes after, unless the server refused the logout
        let signing_out_on_token = ending && page_sent.is_none() && slot == Some(Slot::Device);
        // the account's Sign out (a cookie logout, no bearer) while signed in here: sync's token goes too, and its
        // session is ended after the logout (best effort). Only with a session cookie in the jar, so a logout that
        // signs nobody out (the window check's) never deletes a stored credential.
        let signing_out_account = slot.is_none()
            && page_sent.is_none()
            && !omit
            && method == reqwest::Method::POST
            && canonical_path(&path) == LOGOUT_PATH
            && self.has_session_cookie(&url);
        // this computer's sign-in on the call: its token, or (cookies sent) the account's session cookie
        // the session cookie that goes on this call (PR #10 follow-up 6: its 401 speaks for that one only)
        let cookie_sent = if sent.is_none() && account_sent.is_none() && !omit { self.session_cookie(&url) } else { None };
        let ours = (sent.is_some() && slot == Some(Slot::Device)) || cookie_sent.is_some() || account_sent.is_some();
        // the device calls whose answers say which device is this computer's, and whether it is still the account's
        let devices_call = canonical_path(&path) == DEVICES_PATH;
        let client = if omit { &self.bare } else { &self.client };
        let send_once = |bearer: Option<&str>| {
            let mut rb = client.request(method.clone(), url.clone());
            for (k, v) in &headers {
                rb = rb.header(k, v);
            }
            if let Some(t) = bearer {
                rb = rb.header("authorization", format!("Bearer {t}"));
            }
            if let Some(b) = &body {
                rb = rb.body(b.clone());
            }
            rb.send()
        };
        // a network failure rejects, so the page's own "Can't reach OneLifeStack" path runs. The answer is read whole: a
        // 401's body says whether the device was unlinked from elsewhere (issue #29)
        let mut res = read_answer(send_once(account_sent.as_deref()).await).await;
        // the account's token that went on the answer kept (the refreshed one after a refusal)
        let mut account_used = account_sent.clone();
        // the account's access token refused (401): refreshed once (one refresh at a time; another caller's counts) and
        // the call sent again. Only accounts' invalid_grant ends the sign-in (Review Focus 5); no network keeps it.
        // A 401 device_unlinked is not refreshed (accounts would answer the same): the sign-in is over, and the erase
        // starts unless this computer signed out here
        if let (Some(a), Some(stale)) = (&signin, account_sent.clone()) {
            if matches!(&res, Ok(r) if r.status == reqwest::StatusCode::UNAUTHORIZED) {
                let unlinked = res.as_ref().is_ok_and(|r| crate::signin::is_device_unlinked(401, &r.bytes)) && a.held_access().as_deref() == Some(stale.as_str());
                // nothing is forgotten before the judgement below (issue #36 ruling 1)
                let after = if unlinked { Bearer::Unlinked } else { a.after_refusal(&stale).await };
                match after {
                    Bearer::Token(fresh) => {
                        res = read_answer(send_once(Some(&fresh)).await).await;
                        account_used = Some(fresh);
                    }
                    // no new token now (no network, a cool-down): the 401 is not the page's to see (review I-1)
                    Bearer::Unavailable => return Err("network".into()),
                    Bearer::Ended => account_ended = true,
                    // the call's own 401, or the refresh after it, said device_unlinked: judged and kept as pending,
                    // then the sign-in goes, then the erase
                    Bearer::Unlinked => {
                        let erase = self.device_unlinked(marks_before);
                        a.forget();
                        if erase {
                            self.erase_now();
                            return Err("network".into());
                        }
                        account_ended = true;
                    }
                }
            }
        }
        // the logout went first; then sync's credential goes, unless the server answered and refused it with a 4xx (then
        // the page stays signed in too, and so does sync). A success, a 5xx or no answer at all signs out, as the SPA
        // does (account.tsx forgets its token then too). After a cookie logout sync's own session is ended in the
        // background, so the page's answer never waits for that.
        let logged_out = match &res {
            Ok(r) => !r.status.is_client_error(),
            Err(_) => true,
        };
        if signing_out_on_token && logged_out {
            let held = self.device.get();
            self.forget(Slot::Device);
            // a token stored meanwhile (a refresh that came back during the logout) is not the one logged out: its
            // session is ended too, or nobody would hold it
            if let Some(h) = held.filter(|h| Some(h) != sent.as_ref()) {
                self.end_session_later(h);
            }
        }
        if signing_out_account && logged_out {
            let t = self.device.get();
            self.forget(Slot::Device);
            if let Some(t) = t {
                self.end_session_later(t);
            }
            // the sign-in through accounts goes with it (review I-2): its refresh token never outlives a Sign out
            self.sign_out_account().await;
        }
        // accounts ended the sign-in (signed out everywhere, a password change, the session ended in Signed-in devices):
        // the account's tokens are gone already (account.rs); the cookies go too, and the page locks and asks to sign in,
        // nothing erased (Ruling 2026-12-01)
        if account_ended {
            self.forget_sign_in();
            if let Some(f) = self.session_ended.get() {
                f();
            }
        }
        let Answer { status, headers, mut bytes } = res.map_err(|_| "network".to_string())?;
        // this computer's own sign-in on it (the sync token, a pairing's on its way to be the device's, or the cookie)
        let own_sign_in = ours || (slot == Some(Slot::Pairing) && sent.is_some());
        // the server says this computer's device was unlinked from another device (401 device_unlinked, issue #29), on
        // this computer's own sign-in, still the one held (a token or cookie replaced meanwhile speaks for nobody now):
        // the erase has started, and the answer never reaches the page (it would register a new device meanwhile).
        // Signed out here (the mark): only signed out, as for a plain 401 (below)
        let mut unlinked_signed_out = false;
        if status == reqwest::StatusCode::UNAUTHORIZED && own_sign_in && crate::signin::is_device_unlinked(401, &bytes) {
            // still ours is looked at without forgetting anything: the judgement (and an erase's pending mark) comes
            // before any token goes (issue #36 ruling 1)
            let still_ours = match (slot, &sent, &account_used) {
                (Some(s), Some(t), _) => self.store(s).get().as_deref() == Some(t.as_str()),
                (_, _, Some(t)) => signin.as_ref().and_then(|a| a.held_access()).as_deref() == Some(t.as_str()),
                _ => cookie_sent.is_some() && self.session_cookie(&self.base) == cookie_sent,
            };
            if still_ours {
                let erase = self.device_unlinked(marks_before);
                if let (Some(s), Some(t)) = (slot, &sent) {
                    self.refused(s, t);
                }
                if let Some(a) = &signin {
                    a.forget();
                }
                if erase {
                    self.erase_now();
                    return Err("network".into());
                }
                self.forget_sign_in();
                if let Some(f) = self.session_ended.get() {
                    f();
                }
                unlinked_signed_out = true;
            }
        }
        if status.is_success() && devices_call && own_sign_in {
            if method == reqwest::Method::GET && ours {
                self.judge_device_list(&bytes, marks_before);
            } else if method == reqwest::Method::POST {
                // registered (or re-bound): the answer is this computer's DeviceView
                if let Some(id) = serde_json::from_slice::<serde_json::Value>(&bytes).ok().as_ref().and_then(|v| v.get("id")?.as_str()) {
                    self.learn_registration(id);
                    // re-bound to the very device marked (a logout only, no unlink): it lives, so the mark is stale
                    if self.settled(marks_before) && self.signed_out_here.get().as_deref() == Some(id) {
                        self.signed_out_here.set(None);
                    }
                }
            }
        }
        // who is signed in here: the account's own answer on this computer's sign-in, or the sign-in / sign-up itself
        if status.is_success() && account_answer(&method, &path) && (own_sign_in || (!omit && page_sent.is_none())) {
            self.learn_account(&bytes);
        }
        // a 404 erases nothing: the server answers `not_found` for a missing route as for an unknown device (issue #29)
        if status.is_success() {
            if let Some(call) = token_call(&method, &path) {
                // a refresh goes to the slot whose token it sent; one sent with no token of ours belongs to no slot
                let into = match call {
                    TokenCall::SignIn => Some(Slot::Device),
                    TokenCall::Refresh => slot.filter(|_| sent.is_some()),
                    TokenCall::PairPoll => Some(Slot::Pairing),
                };
                // the token stays here; the page gets a stand-in it can hand back as its "bearer"
                let (page_body, token) = redact_token_answer(&bytes, |t| match into {
                    Some(s) => self.stand_in(t, s),
                    None => self.dead_stand_in(t),
                });
                bytes = page_body;
                if let Some(t) = token {
                    // a sign-out that started after this call wins over the token it brings back, and the session
                    // that token stands for is ended; so is a token that belongs to no slot (nobody would hold it)
                    let kept = match into {
                        // a new pairing (the poll) always counts; a refresh of a pairing token only if its slot lives
                        Some(Slot::Pairing) => {
                            self.keep_pairing_token(t.clone(), (call == TokenCall::Refresh).then_some(pairing_started), sent.as_deref(), started)
                        }
                        Some(Slot::Device) => self.keep_device_token(t.clone(), started),
                        None => false,
                    };
                    if !kept {
                        self.end_late_session(&t).await;
                    }
                }
            }
            if slot == Some(Slot::Pairing) {
                if spends_token(&method, &path) {
                    // traded for a cookie session: the pairing token is used up
                    if let Some(t) = &sent {
                        self.retire_pairing(Some(t));
                    }
                } else if method == reqwest::Method::POST && canonical_path(&path) == DEVICES_PATH && self.device.get().is_none() {
                    // this computer registered as a device on the pairing's sign-in: the pairing is complete and its
                    // token is now the device's. Never over a sync token that is already here: then it stays the
                    // pairing slot's (its stand-in still finds it).
                    if let Some(t) = sent.clone().filter(|t| self.pairing.get().as_ref() == Some(t)) {
                        if !self.promote_pairing(&t, started) {
                            self.end_late_session(&t).await;
                        }
                    }
                }
            }
        } else if status == reqwest::StatusCode::UNAUTHORIZED && !unlinked_signed_out {
            // the token was refused: signed out elsewhere, unlinked or expired. Forget it (unless a newer one came meanwhile).
            let forgot = match (slot, &sent) {
                (Some(s), Some(t)) => self.refused(s, t),
                _ => false,
            };
            // sync refused this computer's sign-in with a plain 401: signed out elsewhere, a password change, "sign out
            // everywhere" (phase 4, review focus 5; an unlink from elsewhere says device_unlinked, above). Not when
            // the sign-in it carried was already gone or replaced (a refresh), or a sign-out started meanwhile (the
            // 401 is that sign-out's doing): its token was still the one held, or the very session cookie it carried still
            // the jar's (a sign-in meanwhile put a fresh one there: that session is not the refused one)
            let still_ours = if sent.is_some() { forgot } else { cookie_sent.is_some() && self.session_cookie(&self.base) == cookie_sent };
            let quiet = self.sign_outs.load(Ordering::SeqCst) == started && self.endings.load(Ordering::SeqCst) == endings_before;
            // Ruling 2026-12-01: a plain 401 is never an unlink. This computer's sign-in goes (token and cookies) and the
            // app asks to sign in again; nothing is erased, and the device id stays. Only the server's 401
            // device_unlinked erases (issue #29, #791); a device missing from a list never does. So a plain 401 now
            // and an unlink of the device later erases nothing unless a call or refresh carrying this computer's
            // sign-in gets device_unlinked then (by contract: nothing held here hears of it otherwise; issue #36 ruling 6)
            if ours && still_ours && quiet && is_sync_call(&path) {
                self.forget_sign_in();
                if let Some(f) = self.session_ended.get() {
                    f();
                }
            }
        }
        // a device_unlinked that started no erase (a Sign out here: the mark, or one on its way; or a token replaced
        // meanwhile) reaches the page as a plain 401: the web app erases its own data on device_unlinked, and only the
        // native side decides an erase here (issue #36 ruling 5, review #5)
        let (bytes, headers) = if status == reqwest::StatusCode::UNAUTHORIZED && crate::signin::is_device_unlinked(401, &bytes) {
            plain_401(headers)
        } else {
            (bytes, headers)
        };
        let (bytes, headers) = redact_values(&bytes, headers, &self.secrets());
        Ok(ApiResponse { status: status.as_u16(), headers, body: B64.encode(&bytes) })
    }
}

/// The plain 401 the page gets for a `device_unlinked` the bridge didn't erase on: a problem detail with no code, the
/// answer's other headers kept.
fn plain_401(headers: Vec<(String, String)>) -> (Vec<u8>, Vec<(String, String)>) {
    let mut headers: Vec<(String, String)> = headers.into_iter().filter(|(k, _)| k != "content-type").collect();
    headers.push(("content-type".into(), "application/problem+json".into()));
    (br#"{"status":401,"title":"Unauthorized"}"#.to_vec(), headers)
}

/// The old ways to sign in with a password through the page (plan p1c: this computer signs in through the browser):
/// `POST /api/auth/token` (sync's device token, deprecated by the server), `/api/auth/login` and `/api/auth/register`.
pub fn password_sign_in(method: &reqwest::Method, path: &str) -> bool {
    let p = canonical_path(path);
    *method == reqwest::Method::POST && (p == SIGN_IN_PATH || p == "/api/auth/login" || p == "/api/auth/register")
}

/// The answer to a password sign-in: 404 `sign_in_in_browser`, a problem detail the page shows as its form error.
fn signs_in_in_browser() -> ApiResponse {
    let body = br#"{"status":404,"code":"sign_in_in_browser","detail":"On this computer you sign in through your browser. Choose Sign in with your browser."}"#;
    ApiResponse { status: 404, headers: vec![("content-type".into(), "application/problem+json".into())], body: B64.encode(body) }
}

/// The calls whose answer is the signed-in account (`{id, email, ...}`): `GET /api/auth/me` (`/api/me`), the sign-in and
/// the sign-up.
fn account_answer(method: &reqwest::Method, path: &str) -> bool {
    let p = canonical_path(path);
    (*method == reqwest::Method::GET && (p == "/api/auth/me" || p == "/api/me"))
        || (*method == reqwest::Method::POST && (p == "/api/auth/login" || p == "/api/auth/register"))
}

#[tauri::command]
pub async fn api_fetch(state: tauri::State<'_, Bridge>, request: ApiRequest) -> Result<ApiResponse, String> {
    state.send(request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn base() -> Url {
        parse_base(DEFAULT_API_BASE).unwrap()
    }
    /// A bridge that holds `token` in the device slot from the start (Credential Manager after a restart). Since plan
    /// p1c a device token can't be signed in for through the bridge any more (`password_sign_in`).
    fn holding(base: Url, token: &str) -> Bridge {
        let s = MemoryTokenStore::default();
        s.set(Some(token.into()));
        Bridge::with_store(base, Box::new(s))
    }
    /// the device's stand-in, for redact_token_answer
    fn dev(t: &str) -> String {
        page_token(t, Slot::Device)
    }

    fn req(method: &str, url: &str, headers: &[(&str, &str)], body: Option<&[u8]>) -> ApiRequest {
        ApiRequest {
            method: method.into(),
            url: url.into(),
            headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            body: body.map(|b| B64.encode(b)),
            credentials: None,
        }
    }
    fn omitting(mut r: ApiRequest) -> ApiRequest {
        r.credentials = Some("omit".into());
        r
    }
    fn text(r: &ApiResponse) -> String {
        String::from_utf8_lossy(&B64.decode(&r.body).unwrap()).into_owned()
    }
    fn request_line(raw: &[u8]) -> String {
        String::from_utf8_lossy(raw).lines().next().unwrap_or("").to_string()
    }

    /// Tests with a fake server run one at a time: run in parallel on Windows, a few of them now and then failed with
    /// "network" after the 10 s connect timeout (never with --test-threads=1; cause not found, see STATUS.md).
    static ONE_SERVER_AT_A_TIME: Mutex<()> = Mutex::new(());
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        ONE_SERVER_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// One fake server answer per call: records each raw request, answers `status` with `body`.
    struct Fake {
        base: Url,
        seen: Arc<Mutex<Vec<Vec<u8>>>>,
        /// held until the test ends
        _serial: std::sync::MutexGuard<'static, ()>,
    }
    fn fake(answers: Vec<(u16, Vec<u8>)>) -> Fake {
        fake_slow(answers, Duration::ZERO)
    }
    /// like [`fake`], with the first answer held back for `first_delay` after its request arrived
    fn fake_slow(answers: Vec<(u16, Vec<u8>)>, first_delay: Duration) -> Fake {
        let n = answers.len();
        fake_delays(answers, (0..n).map(|i| if i == 0 { first_delay } else { Duration::ZERO }).collect())
    }
    /// like [`fake`]: answer `i` is held back for `delays[i]` after its request arrived (the request is logged first)
    fn fake_delays(answers: Vec<(u16, Vec<u8>)>, delays: Vec<Duration>) -> Fake {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = parse_base(&format!("http://127.0.0.1:{}", l.local_addr().unwrap().port())).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for (i, (status, body)) in answers.into_iter().enumerate() {
                let (mut s, _) = l.accept().unwrap();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = s.read(&mut chunk).unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                        let len = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + len || n == 0 {
                            break;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
                log.lock().unwrap().push(buf);
                std::thread::sleep(delays.get(i).copied().unwrap_or_default());
                let head = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nLocation: /api/next\r\nContent-Disposition: attachment; filename=\"a.bin\"\r\nSet-Cookie: SESSION=s\r\nSet-Cookie: XSRF-TOKEN=xsrf-from-the-jar; Path=/\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                // a caller that gave up (a capped wait) has closed its end
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body));
            }
        });
        Fake { base, seen, _serial: serial() }
    }
    /// A fake server that takes each connection on its own thread and answers by request line ("POST /api/x"); the
    /// answer to `gated` waits until the returned sender sends (or is dropped). Requests are logged as they arrive.
    fn gated_fake(routes: Vec<(&'static str, u16, Vec<u8>)>, gated: &'static str) -> (Fake, std::sync::mpsc::Sender<()>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = parse_base(&format!("http://127.0.0.1:{}", l.local_addr().unwrap().port())).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (open, gate) = std::sync::mpsc::channel::<()>();
        let gate = Arc::new(Mutex::new(gate));
        let log = seen.clone();
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut s) = conn else { return };
                let (log, gate, routes) = (log.clone(), gate.clone(), routes.clone());
                std::thread::spawn(move || {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        let n = s.read(&mut chunk).unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let line = request_line(&buf);
                    log.lock().unwrap().push(buf);
                    if line.starts_with(&format!("{gated} ")) {
                        let _ = gate.lock().unwrap().recv();
                    }
                    let (status, body) = routes
                        .iter()
                        .find(|(r, _, _)| line.starts_with(&format!("{r} ")))
                        .map(|(_, st, b)| (*st, b.clone()))
                        .unwrap_or((404, vec![]));
                    let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body));
                });
            }
        });
        (Fake { base, seen, _serial: serial() }, open)
    }
    /// A server that can't be reached usefully: it takes each connection and drops it at once, so a call fails as
    /// "network" right away (a closed port on Windows loopback takes ~2 s of SYN retries, which made parallel tests slow
    /// and flaky).
    fn unreachable() -> Url {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = parse_base(&format!("http://127.0.0.1:{}", l.local_addr().unwrap().port())).unwrap();
        std::thread::spawn(move || {
            for conn in l.incoming() {
                drop(conn);
            }
        });
        base
    }
    fn wait_for(f: &Fake, n: usize) {
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while f.seen.lock().unwrap().len() < n && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn header_of(raw: &[u8], name: &str) -> Option<String> {
        let end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        String::from_utf8_lossy(&raw[..end])
            .lines()
            .find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()))
    }
    fn body_of(raw: &[u8]) -> Vec<u8> {
        let end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        raw[end + 4..].to_vec()
    }
    fn run<T>(f: impl std::future::Future<Output = T>) -> T {
        tauri::async_runtime::block_on(f)
    }

    #[test]
    fn default_base_is_wellbeing_host() {
        // My Digital Well Being's production address
        assert_eq!(DEFAULT_API_BASE, "https://wellbeing.onelifestack.com");
        assert_eq!(resolve_base(None).as_str(), "https://wellbeing.onelifestack.com/");
    }

    #[test]
    fn override_wins_only_when_valid() {
        assert_eq!(resolve_base(Some("https://example.test")).as_str(), "https://example.test/");
        assert_eq!(resolve_base(Some("http://localhost:8080")).as_str(), "http://localhost:8080/");
        assert_eq!(resolve_base(Some("http://example.test")), base());
        assert_eq!(resolve_base(Some("not a url")), base());
    }

    #[test]
    fn base_override_is_read_in_debug_builds_only() {
        // cargo test is a debug build: the variable is read. A release build compiles the other branch, which is None.
        std::env::set_var("OLS_API_BASE", "https://example.test");
        assert_eq!(base_override().as_deref(), if cfg!(debug_assertions) { Some("https://example.test") } else { None });
        std::env::remove_var("OLS_API_BASE");
    }

    #[test]
    fn base_refuses_plain_http_paths_and_credentials() {
        for s in ["http://example.test", "https://example.test/api", "https://u:p@example.test", "https://example.test/?a=1", "file:///c:/x", "ftp://example.test"] {
            assert!(parse_base(s).is_err(), "{s}");
        }
        assert!(parse_base("https://example.test/").is_ok());
        assert!(parse_base("http://127.0.0.1:8080").is_ok());
    }

    #[test]
    fn api_paths_go_to_the_base() {
        assert_eq!(target_url(&base(), "/api/auth/me").unwrap().as_str(), "https://wellbeing.onelifestack.com/api/auth/me");
        assert_eq!(target_url(&base(), "/api/x?a=1&b=2").unwrap().as_str(), "https://wellbeing.onelifestack.com/api/x?a=1&b=2");
        assert_eq!(target_url(&base(), "/api").unwrap().path(), "/api");
    }

    #[test]
    fn other_paths_and_escapes_are_refused() {
        for p in [
            "/", "/index.html", "/apix", "api/auth/me", "//evil.test/api/x", "https://evil.test/api/x", "/api/../admin", "/api/./x",
            "/api/%2e%2e/admin", "/api/%2E%2E/admin", "/api/a%2fb", "/api\\..\\x", "/api/x#frag", "",
        ] {
            assert!(resolve_target(&base(), p).is_err(), "{p}");
        }
    }

    #[test]
    fn absolute_urls_on_the_configured_origin_are_accepted() {
        let b = base();
        assert_eq!(
            resolve_target(&b, "https://wellbeing.onelifestack.com/api/sync/pull?limit=500").unwrap().as_str(),
            "https://wellbeing.onelifestack.com/api/sync/pull?limit=500"
        );
        assert_eq!(resolve_target(&b, "https://wellbeing.onelifestack.com/api").unwrap().path(), "/api");
        let plain = parse_base("https://example.test").unwrap();
        assert_eq!(resolve_target(&plain, "https://example.test/api/auth/token").unwrap().as_str(), "https://example.test/api/auth/token");
    }

    #[test]
    fn absolute_urls_on_any_other_origin_are_refused() {
        for u in [
            "https://evil.test/api/sync/pull",
            "https://wellbeing.onelifestack.com:8445/api/x",           // other port
            "https://wellbeing.onelifestack.com:444/api/x",            // other port
            "http://wellbeing.onelifestack.com/api/x",             // http, not https
            "https://wellbeing.onelifestack.com.evil.test/api/x",      // a longer host
            "https://wellbeing.onelifestack.com@evil.test/api/x",      // user info
            "https://user@wellbeing.onelifestack.com/api/x",       // user info
            "https://WELLBEING.onelifestack.com/api/x",            // not the browser's canonical form
            "https://wellbeing.onelifestack.com//evil.test/api/x",
            "https://wellbeing.onelifestack.com/index.html",
            "https://wellbeing.onelifestack.com/api/../admin",
            "https://wellbeing.onelifestack.com/api/%2e%2e/admin",
            "https://wellbeing.onelifestack.com/api/x#frag",
            "https://wellbeing.onelifestack.com",
            "ws://wellbeing.onelifestack.com/api/x",
            "http://tauri.localhost/api/x",
        ] {
            assert!(resolve_target(&base(), u).is_err(), "{u}");
        }
    }

    #[test]
    fn only_known_methods() {
        assert_eq!(check_method("post").unwrap(), reqwest::Method::POST);
        assert!(check_method("CONNECT").is_err());
        assert!(check_method("TRACE").is_err());
    }

    #[test]
    fn page_cannot_set_cookies_or_auth() {
        let h = request_headers(&[
            ("Cookie".into(), "SESSION=stolen".into()),
            ("Authorization".into(), "Bearer x".into()),
            ("Host".into(), "evil.test".into()),
            ("Content-Type".into(), "application/json".into()),
            ("X-XSRF-TOKEN".into(), "t".into()),
        ]);
        assert_eq!(h, vec![("content-type".into(), "application/json".into()), ("x-xsrf-token".into(), "t".into())]);
        assert!(wants_bearer(&[("authorization".into(), "Bearer x".into())]));
        assert!(!wants_bearer(&[("authorization".into(), "Basic eDp5".into())]));
    }

    #[test]
    fn page_never_sees_set_cookie_but_sees_location_and_disposition() {
        let h = response_headers(
            [("Set-Cookie", "SESSION=s"), ("Content-Type", "application/json"), ("X-Other", "1"), ("Location", "/api/x"), ("Content-Disposition", "attachment")]
                .into_iter(),
        );
        assert_eq!(
            h,
            vec![
                ("content-type".into(), "application/json".into()),
                ("location".into(), "/api/x".into()),
                ("content-disposition".into(), "attachment".into())
            ]
        );
    }

    #[test]
    fn xsrf_token_from_cookie_header() {
        assert_eq!(xsrf_token("SESSION=a; XSRF-TOKEN=b-c"), Some("b-c".into()));
        assert_eq!(xsrf_token("XSRF-TOKEN="), None);
        assert_eq!(xsrf_token("SESSION=a"), None);
    }

    #[test]
    fn bridge_script_knows_the_server_origin_as_a_string_literal() {
        let s = bridge_script(&base());
        assert!(s.contains("api_fetch"));
        assert!(s.contains("location.origin"));
        assert!(s.contains(r#"const SERVER = "https://wellbeing.onelifestack.com";"#));
        assert!(!s.contains(ORIGIN_SLOT));
    }

    #[test]
    fn refused_urls_never_reach_the_network() {
        let b = Bridge::new(parse_base("https://example.invalid").unwrap());
        for u in ["/secret", "https://evil.test/api/x"] {
            let r = run(b.send(req("GET", u, &[], None)));
            assert!(r.unwrap_err().contains("only /api/"), "{u}");
        }
    }

    #[test]
    fn unreachable_server_rejects_as_network() {
        // the server drops the connection: the page must see a rejection (its "Can't reach OneLifeStack"), not a status
        let b = Bridge::new(unreachable());
        let r = run(b.send(req("GET", "/api/auth/me", &[], None)));
        assert_eq!(r.unwrap_err(), "network");
    }

    #[test]
    fn non_utf8_bytes_round_trip_both_ways() {
        let sent: Vec<u8> = vec![0xff, 0x00, 0x80, 0xfe, b'\r', b'\n', 0xc3, 0x28];
        let back: Vec<u8> = (0..=255u8).rev().collect();
        let f = fake(vec![(200, back.clone())]);
        let b = Bridge::new(f.base.clone());
        let r = run(b.send(req("PUT", "/api/files/x", &[("Content-Type", "application/octet-stream")], Some(&sent)))).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(B64.decode(&r.body).unwrap(), back);
        assert_eq!(body_of(&f.seen.lock().unwrap()[0]), sent);
        assert!(r.headers.contains(&("location".into(), "/api/next".into())));
        assert!(r.headers.contains(&("content-disposition".into(), "attachment; filename=\"a.bin\"".into())));
        assert!(!r.headers.iter().any(|(k, _)| k == "set-cookie"));
    }

    #[test]
    fn a_body_that_is_not_base64_is_refused() {
        let b = Bridge::new(parse_base("http://127.0.0.1:9").unwrap());
        let r = run(b.send(ApiRequest { method: "POST".into(), url: "/api/x".into(), headers: vec![], body: Some("not base64!".into()), credentials: None }));
        assert_eq!(r.unwrap_err(), BridgeError::BadBody.to_string());
    }

    #[test]
    fn the_native_token_replaces_the_pages_bearer() {
        const PLANTED: &str = "planted-token-7f3a";
        let f = fake(vec![(200, b"{}".to_vec()), (200, b"{}".to_vec()), (204, vec![]), (200, b"{}".to_vec())]);
        let origin = f.base.origin().ascii_serialization();
        // a device token held from before (a QR pairing, or a sign-in from 0.1.x)
        let b = holding(f.base.clone(), PLANTED);
        let abs = |p: &str| format!("{origin}{p}");

        // 1. a sync call with the stand-in the page holds: the stored token goes instead
        run(b.send(req("GET", &abs("/api/sync/pull?limit=500"), &[("Authorization", "Bearer held-by-the-app")], None))).unwrap();
        // 2. a made-up bearer (follow-up 3) gets nothing, and neither does a call without one
        run(b.send(req("GET", "/api/auth/me", &[("Authorization", "Bearer page-supplied")], None))).unwrap();
        // 3. signing out clears the store
        run(b.send(req("DELETE", &abs("/api/auth/session"), &[("Authorization", "Bearer held-by-the-app")], None))).unwrap();
        // 4. after that, the old stand-in carries nothing
        run(b.send(req("GET", &abs("/api/version"), &[("Authorization", "Bearer held-by-the-app")], None))).unwrap();

        let seen = f.seen.lock().unwrap();
        assert_eq!(header_of(&seen[0], "authorization").as_deref(), Some(format!("Bearer {PLANTED}").as_str()));
        assert_eq!(header_of(&seen[1], "authorization"), None, "a made-up bearer got the token");
        assert_eq!(header_of(&seen[2], "authorization").as_deref(), Some(format!("Bearer {PLANTED}").as_str()));
        assert_eq!(header_of(&seen[3], "authorization"), None);
        for raw in seen.iter() {
            assert!(!String::from_utf8_lossy(raw).contains("page-supplied"), "the page's Authorization reached the server");
        }
        assert_eq!(b.device.get(), None);
    }

    #[test]
    fn the_token_never_reaches_the_page() {
        // a JWT: the page keeps its claims (the SPA reads `sid`) but never the signature, so it holds nothing usable
        const SIG: &str = "c2lnbmF0dXJlLXBsYW50ZWQtOTFjMg";
        let jwt = format!("eyJhbGciOiJIUzI1NiJ9.eyJzaWQiOiJzMSJ9.{SIG}");
        let f = fake(vec![
            (200, format!(r#"{{"token":"{jwt}","expiresAt":"2027-01-01T00:00:00Z","user":{{"id":"u"}}}}"#).into_bytes()),
            (200, b"{}".to_vec()),
        ]);
        // a refresh of the held device token brings a new one (the old sign-in, POST /api/auth/token, is gone: p1c)
        let b = holding(f.base.clone(), "old-device-secret-91c2");
        let r = run(b.send(req("POST", "/api/auth/token/refresh", &[("Authorization", "Bearer held-by-the-app")], Some(b"{}")))).unwrap();
        assert_eq!(b.device.get().as_deref(), Some(jwt.as_str()));
        let body: serde_json::Value = serde_json::from_slice(&B64.decode(&r.body).unwrap()).unwrap();
        assert_eq!(body["token"], "eyJhbGciOiJIUzI1NiJ9.eyJzaWQiOiJzMSJ9.held-by-the-app");
        assert_eq!(body["expiresAt"], "2027-01-01T00:00:00Z");
        assert_eq!(body["user"]["id"], "u");
        assert!(!B64.decode(&r.body).map(|v| String::from_utf8_lossy(&v).contains(SIG)).unwrap());
        let r = run(b.send(req("GET", "/api/x", &[("Authorization", "Bearer p")], None))).unwrap();
        assert!(!format!("{:?}", r).contains(SIG));
        let e = run(b.send(req("GET", "https://evil.test/api/x", &[("Authorization", "Bearer p")], None))).unwrap_err();
        assert!(!e.contains(SIG));
    }

    #[test]
    fn token_answers_are_found_however_the_path_is_spelled() {
        use reqwest::Method as M;
        for (m, p) in [
            (M::POST, "/api/auth/token"),
            (M::POST, "/api/auth/token/refresh"),
            (M::POST, "/api/auth/%74oken/refresh"),
            (M::POST, "/api/auth/token/"),
            (M::POST, "/api/auth/token;x=1"),
            (M::GET, "/api/pair/abc123"),
            (M::GET, "/api/pair/%61bc"),
        ] {
            assert!(carries_token(&m, p), "{m} {p}");
        }
        for (m, p) in [
            (M::GET, "/api/auth/token"),
            (M::POST, "/api/auth/token/session"),
            (M::GET, "/api/auth/csrf"),
            (M::GET, "/api/pair/abc/claimer"),
            (M::POST, "/api/pair"),
            (M::POST, "/api/pair/claim"),
            (M::GET, "/api/pair/"),
        ] {
            assert!(!carries_token(&m, p), "{m} {p}");
        }
        assert!(ends_session(&M::DELETE, "/api/auth/%73ession/"));
        assert!(!ends_session(&M::GET, "/api/auth/session"));
        assert!(ends_session(&M::POST, "/api/auth/logout"));
        assert!(!ends_session(&M::POST, "/api/auth/session"));
        assert_eq!(token_call(&M::POST, "/api/auth/token"), Some(TokenCall::SignIn));
        assert_eq!(token_call(&M::POST, "/api/auth/token/refresh"), Some(TokenCall::Refresh));
        assert_eq!(token_call(&M::GET, "/api/pair/x"), Some(TokenCall::PairPoll));
        let device = vec!["held-by-the-app".to_string()];
        assert_eq!(bearer_slot("held-by-the-app-for-pairing-2", Some("held-by-the-app-for-pairing-2"), &device), Some(Slot::Pairing));
        assert_eq!(bearer_slot("held-by-the-app-for-pairing-1", Some("held-by-the-app-for-pairing-2"), &device), None, "an older pairing's stand-in");
        assert_eq!(bearer_slot("held-by-the-app", Some("held-by-the-app-for-pairing-2"), &device), Some(Slot::Device));
        assert_eq!(bearer_slot("anything", None, &device), None, "follow-up 3: an unknown stand-in gets no token");
        assert_eq!(bearer_slot("held-by-the-app", None, &[]), None, "nothing held: nothing sent");
    }

    #[test]
    fn each_pairing_has_its_own_stand_in_and_an_old_one_gets_nothing() {
        // follow-up 3: a second pairing poll replaced the first's token; the first's stand-in (a stale page's clean-up)
        // must get neither the new pairing token nor the sync token
        let f = fake(vec![
            (200, br#"{"status":"done","sealedRoot":"r","token":"pairing-one-3b3b"}"#.to_vec()),
            (200, br#"{"status":"done","sealedRoot":"r","token":"pairing-two-3c3c"}"#.to_vec()),
            (204, vec![]),
            (200, b"{}".to_vec()),
        ]);
        let b = holding(f.base.clone(), "device-secret-3a3a");
        let first = text(&run(b.send(req("GET", "/api/pair/p1", &[("X-Pair-Secret", "s")], None))).unwrap());
        let second = text(&run(b.send(req("GET", "/api/pair/p2", &[("X-Pair-Secret", "s")], None))).unwrap());
        let one = serde_json::from_str::<serde_json::Value>(&first).unwrap()["token"].as_str().unwrap().to_string();
        let two = serde_json::from_str::<serde_json::Value>(&second).unwrap()["token"].as_str().unwrap().to_string();
        assert_ne!(one, two, "two pairings share a stand-in");
        let old = format!("Bearer {one}");
        run(b.send(omitting(req("POST", "/api/auth/logout", &[("Authorization", old.as_str())], None)))).unwrap();
        let now = format!("Bearer {two}");
        run(b.send(req("GET", "/api/x", &[("Authorization", now.as_str())], None))).unwrap();
        let seen = f.seen.lock().unwrap();
        assert_eq!(header_of(&seen[2], "authorization"), None, "the old pairing's stand-in got a token");
        assert_eq!(header_of(&seen[3], "authorization").as_deref(), Some("Bearer pairing-two-3c3c"));
        assert_eq!(b.device.get().as_deref(), Some("device-secret-3a3a"), "the stale clean-up signed sync out");
    }

    #[test]
    fn a_spelled_out_token_path_still_gets_the_stand_in() {
        // (a refresh needs a token of ours to send: since follow-up 5 one sent with none stores nothing)
        let f = fake(vec![(200, br#"{"token":"real-secret"}"#.to_vec())]);
        let store = MemoryTokenStore::default();
        store.set(Some("old-device-secret".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(store));
        let r = run(b.send(req("POST", "/api/auth/%74oken/refresh", &[("Authorization", "Bearer held-by-the-app")], Some(b"{}")))).unwrap();
        assert!(!String::from_utf8(B64.decode(&r.body).unwrap()).unwrap().contains("real-secret"));
        assert_eq!(b.device.get().as_deref(), Some("real-secret"));
    }

    #[test]
    fn pairing_mints_a_token_the_page_never_holds() {
        let f = fake(vec![(200, br#"{"status":"done","sealedRoot":"r","token":"paired-secret"}"#.to_vec()), (204, vec![])]);
        let b = Bridge::new(f.base.clone());
        let r = run(b.send(req("GET", "/api/pair/p1", &[("X-Pair-Secret", "s3")], None))).unwrap();
        assert_eq!(header_of(&f.seen.lock().unwrap()[0], "x-pair-secret").as_deref(), Some("s3"), "the poll needs its secret");
        let v: serde_json::Value = serde_json::from_slice(&B64.decode(&r.body).unwrap()).unwrap();
        assert_eq!(v["token"], "held-by-the-app-for-pairing-1");
        assert_eq!(v["sealedRoot"], "r");
        assert_eq!(b.device.get(), None, "a pairing token is not the device's");
        // the trade for a cookie session (follow-up 2): answered here, the token becomes this computer's
        let r = run(b.send(req("POST", "/api/auth/token/session", &[("Authorization", "Bearer held-by-the-app-for-pairing-1")], None))).unwrap();
        assert_eq!(r.status, 204);
        assert_eq!(f.seen.lock().unwrap().len(), 1, "the trade never reaches the server");
        assert_eq!(b.pairing.get(), None);
        assert_eq!(b.device.get().as_deref(), Some("paired-secret"));
    }

    #[test]
    fn head_on_the_pairing_poll_is_answered_405_without_the_network() {
        // nothing listens on port 9: had it been sent, this would reject as "network"
        let b = Bridge::new(parse_base("http://127.0.0.1:9").unwrap());
        for p in ["/api/pair/p1", "/api/pair/%701/"] {
            let r = run(b.send(req("HEAD", p, &[("X-Pair-Secret", "s")], None))).unwrap();
            assert_eq!(r.status, 405, "{p}");
            assert!(r.headers.contains(&("allow".into(), "GET".into())));
        }
        assert!(!carries_token(&reqwest::Method::HEAD, "/api/pair/p1"));
        assert!(refused_head(&reqwest::Method::HEAD, "/api/pair/p1"));
        assert!(!refused_head(&reqwest::Method::HEAD, "/api/devices"));
    }

    /// A store two bridges share: Quit, then start again on the same Credential Manager entry.
    #[derive(Clone, Default)]
    struct Shared(Arc<MemoryTokenStore>);
    impl TokenStore for Shared {
        fn get(&self) -> Option<String> {
            self.0.get()
        }
        fn set(&self, token: Option<String>) {
            self.0.set(token)
        }
    }

    #[test]
    fn the_device_token_works_after_a_restart() {
        const JWT: &str = "eyJhbGciOiJIUzI1NiJ9.eyJzaWQiOiJkZXYifQ.c2lnbmF0dXJlLWRldmljZS0yYjE5";
        let f = fake(vec![(200, format!(r#"{{"token":"{JWT}"}}"#).into_bytes()), (200, b"{}".to_vec())]);
        let disk = Shared::default();
        disk.set(Some("device-before-2b19".into()));
        let first = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        // a refresh brings the token this run keeps (the old sign-in is gone: p1c)
        let r = run(first.send(req("POST", "/api/auth/token/refresh", &[("Authorization", "Bearer held-by-the-app")], Some(b"{}")))).unwrap();
        let stand_in = serde_json::from_slice::<serde_json::Value>(&B64.decode(&r.body).unwrap()).unwrap()["token"].as_str().unwrap().to_string();
        drop(first);
        // a new run: the SPA still has its stand-in, the bridge loads the token again
        let again = Bridge::with_store(f.base.clone(), Box::new(disk));
        let bearer = format!("Bearer {stand_in}");
        run(again.send(req("GET", "/api/auth/me", &[("Authorization", bearer.as_str())], None))).unwrap();
        assert_eq!(header_of(&f.seen.lock().unwrap()[1], "authorization").as_deref(), Some(format!("Bearer {JWT}").as_str()));
    }

    #[test]
    fn a_pairing_token_never_overwrites_the_sync_token() {
        let f = fake(vec![
            (200, br#"{"status":"done","sealedRoot":"r","token":"pairing-secret-9f8e"}"#.to_vec()),
            (200, b"{}".to_vec()),
            (204, vec![]),
            (200, b"{}".to_vec()),
        ]);
        let b = holding(f.base.clone(), "device-secret-0a1b");
        run(b.send(req("GET", "/api/pair/p1", &[("X-Pair-Secret", "s")], None))).unwrap();
        assert_eq!(b.device.get().as_deref(), Some("device-secret-0a1b"));
        assert_eq!(b.pairing.get().as_deref(), Some("pairing-secret-9f8e"));
        // sync with the device's stand-in: the device token
        run(b.send(req("GET", "/api/sync/pull", &[("Authorization", "Bearer held-by-the-app")], None))).unwrap();
        // the pairing page's endTokenSession: logout with the pairing stand-in, no cookies. Only the pairing slot ends.
        run(b.send(omitting(req("POST", "/api/auth/logout", &[("Authorization", "Bearer held-by-the-app-for-pairing-1")], None)))).unwrap();
        run(b.send(req("GET", "/api/sync/pull", &[("Authorization", "Bearer held-by-the-app")], None))).unwrap();
        let seen = f.seen.lock().unwrap();
        assert_eq!(header_of(&seen[1], "authorization").as_deref(), Some("Bearer device-secret-0a1b"));
        assert_eq!(header_of(&seen[2], "authorization").as_deref(), Some("Bearer pairing-secret-9f8e"));
        assert_eq!(header_of(&seen[3], "authorization").as_deref(), Some("Bearer device-secret-0a1b"));
        assert_eq!(b.pairing.get(), None);
        assert_eq!(b.device.get().as_deref(), Some("device-secret-0a1b"));
    }

    /// A server that keeps API.md's rules for app tokens, cookie sessions and the trade (`POST /api/auth/token/session`:
    /// only an app token with no device on it, 409 `has_device` otherwise; the app session ends, a second use is 401; a
    /// cookie session starts). Each connection on its own thread; every request is logged.
    #[derive(Default)]
    struct ApiState {
        /// app token -> (live, has a device)
        tokens: std::collections::HashMap<String, (bool, bool)>,
        browser_sessions: u32,
        /// trades that reached the server
        trades: u32,
        devices: u32,
    }
    fn api_fake() -> (Fake, Arc<Mutex<ApiState>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = parse_base(&format!("http://127.0.0.1:{}", l.local_addr().unwrap().port())).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let state = Arc::new(Mutex::new(ApiState::default()));
        let (log, st) = (seen.clone(), state.clone());
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut s) = conn else { return };
                let (log, st) = (log.clone(), st.clone());
                std::thread::spawn(move || {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let n = s.read(&mut chunk).unwrap_or(0);
                        buf.extend_from_slice(&chunk[..n]);
                        if n == 0 {
                            break;
                        }
                        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let len = header_of(&buf, "content-length").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
                            if buf.len() >= end + 4 + len {
                                break;
                            }
                        }
                    }
                    let line = request_line(&buf);
                    let bearer = header_of(&buf, "authorization").and_then(|a| a.strip_prefix("Bearer ").map(str::to_string));
                    let cookie = header_of(&buf, "cookie").unwrap_or_default();
                    log.lock().unwrap().push(buf);
                    let mut g = st.lock().unwrap();
                    let live = |g: &ApiState, t: &Option<String>| t.as_ref().is_some_and(|t| g.tokens.get(t).is_some_and(|x| x.0));
                    let browser = cookie.contains("ols_session=browser-");
                    let route = line.split(' ').take(2).collect::<Vec<_>>().join(" ");
                    let (status, body, set_cookie): (u16, String, Option<String>) = match route.as_str() {
                        "GET /api/pair/p1" => {
                            g.tokens.insert("app-token-paired-2a2a".into(), (true, false));
                            (200, r#"{"status":"done","sealedRoot":"r","token":"app-token-paired-2a2a"}"#.into(), None)
                        }
                        "POST /api/auth/token/session" => {
                            g.trades += 1;
                            match &bearer {
                                Some(t) if g.tokens.get(t).is_some_and(|x| x.0 && x.1) => (409, r#"{"code":"has_device"}"#.into(), None),
                                Some(t) if live(&g, &bearer) => {
                                    g.tokens.insert(t.clone(), (false, false));
                                    g.browser_sessions += 1;
                                    (204, String::new(), Some(format!("ols_session=browser-{}; Path=/", g.browser_sessions)))
                                }
                                _ => (401, String::new(), None),
                            }
                        }
                        "GET /api/auth/me" if live(&g, &bearer) || browser => (200, r#"{"id":"u"}"#.into(), None),
                        "POST /api/devices" if live(&g, &bearer) || browser => {
                            if let Some(t) = &bearer {
                                g.tokens.get_mut(t).unwrap().1 = true;
                            }
                            g.devices += 1;
                            (201, r#"{"id":"d1","kind":"desktop"}"#.into(), None)
                        }
                        _ => (401, String::new(), None),
                    };
                    drop(g);
                    let extra = set_cookie.map(|c| format!("Set-Cookie: {c}\r\n")).unwrap_or_default();
                    let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n", body.len());
                    let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body.as_bytes()));
                });
            }
        });
        (Fake { base, seen, _serial: serial() }, state)
    }

    #[test]
    fn a_qr_paired_desktop_keeps_a_device_token_across_a_restart() {
        // follow-up 2, the pinned SPA's PairPage.join: poll (the token), tradeTokenForSession(stand-in), then account
        // calls on the "cookie session" (no bearer): GET /api/auth/me, POST /api/devices. Then Quit and start: GET
        // /api/auth/me through the bridge still answers 200, with the token from Credential Manager.
        let (f, server) = api_fake();
        let disk = Shared::default();
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        let poll = text(&run(b.send(req("GET", "/api/pair/p1", &[("X-Pair-Secret", "s")], None))).unwrap());
        let stand_in = serde_json::from_str::<serde_json::Value>(&poll).unwrap()["token"].as_str().unwrap().to_string();
        assert!(!poll.contains("app-token-paired-2a2a"));
        let bearer = format!("Bearer {stand_in}");
        let trade = run(b.send(req("POST", "/api/auth/token/session", &[("Authorization", bearer.as_str()), ("Accept", "application/json")], None))).unwrap();
        assert_eq!(trade.status, 204, "the page's trade succeeds");
        assert_eq!(server.lock().unwrap().trades, 0, "the trade reached the server: it would have spent the token");
        assert_eq!(disk.get().as_deref(), Some("app-token-paired-2a2a"), "the token is this computer's now (Credential Manager)");
        assert_eq!(run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap().status, 200);
        let reg = br#"{"name":"Edge on Windows","kind":"web","boxPub":"a","signPub":"b"}"#;
        assert_eq!(run(b.send(req("POST", "/api/devices", &[("Content-Type", "application/json")], Some(reg)))).unwrap().status, 201);
        assert_eq!(server.lock().unwrap().tokens.get("app-token-paired-2a2a"), Some(&(true, true)), "registered on the token");
        drop(b);

        // Quit, start: a new bridge (empty cookie jar) on the same Credential Manager entry
        let again = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        assert_eq!(run(again.send(req("GET", "/api/auth/me", &[], None))).unwrap().status, 200, "signed out after a restart");
        let seen = f.seen.lock().unwrap();
        assert_eq!(header_of(seen.last().unwrap(), "authorization").as_deref(), Some("Bearer app-token-paired-2a2a"));
        for raw in seen.iter() {
            assert!(!String::from_utf8_lossy(raw).contains(stand_in.as_str()), "a stand-in reached the server");
        }
    }

    #[test]
    fn account_calls_get_no_token_when_the_jar_has_a_session_or_nothing_is_held() {
        // the token goes on same-origin account calls only while no cookie session is here, and never on the public
        // sign-in, pairing or sync-with-a-bearer calls
        let f = fake(vec![(200, b"{}".to_vec()), (200, b"{}".to_vec()), (200, b"{}".to_vec()), (200, b"{}".to_vec()), (200, b"{}".to_vec())]);
        let disk = Shared::default();
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        disk.set(Some("device-secret-2c2c".into()));
        run(b.send(req("POST", "/api/auth/forgot-password", &[], Some(br#"{"email":"a@b.c"}"#)))).unwrap();
        run(b.send(req("GET", "/api/pair/p9", &[("X-Pair-Secret", "s")], None))).unwrap();
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        run(b.send(omitting(req("GET", "/api/auth/me", &[], None)))).unwrap();
        let seen = f.seen.lock().unwrap();
        for (i, why) in ["nothing held", "a public call", "the pairing poll", "a cookie session", "credentials omit"].iter().enumerate() {
            assert_eq!(header_of(&seen[i], "authorization"), None, "{why}");
        }
    }

    #[test]
    fn a_trade_with_a_sync_token_here_goes_to_the_server() {
        // with sync's token already here the pairing token can't become the device's: the trade goes as before
        let (f, server) = api_fake();
        let disk = Shared::default();
        disk.set(Some("device-secret-2d2d".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        let poll = text(&run(b.send(req("GET", "/api/pair/p1", &[("X-Pair-Secret", "s")], None))).unwrap());
        let stand_in = serde_json::from_str::<serde_json::Value>(&poll).unwrap()["token"].as_str().unwrap().to_string();
        let bearer = format!("Bearer {stand_in}");
        assert_eq!(run(b.send(req("POST", "/api/auth/token/session", &[("Authorization", bearer.as_str())], None))).unwrap().status, 204);
        assert_eq!(server.lock().unwrap().trades, 1);
        assert_eq!(disk.get().as_deref(), Some("device-secret-2d2d"));
        assert_eq!(b.pairing.get(), None, "spent");
    }

    #[test]
    fn an_ended_pairings_clean_up_never_signs_sync_out() {
        // review A: sync has token D; a pairing's trade is refused (401); the pairing page then calls endTokenSession
        // with the pairing stand-in. That must carry no token at all, and D stays.
        const PJWT: &str = "eyJhbGciOiJIUzI1NiJ9.eyJzaWQiOiJwYWlyIn0.c2lnbmF0dXJlLXBhaXJpbmctNWU2Zg";
        let f = fake(vec![
            (200, format!(r#"{{"status":"done","sealedRoot":"r","token":"{PJWT}"}}"#).into_bytes()),
            (401, b"{}".to_vec()),
            (204, vec![]),
        ]);
        let b = holding(f.base.clone(), "device-secret-1a2b");
        run(b.send(req("GET", "/api/pair/p1", &[("X-Pair-Secret", "s")], None))).unwrap();
        let stand_in = page_token(PJWT, Slot::Pairing);
        let bearer = format!("Bearer {stand_in}");
        run(b.send(req("POST", "/api/auth/token/session", &[("Authorization", bearer.as_str())], None))).unwrap();
        assert_eq!(b.pairing.get(), None);
        run(b.send(omitting(req("POST", "/api/auth/logout", &[("Authorization", bearer.as_str())], None)))).unwrap();
        let seen = f.seen.lock().unwrap();
        assert_eq!(header_of(&seen[1], "authorization").as_deref(), Some(format!("Bearer {PJWT}").as_str()));
        assert_eq!(header_of(&seen[2], "authorization"), None, "a stale pairing stand-in got a token");
        assert_eq!(b.device.get().as_deref(), Some("device-secret-1a2b"));
    }

    #[test]
    fn a_pairing_never_replaces_a_sync_token_that_is_already_here() {
        // review B: with sync's token present, registering on the pairing's sign-in leaves both where they are
        let f = fake(vec![(200, br#"{"status":"done","sealedRoot":"r","token":"pairing-secret-5e6f"}"#.to_vec()), (201, b"{}".to_vec())]);
        let b = holding(f.base.clone(), "device-secret-3c4d");
        run(b.send(req("GET", "/api/pair/p1", &[("X-Pair-Secret", "s")], None))).unwrap();
        run(b.send(req("POST", "/api/devices", &[("Authorization", "Bearer held-by-the-app-for-pairing-1")], Some(br#"{"kind":"web"}"#)))).unwrap();
        assert_eq!(b.device.get().as_deref(), Some("device-secret-3c4d"));
        assert_eq!(b.pairing.get().as_deref(), Some("pairing-secret-5e6f"));
    }

    #[test]
    fn the_accounts_sign_out_deletes_the_sync_credential() {
        // the SPA's Sign out is a cookie logout with no bearer: sync's token goes too, and its session is ended
        let f = fake(vec![(204, vec![]), (204, vec![])]);
        let disk = Shared::default();
        disk.set(Some("device-secret-7a8b".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        run(b.send(req("POST", "/api/auth/logout", &[("Accept", "application/json")], None))).unwrap();
        assert_eq!(disk.get(), None);
        // the end of sync's session runs in the background (follow-up 9)
        let end = std::time::Instant::now() + Duration::from_secs(3);
        while f.seen.lock().unwrap().len() < 2 && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let seen = f.seen.lock().unwrap();
        assert!(request_line(&seen[0]).starts_with("POST /api/auth/logout "));
        assert_eq!(header_of(&seen[0], "authorization"), None, "the account logout carries no bearer");
        assert!(request_line(&seen[1]).starts_with("DELETE /api/auth/session "), "{}", request_line(&seen[1]));
        assert_eq!(header_of(&seen[1], "authorization").as_deref(), Some("Bearer device-secret-7a8b"));
    }

    /// A device store that writes "CREDENTIAL DELETED" into the fake server's log when it is cleared, so a test can see
    /// what happened first.
    struct Marking(Shared, Arc<Mutex<Vec<Vec<u8>>>>);
    impl TokenStore for Marking {
        fn get(&self) -> Option<String> {
            self.0.get()
        }
        fn set(&self, token: Option<String>) {
            if token.is_none() {
                self.1.lock().unwrap().push(b"CREDENTIAL DELETED\r\n\r\n".to_vec());
            }
            self.0.set(token)
        }
    }

    #[test]
    fn the_account_logout_goes_first_and_the_late_end_never_holds_the_page() {
        // follow-up 9: the logout reaches the server before the credential is deleted; the DELETE of sync's session
        // that follows is best effort and the page's answer doesn't wait for it (it is held 5 s here)
        let f = fake_delays(vec![(204, vec![]), (204, vec![])], vec![Duration::ZERO, Duration::from_secs(5)]);
        let disk = Shared::default();
        disk.set(Some("device-secret-9a9a".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(Marking(disk.clone(), f.seen.clone())));
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        let t0 = std::time::Instant::now();
        let r = run(b.send(req("POST", "/api/auth/logout", &[("Accept", "application/json")], None))).unwrap();
        assert_eq!(r.status, 204);
        assert!(t0.elapsed() < Duration::from_millis(1500), "the page waited {:?} for the late DELETE", t0.elapsed());
        assert_eq!(disk.get(), None);
        let end = std::time::Instant::now() + Duration::from_secs(3);
        while f.seen.lock().unwrap().len() < 3 && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let seen = f.seen.lock().unwrap();
        let lines: Vec<String> = seen.iter().map(|r| request_line(r)).collect();
        assert!(lines[0].starts_with("POST /api/auth/logout "), "{lines:?}");
        assert_eq!(lines[1], "CREDENTIAL DELETED", "{lines:?}");
        assert!(lines[2].starts_with("DELETE /api/auth/session "), "{lines:?}");
        assert_eq!(header_of(&seen[2], "authorization").as_deref(), Some("Bearer device-secret-9a9a"));
    }

    #[test]
    fn a_refused_account_logout_keeps_the_sync_credential() {
        // review: the SPA stays signed in when the server refuses its logout (403, say); sync must not be signed out
        // behind its back
        let f = fake(vec![(403, b"{}".to_vec()), (403, b"{}".to_vec())]);
        let disk = Shared::default();
        disk.set(Some("device-secret-4f4f".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        // on this computer's token (no cookie session here)
        assert_eq!(run(b.send(req("POST", "/api/auth/logout", &[], None))).unwrap().status, 403);
        assert_eq!(disk.get().as_deref(), Some("device-secret-4f4f"));
        // on a cookie session
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        assert_eq!(run(b.send(req("POST", "/api/auth/logout", &[], None))).unwrap().status, 403);
        assert_eq!(disk.get().as_deref(), Some("device-secret-4f4f"));
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(f.seen.lock().unwrap().len(), 2, "no DELETE of sync's session");
    }

    #[test]
    fn a_logout_the_server_fails_on_still_signs_sync_out() {
        // PR #8 follow-up 1: like the SPA (account.tsx), a network error or a 5xx forgets the device token; only a 4xx
        // (the server answered and refused) keeps it
        let f = fake(vec![(503, b"{}".to_vec()), (503, b"{}".to_vec()), (204, vec![])]);
        let disk = Shared::default();
        disk.set(Some("device-secret-5a03".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        // on this computer's token (no cookie session here)
        assert_eq!(run(b.send(req("POST", "/api/auth/logout", &[], None))).unwrap().status, 503);
        assert_eq!(disk.get(), None, "a 503 on the token logout kept the token");
        // on a cookie session
        disk.set(Some("device-secret-5a04".into()));
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        assert_eq!(run(b.send(req("POST", "/api/auth/logout", &[], None))).unwrap().status, 503);
        assert_eq!(disk.get(), None, "a 503 on the account logout kept sync's token");
    }

    #[test]
    fn a_logout_on_this_computers_token_goes_before_the_token_does() {
        // review: follow-up 9's order on the token path follow-up 2 made
        let f = fake(vec![(204, vec![])]);
        let disk = Shared::default();
        disk.set(Some("device-secret-4e4e".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(Marking(disk.clone(), f.seen.clone())));
        run(b.send(req("POST", "/api/auth/logout", &[], None))).unwrap();
        let lines: Vec<String> = f.seen.lock().unwrap().iter().map(|r| request_line(r)).collect();
        assert!(lines[0].starts_with("POST /api/auth/logout "), "{lines:?}");
        assert_eq!(lines[1], "CREDENTIAL DELETED", "{lines:?}");
        assert_eq!(disk.get(), None);
    }

    #[test]
    fn a_token_stored_during_a_token_logout_has_its_session_ended() {
        // re-review: the logout on this computer's token (T1) is in flight; a refresh that started earlier comes back
        // and stores T2; the logout then succeeds. T2 goes too, and its session is ended (nobody holds it).
        let (f, open) = gated_fake(vec![("POST /api/auth/logout", 204, vec![]), ("DELETE /api/auth/session", 204, vec![])], "POST /api/auth/logout");
        let store = MemoryTokenStore::default();
        store.set(Some("device-secret-T1".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(store));
        std::thread::scope(|s| {
            let out = s.spawn(|| run(b.send(req("POST", "/api/auth/logout", &[], None))));
            wait_for(&f, 1);
            assert!(b.keep_device_token("device-secret-T2".into(), b.sign_outs.load(Ordering::SeqCst)));
            open.send(()).unwrap();
            assert_eq!(out.join().unwrap().unwrap().status, 204);
        });
        assert_eq!(b.device.get(), None);
        wait_for(&f, 2);
        let seen = f.seen.lock().unwrap();
        assert_eq!(header_of(&seen[0], "authorization").as_deref(), Some("Bearer device-secret-T1"));
        assert!(request_line(&seen[1]).starts_with("DELETE /api/auth/session "), "{}", request_line(&seen[1]));
        assert_eq!(header_of(&seen[1], "authorization").as_deref(), Some("Bearer device-secret-T2"));
    }

    /// A device slot whose vault refuses every write (it stays empty).
    struct Refusing;
    impl TokenStore for Refusing {
        fn get(&self) -> Option<String> {
            None
        }
        fn set(&self, _: Option<String>) {}
    }

    #[test]
    fn a_trade_whose_token_cant_be_kept_ends_its_session() {
        // review: Credential Manager refused the paired token; nobody holds it, so its session is ended and the page's
        // trade fails (it would otherwise think it is signed in, with nothing behind it)
        let (f, server) = api_fake();
        let b = Bridge::with_store(f.base.clone(), Box::new(Refusing));
        let poll = text(&run(b.send(req("GET", "/api/pair/p1", &[("X-Pair-Secret", "s")], None))).unwrap());
        let stand_in = serde_json::from_str::<serde_json::Value>(&poll).unwrap()["token"].as_str().unwrap().to_string();
        let bearer = format!("Bearer {stand_in}");
        let r = run(b.send(req("POST", "/api/auth/token/session", &[("Authorization", bearer.as_str())], None))).unwrap();
        assert_eq!(r.status, 401);
        let seen = f.seen.lock().unwrap();
        let last = seen.last().unwrap();
        assert!(request_line(last).starts_with("DELETE /api/auth/session "), "{}", request_line(last));
        assert_eq!(header_of(last, "authorization").as_deref(), Some("Bearer app-token-paired-2a2a"));
        assert_eq!(server.lock().unwrap().trades, 0);
    }

    #[test]
    fn a_failed_account_logout_still_deletes_the_credential() {
        let disk = Shared::default();
        disk.set(Some("device-secret-9b9b".into()));
        let base = unreachable();
        let b = Bridge::with_store(base.clone(), Box::new(disk.clone()));
        b.jar.add_cookie_str("ols_session=browser; Path=/", &base);
        let t0 = std::time::Instant::now();
        assert_eq!(run(b.send(req("POST", "/api/auth/logout", &[], None))).unwrap_err(), "network");
        assert!(t0.elapsed() < Duration::from_secs(4));
        assert_eq!(disk.get(), None);
    }

    #[test]
    fn a_logout_with_no_cookie_session_signs_this_computer_out() {
        // follow-up 2: with no cookie session here, this computer's token is the account session, so the SPA's Sign out
        // (a bare logout) carries it and forgets it. (The window check no longer probes with a logout: see wincheck.mjs.)
        let f = fake(vec![(204, vec![]), (204, vec![])]);
        let disk = Shared::default();
        disk.set(Some("device-secret-9c0d".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        run(b.send(req("POST", "/api/auth/logout", &[], None))).unwrap();
        assert_eq!(disk.get(), None);
        assert_eq!(header_of(&f.seen.lock().unwrap()[0], "authorization").as_deref(), Some("Bearer device-secret-9c0d"));
        // with nothing held, a bare logout carries nothing
        run(b.send(req("POST", "/api/auth/logout", &[], None))).unwrap();
        assert_eq!(header_of(&f.seen.lock().unwrap()[1], "authorization"), None);
    }

    #[test]
    fn a_401_is_not_a_sign_out() {
        // review F: a 401 for the old token must not make a refresh on its way throw its new token away
        let f = fake(vec![(401, b"{}".to_vec())]);
        let disk = Shared::default();
        disk.set(Some("rotated-device-token".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        run(b.send(req("GET", "/api/sync/pull", &[("Authorization", "Bearer held-by-the-app")], None))).unwrap();
        assert_eq!(disk.get(), None);
        assert_eq!(b.sign_outs.load(Ordering::SeqCst), 0);
        assert!(b.keep_device_token("new-device-token".into(), 0), "a refresh that started before the 401 still stores");
    }

    #[test]
    fn a_refused_token_is_forgotten() {
        // unlinked (or signed out elsewhere): the server answers 401 to the device token, and its credential goes
        let f = fake(vec![(401, b"{}".to_vec())]);
        let disk = Shared::default();
        disk.set(Some("unlinked-device-token".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        run(b.send(req("GET", "/api/sync/pull", &[("Authorization", "Bearer held-by-the-app")], None))).unwrap();
        assert_eq!(disk.get(), None);
    }

    #[test]
    fn a_401_without_the_token_keeps_it() {
        let f = fake(vec![(401, b"{}".to_vec())]);
        let disk = Shared::default();
        disk.set(Some("kept-device-token".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        // a cookie session is here, so the account call goes on the cookie and its 401 is the cookie's
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        assert_eq!(disk.get().as_deref(), Some("kept-device-token"));
    }

    #[test]
    fn an_answer_that_echoes_a_token_is_redacted_by_value() {
        // a fake /api/other that echoes the token in its body, on a success and on an error
        const SIG: &str = "c2lnbmF0dXJlLWVjaG8tNDRkMQ";
        let jwt = format!("eyJhbGciOiJIUzI1NiJ9.eyJzaWQiOiJlY2hvIn0.{SIG}");
        let echo = format!(r#"{{"youSent":"Bearer {jwt}","sigOnly":"{SIG}"}}"#).into_bytes();
        let f = fake(vec![(200, echo.clone()), (500, echo)]);
        let disk = Shared::default();
        disk.set(Some(jwt.clone()));
        let b = Bridge::with_store(f.base.clone(), Box::new(disk));
        let bearer = format!("Bearer {}", page_token(&jwt, Slot::Device));
        for _ in 0..2 {
            let r = run(b.send(req("GET", "/api/other", &[("Authorization", bearer.as_str())], None))).unwrap();
            let body = text(&r);
            assert!(!body.contains(SIG), "{body}");
            assert!(body.contains("eyJhbGciOiJIUzI1NiJ9.eyJzaWQiOiJlY2hvIn0.held-by-the-app"), "{body}");
        }
    }

    #[test]
    fn redaction_covers_headers_and_fails_closed() {
        let secrets = vec![("tok.claims.c2lnbmF0dXJlLWhlYWRlcnM".to_string(), "tok.claims.held-by-the-app".to_string())];
        let (body, headers) = redact_values(
            b"plain",
            vec![("location".into(), "/api/x?t=tok.claims.c2lnbmF0dXJlLWhlYWRlcnM".into()), ("content-type".into(), "text/plain".into())],
            &secrets,
        );
        assert_eq!(body, b"plain");
        assert_eq!(headers[0], ("location".to_string(), "/api/x?t=tok.claims.held-by-the-app".to_string()));
        assert_eq!(headers[1].1, "text/plain");
        // the signature alone is found too
        let (body, _) = redact_values(b"sig=c2lnbmF0dXJlLWhlYWRlcnM;", vec![], &secrets);
        assert_eq!(body, b"sig=held-by-the-app;");
        // binary bodies are searched as bytes
        let mut bin = vec![0xff, 0x00];
        bin.extend_from_slice(b"tok.claims.c2lnbmF0dXJlLWhlYWRlcnM");
        let (body, _) = redact_values(&bin, vec![], &secrets);
        assert!(!contains_bytes(&body, b"c2lnbmF0dXJlLWhlYWRlcnM"));
        assert_eq!(&body[..2], &[0xff, 0x00]);
    }

    #[test]
    fn an_encoded_token_empties_the_body_and_drops_the_header() {
        // follow-up 6: the fail-closed branch, reached. An opaque token with characters that percent-encoding changes.
        const TOKEN: &str = "opaque/token+with=odd~chars-6e6e";
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let secrets = vec![(TOKEN.to_string(), HELD.to_string())];
        let pct = percent_encoding::utf8_percent_encode(TOKEN, percent_encoding::NON_ALPHANUMERIC).to_string();
        let cases: Vec<Vec<u8>> = vec![
            format!("{{\"b64\":\"{}\"}}", B64.encode(TOKEN)).into_bytes(),
            format!("{{\"b64url\":\"{}\"}}", URL_SAFE_NO_PAD.encode(TOKEN)).into_bytes(),
            // inside a longer encoded value, at another byte alignment
            format!("{{\"inner\":\"{}\"}}", URL_SAFE_NO_PAD.encode(format!("x={TOKEN}"))).into_bytes(),
            format!("{{\"inner2\":\"{}\"}}", B64.encode(format!("xy:{TOKEN};"))).into_bytes(),
            format!("next=%2Fapi%3Ft%3D{}", pct.replace("%2D", "-")).into_bytes(),
            format!("lower={}", pct.to_ascii_lowercase()).into_bytes(),
        ];
        for body in cases {
            let (out, _) = redact_values(&body, vec![], &secrets);
            assert!(out.is_empty(), "passed: {}", String::from_utf8_lossy(&body));
        }
        let (out, headers) = redact_values(
            b"fine",
            vec![("location".into(), format!("/api/x?t={}", URL_SAFE_NO_PAD.encode(TOKEN))), ("content-type".into(), "text/plain".into())],
            &secrets,
        );
        assert_eq!(out, b"fine", "an answer without the token passes");
        assert_eq!(headers, vec![("content-type".to_string(), "text/plain".to_string())]);
        // the plain form is still replaced, not emptied
        let (out, _) = redact_values(format!("t={TOKEN}").as_bytes(), vec![], &secrets);
        assert_eq!(out, b"t=held-by-the-app");
    }

    #[test]
    fn credentials_omit_sends_no_cookies() {
        // every fake answer sets SESSION=s and XSRF-TOKEN; an "omit" call must send neither cookie nor an XSRF header
        // taken from the jar (follow-up 8: the XSRF half is real now that the jar holds one)
        let f = fake(vec![(200, b"{}".to_vec()), (204, vec![]), (204, vec![])]);
        let b = Bridge::new(f.base.clone());
        run(b.send(req("GET", "/api/auth/csrf", &[], None))).unwrap();
        run(b.send(omitting(req("POST", "/api/auth/logout", &[("Authorization", "Bearer x")], None)))).unwrap();
        run(b.send(req("POST", "/api/auth/logout", &[], None))).unwrap();
        let seen = f.seen.lock().unwrap();
        assert_eq!(header_of(&seen[1], "cookie"), None, "omit sent the jar's cookies");
        assert_eq!(header_of(&seen[1], "x-xsrf-token"), None, "omit sent the jar's XSRF token");
        let jar = header_of(&seen[2], "cookie").unwrap_or_default();
        assert!(jar.contains("SESSION=s") && jar.contains("XSRF-TOKEN=xsrf-from-the-jar"), "the jar works otherwise: {jar}");
        assert_eq!(header_of(&seen[2], "x-xsrf-token").as_deref(), Some("xsrf-from-the-jar"), "the jar's XSRF goes otherwise");
    }

    #[test]
    fn this_computer_registers_as_a_desktop() {
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&desktop_kind(br#"{"name":"n","kind":"web"}"#)).unwrap()["kind"], "desktop");
        assert_eq!(desktop_kind(br#"{"kind":"android"}"#), br#"{"kind":"android"}"#.to_vec());
        assert_eq!(desktop_kind(b"not json"), b"not json".to_vec());
        let f = fake(vec![(201, b"{}".to_vec()), (200, b"{}".to_vec()), (200, b"{}".to_vec())]);
        let b = Bridge::new(f.base.clone());
        run(b.send(req("POST", "/api/devices", &[("Content-Type", "application/json")], Some(br#"{"name":"n","kind":"web","boxPub":"a","signPub":"b"}"#)))).unwrap();
        run(b.send(req("POST", "/api/pair", &[("Content-Type", "application/json")], Some(br#"{"newPub":"k","name":"n","kind":"web"}"#)))).unwrap();
        run(b.send(req("POST", "/api/entities", &[("Content-Type", "application/json")], Some(br#"{"kind":"web"}"#)))).unwrap();
        let seen = f.seen.lock().unwrap();
        for raw in &seen[..2] {
            let v: serde_json::Value = serde_json::from_slice(&body_of(raw)).unwrap();
            assert_eq!(v["kind"], "desktop", "{}", request_line(raw));
        }
        assert_eq!(body_of(&seen[2]), br#"{"kind":"web"}"#.to_vec(), "other calls go as they came");
    }

    #[test]
    fn signing_out_forgets_the_token_even_when_the_server_cannot_be_reached() {
        let store = MemoryTokenStore::default();
        store.set(Some("t".into()));
        let b = Bridge::with_store(unreachable(), Box::new(store));
        assert_eq!(run(b.send(req("DELETE", "/api/auth/session", &[("Authorization", "Bearer held-by-the-app")], None))).unwrap_err(), "network");
        assert_eq!(b.device.get(), None);
    }

    #[test]
    fn a_token_that_is_not_a_jwt_is_replaced_whole() {
        assert_eq!(page_token("opaque-secret", Slot::Device), "held-by-the-app");
        assert_eq!(page_token("a.b.c", Slot::Device), "a.b.held-by-the-app");
        assert_eq!(page_token("a.b", Slot::Device), "held-by-the-app");
        let (body, token) = redact_token_answer(br#"{"token":"opaque-secret","x":1}"#, dev);
        assert_eq!(token.as_deref(), Some("opaque-secret"));
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v, serde_json::json!({"token": "held-by-the-app", "x": 1}));
    }

    #[test]
    fn a_token_answer_that_cannot_be_read_reaches_the_page_empty() {
        // fails closed: never the raw bytes of a token call the bridge can't redact
        assert_eq!(redact_token_answer(b"token=raw-secret", dev), (Vec::new(), None));
        assert_eq!(redact_token_answer(br#"["raw-secret"]"#, dev), (Vec::new(), None));
        let (body, token) = redact_token_answer(br#"{"token":{"value":"raw-secret"}}"#, dev);
        assert_eq!(token, None);
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&body).unwrap(), serde_json::json!({"token": null}));
        // a pairing poll that isn't done yet has no token and passes unchanged
        assert_eq!(redact_token_answer(br#"{"status":"open"}"#, dev), (br#"{"status":"open"}"#.to_vec(), None));
        let f = fake(vec![(200, b"token=raw-secret".to_vec())]);
        let b = holding(f.base.clone(), "device-secret-0e0e");
        let r = run(b.send(req("POST", "/api/auth/token/refresh", &[("Authorization", "Bearer held-by-the-app")], Some(b"{}")))).unwrap();
        assert_eq!(r.body, "");
    }

    #[test]
    fn empty_path_segments_are_refused() {
        for p in ["/api//auth/token", "/api/auth//token", "//api/x"] {
            assert!(resolve_target(&base(), p).is_err(), "{p}");
        }
        assert!(resolve_target(&base(), "/api/x/").is_ok(), "a trailing slash is fine");
    }

    #[test]
    fn a_sign_out_during_a_token_call_wins() {
        // follow-up 8: no timing. The refresh is in flight (its request reached the server, whose answer waits on a
        // gate); the sign-out then runs to the end; then the gate opens. The late token must not be kept, must not reach
        // the page, and the session it stands for is ended (a third request).
        let (f, open) = gated_fake(
            vec![("POST /api/auth/token/refresh", 200, br#"{"token":"late-secret-3c4d"}"#.to_vec()), ("DELETE /api/auth/session", 204, vec![])],
            "POST /api/auth/token/refresh",
        );
        let store = MemoryTokenStore::default();
        store.set(Some("device-secret-3e3e".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(store));
        std::thread::scope(|s| {
            let refresh = s.spawn(|| run(b.send(req("POST", "/api/auth/token/refresh", &[("Authorization", "Bearer held-by-the-app")], Some(b"{}")))));
            wait_for(&f, 1);
            assert!(request_line(&f.seen.lock().unwrap()[0]).starts_with("POST /api/auth/token/refresh "), "the refresh is in flight");
            run(b.send(req("DELETE", "/api/auth/session", &[("Authorization", "Bearer held-by-the-app")], None))).unwrap();
            assert_eq!(b.device.get(), None, "signed out while the refresh waits");
            open.send(()).unwrap();
            let r = refresh.join().unwrap().unwrap();
            assert!(!text(&r).contains("late-secret-3c4d"));
        });
        assert_eq!(b.device.get(), None, "the late token came back after the sign-out");
        wait_for(&f, 3);
        let seen = f.seen.lock().unwrap();
        assert_eq!(seen.len(), 3, "the late session was ended");
        assert_eq!(header_of(&seen[1], "authorization").as_deref(), Some("Bearer device-secret-3e3e"), "the sign-out");
        assert!(request_line(&seen[2]).starts_with("DELETE /api/auth/session "), "{}", request_line(&seen[2]));
        assert_eq!(header_of(&seen[2], "authorization").as_deref(), Some("Bearer late-secret-3c4d"));
        assert_eq!(header_of(&seen[2], "cookie"), None);
    }

    #[test]
    fn a_pairing_refresh_racing_its_promotion_lands_in_the_device_slot() {
        // follow-up 4: the pairing token P is refreshed (the server ends P's session, answers P2) while this computer's
        // registration makes P the device's. P2 must end up the device's, not P (ended) and not the pairing slot.
        let b = Bridge::new(parse_base("http://127.0.0.1:9").unwrap());
        b.pairing.set(Some("pairing-P".into()));
        let pairing_started = b.pairing_ends.load(Ordering::SeqCst);
        let sign_outs = b.sign_outs.load(Ordering::SeqCst);
        // the refresh went out with P; meanwhile the registration completes
        assert!(b.promote_pairing("pairing-P", sign_outs));
        assert_ne!(b.pairing_ends.load(Ordering::SeqCst), pairing_started, "a promotion ends the pairing slot");
        // now the refresh's answer arrives
        assert!(b.keep_pairing_token("pairing-P2".into(), Some(pairing_started), Some("pairing-P"), sign_outs));
        assert_eq!(b.device.get().as_deref(), Some("pairing-P2"));
        assert_eq!(b.pairing.get(), None);
        // a pairing refresh racing a sign-out of the pairing slot is still not kept anywhere
        b.pairing.set(Some("pairing-Q".into()));
        let started = b.pairing_ends.load(Ordering::SeqCst);
        b.retire_pairing(None);
        assert!(!b.keep_pairing_token("pairing-Q2".into(), Some(started), Some("pairing-Q"), sign_outs));
        assert_eq!(b.device.get().as_deref(), Some("pairing-P2"));
        assert_eq!(b.pairing.get(), None);
    }

    #[test]
    fn a_refresh_with_no_slot_stores_its_token_nowhere() {
        // review #6 follow-up 5: a refresh the page sent without a bearer of ours is not the device's; its token is kept
        // from the page (stand-in), stored in no slot, and its session is ended (nobody holds it)
        let f = fake(vec![(200, br#"{"token":"orphan-secret-5a5a"}"#.to_vec()), (204, vec![])]);
        let disk = Shared::default();
        disk.set(Some("device-secret-5b5b".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        // a cookie session's refresh (with no cookie session here the token would be the account's, follow-up 2)
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        let r = run(b.send(req("POST", "/api/auth/token/refresh", &[], Some(b"{}")))).unwrap();
        assert!(!text(&r).contains("orphan-secret-5a5a"));
        assert_eq!(disk.get().as_deref(), Some("device-secret-5b5b"), "the sync token was replaced");
        assert_eq!(b.pairing.get(), None);
        let seen = f.seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "the orphan's session was ended");
        assert!(request_line(&seen[1]).starts_with("DELETE /api/auth/session "));
        assert_eq!(header_of(&seen[1], "authorization").as_deref(), Some("Bearer orphan-secret-5a5a"));
    }

    #[test]
    fn a_refresh_with_no_slot_gives_a_stand_in_that_stands_for_nothing() {
        // PR #8 follow-up 8: the orphan's stand-in must not be one a held token has. With an opaque device token both
        // were "held-by-the-app", so the orphan's stand-in, sent back as a bearer, carried sync's token.
        let f = fake(vec![(200, br#"{"token":"orphan-secret-8a8a"}"#.to_vec()), (204, vec![]), (200, b"{}".to_vec())]);
        let disk = Shared::default();
        disk.set(Some("device-secret-8b8b".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        let r = run(b.send(req("POST", "/api/auth/token/refresh", &[], Some(b"{}")))).unwrap();
        let stand_in = serde_json::from_str::<serde_json::Value>(&text(&r)).unwrap()["token"].as_str().unwrap().to_string();
        assert_ne!(stand_in, crate::tokens::HELD, "the orphan got the device's stand-in");
        wait_for(&f, 2);
        let bearer = format!("Bearer {stand_in}");
        run(b.send(req("GET", "/api/sync/x", &[("Authorization", bearer.as_str())], None))).unwrap();
        let seen = f.seen.lock().unwrap();
        assert_eq!(header_of(&seen[2], "authorization"), None, "the orphan's stand-in carried a token");
        assert!(!String::from_utf8_lossy(&seen[2]).contains(stand_in.as_str()));
    }

    #[test]
    fn a_401_on_wellbeings_everyday_sync_ends_the_session_too() {
        // issue #28 M1: the everyday log and presence are sync's calls under wellbeing
        assert!(is_sync_call("/api/everyday/changes?after=0&limit=500") && is_sync_call("/api/everyday/presence"));
        assert!(!is_sync_call("/api/everyday") && !is_sync_call("/api/everydayx/changes"), "the wipe and look-alikes aren't");
        let f = fake(vec![(401, b"{}".to_vec()); 3]);
        let disk = Shared::default();
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        let ended = counting(&b);
        // this computer's token on the log's push (no cookie session: the device token goes on it)
        disk.set(Some("device-secret-e1".into()));
        run(b.send(req("POST", "/api/everyday/changes", &[], Some(br#"{"deviceId":"d","changes":[]}"#)))).unwrap();
        assert_eq!(ended.load(Ordering::SeqCst), 1);
        assert_eq!(disk.get(), None, "the refused token is forgotten");
        // a cookie session's presence
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        run(b.send(req("PUT", "/api/everyday/presence", &[], Some(b"{}")))).unwrap();
        assert_eq!(ended.load(Ordering::SeqCst), 2);
        assert!(!b.has_session_cookie(&f.base));
    }

    #[test]
    fn a_401_on_sync_signs_this_computer_out_and_erases_nothing() {
        // Ruling 2026-12-01: a password change or an ended session (401 on sync, the device still listed) forgets this
        // computer's sign-in (token, cookies) and asks to sign in (the session-ended hook reloads the start page); the
        // device id stays and nothing is erased
        let f = fake(vec![(401, b"{}".to_vec()); 6]);
        let disk = Shared::default();
        let ids = Shared::default();
        ids.set(Some("dev-this-computer".into()));
        let b = Bridge::with_stores(f.base.clone(), Box::new(disk.clone()), Box::new(ids.clone()));
        let ended = counting(&b);
        let count = || ended.load(Ordering::SeqCst);
        // nothing of this computer's on it: a sign-in page's 401
        run(b.send(req("GET", "/api/relay/batches", &[], None))).unwrap();
        assert_eq!(count(), 0);
        // this computer's token on a sync call (no cookie session: the device token goes on it)
        disk.set(Some("device-secret-r1".into()));
        b.jar.add_cookie_str("XSRF-TOKEN=x; Path=/", &f.base);
        run(b.send(req("GET", "/api/relay/batches?after=0", &[], None))).unwrap();
        assert_eq!(count(), 1);
        assert_eq!(disk.get(), None, "the refused token is forgotten");
        assert!(b.jar.cookies(&f.base).is_none(), "the cookies are forgotten too");
        // an account call's 401 with the token: not sync, nothing
        disk.set(Some("device-secret-r2".into()));
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        assert_eq!(count(), 1);
        // a cookie session's sync call (the jar's session cookie): the jar is emptied
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        run(b.send(req("GET", "/api/devices", &[], None))).unwrap();
        assert_eq!(count(), 2);
        assert!(!b.has_session_cookie(&f.base));
        run(b.send(req("PUT", "/api/relay/presence", &[], Some(b"{}")))).unwrap();
        assert_eq!(count(), 2, "nothing of this computer's was on it");
        // the bearer way (server URL, the page's stand-in for this computer's token)
        disk.set(Some("device-secret-r3".into()));
        let url = format!("{}api/relay/batches", f.base);
        run(b.send(req("GET", &url, &[("Authorization", "Bearer held-by-the-app")], None))).unwrap();
        assert_eq!(count(), 3);
        assert_eq!(header_of(&f.seen.lock().unwrap()[5], "authorization").as_deref(), Some("Bearer device-secret-r3"));
        assert_eq!(ids.get().as_deref(), Some("dev-this-computer"), "the device id stays for the check after sign-in");
    }

    fn device_list(entries: &[(&str, bool)]) -> Vec<u8> {
        let list: Vec<serde_json::Value> = entries
            .iter()
            .map(|(id, current)| serde_json::json!({"id": id, "name": "x", "kind": "desktop", "current": current, "live": current}))
            .collect();
        serde_json::to_vec(&list).unwrap()
    }

    #[test]
    fn the_device_id_is_learnt_from_the_registration_and_the_list() {
        let f = fake(vec![
            (201, br#"{"id":"dev-registered","kind":"desktop","current":true}"#.to_vec()),
            (200, device_list(&[("dev-phone", false), ("dev-registered", true)])),
            (200, device_list(&[("dev-phone", false), ("dev-registered", false)])),
        ]);
        let disk = Shared::default();
        disk.set(Some("device-secret-L".into()));
        let ids = Shared::default();
        let b = Bridge::with_stores(f.base.clone(), Box::new(disk), Box::new(ids.clone()));
        let ended = counting(&b);
        run(b.send(req("POST", "/api/devices", &[], Some(br#"{"name":"PC","kind":"desktop"}"#)))).unwrap();
        assert_eq!(ids.get().as_deref(), Some("dev-registered"));
        run(b.send(req("GET", "/api/devices", &[], None))).unwrap();
        // signed in again elsewhere: listed, not current (a re-bind is due): still this computer's, nothing wiped
        run(b.send(req("GET", "/api/devices", &[], None))).unwrap();
        assert_eq!(ids.get().as_deref(), Some("dev-registered"));
        assert_eq!(ended.load(Ordering::SeqCst), 0);
    }

    /// The server's 401 for every call of a sign-in whose device was unlinked from another device (onelifestack-app #791,
    /// API.md Errors).
    const UNLINKED: &[u8] = br#"{"status":401,"title":"Unauthorized","code":"device_unlinked","detail":"This device was unlinked from your account"}"#;

    /// A 401 the page reads as a plain sign-out: no `device_unlinked` in it (issue #36 ruling 5).
    fn plain_401_for_the_page(r: &ApiResponse) -> bool {
        r.status == 401 && !String::from_utf8_lossy(&B64.decode(&r.body).unwrap()).contains("device_unlinked")
    }

    #[test]
    fn device_unlinked_on_a_call_erases() {
        // issue #29 (owner decision 2026-12-05, #791): any call carrying this computer's sign-in (sync's token, the page's
        // stand-in for it, the cookie session) answered 401 device_unlinked, no sign-out here: the erase runs, and the
        // answer never reaches the page. Sync call or account call alike; nobody's account needs to be known first
        let push = br#"{"deviceId":"dev-this","changes":[]}"#;
        // method, path ("absolute:" the server URL), the page's headers, body, on the cookie session
        type Call<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)], Option<&'a [u8]>, bool);
        let calls: [Call; 6] = [
            ("GET", "/api/devices", &[], None, false),
            ("POST", "/api/everyday/changes", &[], Some(push.as_slice()), false),
            ("GET", "/api/auth/me", &[], None, false),
            ("GET", "/api/relay/batches?after=0", &[], None, false),
            ("GET", "absolute:/api/relay/batches", &[("Authorization", "Bearer held-by-the-app")], None, false),
            ("GET", "/api/everyday/changes?after=0", &[], None, true),
        ];
        for (method, path, headers, body, cookie) in calls {
            let f = fake(vec![(401, UNLINKED.to_vec())]);
            let s = Stores::paired("u-paired");
            if cookie {
                s.disk.set(None);
            }
            let b = s.bridge(&f.base);
            if cookie {
                b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
            }
            let (ended, erased) = (counting(&b), counting_unlinked(&b));
            let url = path.strip_prefix("absolute:").map(|p| format!("{}{}", f.base, &p[1..])).unwrap_or(path.to_string());
            let r = run(b.send(req(method, &url, headers, body)));
            assert_eq!(r.err().as_deref(), Some("network"), "{method} {path}: the answer reached the page");
            assert_eq!(erased.load(Ordering::SeqCst), 1, "{method} {path}: not erased");
            assert_eq!(ended.load(Ordering::SeqCst), 0, "{method} {path}");
        }
    }

    #[test]
    fn a_plain_401_erases_nothing() {
        // a sign-out, a password change, "sign out everywhere": a bare 401 (no body); a body with another code, a 403 that
        // says device_unlinked, or a device_unlinked on a call with nothing of this computer's on it: no erase
        let answers: [(u16, &[u8], bool); 6] = [
            (401, b"", true),
            (401, b"{}", true),
            (401, br#"{"status":401,"code":"unauthorized"}"#, true),
            (401, br#"{"error":"device_unlinked"}"#, true),
            (403, br#"{"status":403,"code":"device_unlinked"}"#, true),
            (401, UNLINKED, false),
        ];
        for (status, answer, ours) in answers {
            let f = fake(vec![(status, answer.to_vec())]);
            let s = Stores::paired("u-paired");
            if !ours {
                s.disk.set(None);
            }
            let b = s.bridge(&f.base);
            let erased = counting_unlinked(&b);
            let r = run(b.send(req("GET", "/api/devices", &[], None))).unwrap();
            assert_eq!(r.status, status, "{}", String::from_utf8_lossy(answer));
            assert_eq!(erased.load(Ordering::SeqCst), 0, "{status} {}", String::from_utf8_lossy(answer));
            if answer == UNLINKED {
                assert!(plain_401_for_the_page(&r), "device_unlinked on nothing of this computer's reached the page");
            }
            assert_eq!(s.ids.get().as_deref(), Some("dev-this"));
        }
    }

    #[test]
    fn a_404_not_found_or_a_device_missing_from_the_list_erases_nothing() {
        // review of #32: the server answers `not_found` for a missing route as for an unknown device, so a 404 never
        // erases (a re-bind's, the everyday push naming this device, a route that isn't there); neither does a list on
        // the paired account's sign-in without this computer's device. The answers reach the page
        let rebind = br#"{"name":"PC","kind":"desktop","rebind":{"deviceId":"dev-this","at":1,"sig":"x"}}"#;
        let push = br#"{"deviceId":"dev-this","changes":[]}"#;
        let not_found = br#"{"status":404,"title":"Not Found","code":"not_found"}"#.to_vec();
        let f = fake(vec![
            (200, me("u-paired")),
            (404, not_found.clone()),
            (404, not_found.clone()),
            (404, not_found.clone()),
            (404, b"<html>Not Found</html>".to_vec()),
            (200, device_list(&[("dev-phone", false), ("dev-new-browser", false)])),
        ]);
        let s = Stores::paired("u-paired");
        let b = s.bridge(&f.base);
        let (ended, erased) = (counting(&b), counting_unlinked(&b));
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        assert_eq!(run(b.send(req("POST", "/api/devices", &[], Some(rebind)))).unwrap().status, 404);
        assert_eq!(run(b.send(req("POST", "/api/everyday/changes", &[], Some(push)))).unwrap().status, 404);
        assert_eq!(run(b.send(req("GET", "/api/everyday/not-a-route", &[], None))).unwrap().status, 404);
        assert_eq!(run(b.send(req("POST", "/api/everyday/changes", &[], Some(push)))).unwrap().status, 404);
        assert_eq!(run(b.send(req("GET", "/api/devices", &[], None))).unwrap().status, 200);
        assert_eq!((erased.load(Ordering::SeqCst), ended.load(Ordering::SeqCst)), (0, 0));
        assert_eq!(s.disk.get().as_deref(), Some("device-secret-M"), "a 404 forgot the sign-in");
        // the erase hook is reached from the device_unlinked judgement only
        let code = include_str!("bridge.rs").split("#[cfg(test)]\nmod tests").next().unwrap();
        assert!(!code.contains("NOT_FOUND"), "a 404 is looked at again");
    }

    #[test]
    fn device_unlinked_after_a_sign_out_here_erases_nothing() {
        // the self sign-out mark is set (the page's Sign out unlinked this device): a device_unlinked only signs out, as
        // a plain 401 does. Issue #36 ruling 5 (review #5; this replaces "the answer reaches the page"): the page gets a
        // plain 401, never device_unlinked, which the web app on develop would take as its own erase
        let f = fake(vec![(401, UNLINKED.to_vec())]);
        let s = Stores::paired("u-paired");
        s.mark.set(Some("dev-this".into()));
        let b = s.bridge(&f.base);
        let (ended, erased) = (counting(&b), counting_unlinked(&b));
        let r = run(b.send(req("GET", "/api/everyday/changes?after=0", &[], None))).unwrap();
        assert_eq!(r.status, 401);
        let body = B64.decode(&r.body).unwrap();
        assert!(!crate::signin::is_device_unlinked(401, &body), "the page got device_unlinked: {}", String::from_utf8_lossy(&body));
        assert!(!String::from_utf8_lossy(&body).contains("device_unlinked"));
        assert_eq!(body, br#"{"status":401,"title":"Unauthorized"}"#);
        assert_eq!(r.headers.iter().filter(|(k, _)| k == "content-type").map(|(_, v)| v.as_str()).collect::<Vec<_>>(), vec!["application/problem+json"]);
        assert_eq!((erased.load(Ordering::SeqCst), ended.load(Ordering::SeqCst)), (0, 1));
        assert_eq!(s.disk.get(), None, "the sign-in stayed");
        assert_eq!(s.ids.get().as_deref(), Some("dev-this"));
    }

    #[test]
    fn device_unlinked_during_a_sign_out_here_erases_nothing() {
        // no device id known yet, so no mark can be kept: a sign-out of this computer during the call is enough (the
        // server refuses this logout, so the token is still the one held when the call's answer comes back)
        let (f, open) = gated_fake(vec![("GET /api/relay/batches", 401, UNLINKED.to_vec()), ("POST /api/auth/logout", 403, vec![])], "GET /api/relay/batches");
        let s = Stores::paired("u-paired");
        s.ids.set(None);
        let b = s.bridge(&f.base);
        let erased = counting_unlinked(&b);
        std::thread::scope(|sc| {
            // a sync call is out; the page's Sign out goes and is done before its answer comes back
            let out = sc.spawn(|| run(b.send(req("GET", "/api/relay/batches", &[], None))));
            wait_for(&f, 1);
            run(b.send(req("POST", "/api/auth/logout", &[], None))).unwrap();
            assert_eq!(s.mark.get(), None, "no device id, nothing to mark");
            drop(open);
            assert!(plain_401_for_the_page(&out.join().unwrap().unwrap()), "issue #36 ruling 5: a plain 401 for the page");
        });
        assert_eq!(erased.load(Ordering::SeqCst), 0);
        assert_eq!(s.disk.get(), None, "the device_unlinked still signed out");
    }

    #[test]
    fn the_page_never_gets_device_unlinked() {
        // the pinned web app (onelifestack-app #792/#793, at 3b364f21 on) erases its own data on any 401 device_unlinked
        // it reads; here the native side owns the erase (the page would race it on the store, or erase after a Sign out
        // here, which keeps everything). So whatever the bridge decides, no answer it hands the page says device_unlinked:
        // an erase answers the call "network", every other case a plain 401 (issue #36 ruling 5)
        let push = br#"{"deviceId":"dev-this","changes":[]}"#;
        // what is held and how the call goes out: (what, mark set, sync token held, absolute URL with a stand-in, omit)
        let cases: [(&str, bool, bool, bool, bool); 6] = [
            ("the erase (this computer's sign-in)", false, true, false, false),
            ("a Sign out here (marked)", true, true, false, false),
            ("nothing of this computer's on the call", false, false, false, false),
            ("a stand-in that matches no token held", false, false, true, false),
            ("credentials omit", false, true, false, true),
            ("a sync push after a Sign out here", true, true, false, false),
        ];
        for (n, (what, marked, held, absolute, omit)) in cases.into_iter().enumerate() {
            let f = fake(vec![(401, UNLINKED.to_vec())]);
            let s = Stores::paired("u-paired");
            if marked {
                s.mark.set(Some("dev-this".into()));
            }
            if !held {
                s.disk.set(None);
            }
            let b = s.bridge(&f.base);
            let erased = counting_unlinked(&b);
            let mut r = if absolute {
                req("GET", &format!("{}api/relay/batches", f.base), &[("Authorization", "Bearer held-by-the-app")], None)
            } else if n == 5 {
                req("POST", "/api/everyday/changes", &[], Some(push.as_slice()))
            } else {
                req("GET", "/api/everyday/changes?after=0", &[], None)
            };
            if omit {
                r = omitting(r);
            }
            match run(b.send(r)) {
                Err(e) => {
                    assert_eq!(e, "network", "{what}");
                    assert_eq!(erased.load(Ordering::SeqCst), 1, "{what}: no answer for the page, yet no erase either");
                }
                Ok(r) => {
                    assert!(plain_401_for_the_page(&r), "{what}: the page got {}", String::from_utf8_lossy(&B64.decode(&r.body).unwrap()));
                    assert!(!r.headers.iter().any(|(k, v)| k.contains("device_unlinked") || v.contains("device_unlinked")), "{what}: {:?}", r.headers);
                    assert_eq!(erased.load(Ordering::SeqCst), 0, "{what}");
                }
            }
        }
        // the one place a device_unlinked becomes the page's plain 401: after every judgement, before the redaction
        let code = include_str!("bridge.rs").split("#[cfg(test)]\nmod tests").next().unwrap();
        let tail = code.split("pub async fn send(&self").nth(1).unwrap();
        let swap = tail.find("crate::signin::is_device_unlinked(401, &bytes) {\n            plain_401(headers)").expect("the plain 401 swap");
        assert!(swap < tail.find("redact_values(&bytes, headers, &self.secrets())").unwrap());
    }

    #[test]
    fn a_call_answered_while_an_erase_runs_stores_nothing() {
        // review of PR #38 (4): a call already past send()'s wiping check when the erase starts can be answered after
        // forget_all; its token, its pairing's promotion, a refreshed pairing token and a device id it names are dropped
        let b = Bridge::new(parse_base("http://127.0.0.1:9").unwrap());
        b.pairing.set(Some("pairing-P".into()));
        let sign_outs = b.sign_outs.load(Ordering::SeqCst);
        let ends = b.pairing_ends.load(Ordering::SeqCst);
        b.shut_here.store(true, Ordering::SeqCst);
        assert!(!b.keep_device_token("device-late".into(), sign_outs), "a token stored after the erase");
        assert!(!b.keep_pairing_token("pairing-late".into(), Some(ends), Some("pairing-P"), sign_outs));
        assert!(!b.promote_pairing("pairing-P", sign_outs), "a pairing promoted after the erase");
        b.learn_device_id("dev-late");
        b.learn_registration("dev-late");
        assert_eq!((b.device.get(), b.pairing.get().as_deref(), b.device_id.get(), b.paired_account.get()), (None, Some("pairing-P"), None, None));
        // the bridge open again: stored as before
        b.shut_here.store(false, Ordering::SeqCst);
        b.learn_device_id("dev-new");
        assert_eq!(b.device_id.get().as_deref(), Some("dev-new"));
        assert!(b.keep_device_token("device-new".into(), sign_outs));
        // the app's own check is revoke::wiping() (the process-wide flag), read in each of them
        let code = include_str!("bridge.rs").split("#[cfg(test)]\nmod tests").next().unwrap();
        for f in ["fn keep_device_token(", "fn keep_pairing_token(", "fn promote_pairing(", "fn learn_device_id(", "fn learn_registration("] {
            let body = code.split(f).nth(1).unwrap().split("\n    }\n").next().unwrap();
            assert!(body.contains("if self.wiping() {"), "{f} stores while an erase runs");
        }
        let w = code.split("fn wiping(&self) -> bool {").nth(1).unwrap().split("\n    }\n").next().unwrap();
        assert!(w.contains("crate::revoke::wiping()"));
    }

    #[test]
    fn a_sign_out_here_erases_nothing() {
        // issue #29: the page's own Sign out unlinks this computer's device (DELETE /api/devices/{id}), then signs out;
        // the next sign-in's list has no such device: nothing erased, the new registration is this computer's, and the
        // mark has done its work
        let f = fake(vec![
            (200, me("u-paired")),
            (204, vec![]),
            (204, vec![]),
            (200, me("u-paired")),
            (200, device_list(&[("dev-phone", false)])),
            (201, br#"{"id":"dev-new","kind":"desktop","current":true}"#.to_vec()),
        ]);
        let s = Stores::paired("u-paired");
        let b = s.bridge(&f.base);
        let (ended, erased) = (counting(&b), counting_unlinked(&b));
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        run(b.send(req("DELETE", "/api/devices/dev-this", &[], None))).unwrap();
        assert_eq!(s.mark.get().as_deref(), Some("dev-this"), "the unlink here isn't marked");
        run(b.send(req("POST", "/api/auth/logout", &[], None))).unwrap();
        // signed in again
        s.disk.set(Some("device-secret-again".into()));
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        assert_eq!(run(b.send(req("GET", "/api/devices", &[], None))).unwrap().status, 200, "the list was kept from the page");
        run(b.send(req("POST", "/api/devices", &[], Some(br#"{"name":"PC","kind":"desktop"}"#)))).unwrap();
        assert_eq!(erased.load(Ordering::SeqCst), 0, "a Sign out here erased");
        assert_eq!(ended.load(Ordering::SeqCst), 0);
        assert_eq!(s.ids.get().as_deref(), Some("dev-new"));
        assert_eq!(s.mark.get(), None, "the mark outlived the next registration");
    }

    #[test]
    fn a_sign_out_here_with_no_unlink_is_marked_too() {
        // the page's unlink is best effort (no device known, no answer in 5 s): the sign-out call alone marks, before it
        // goes out; a device id spelled with escapes is still this computer's
        for (method, path) in [("POST", "/api/auth/logout"), ("DELETE", "/api/auth/session"), ("DELETE", "/api/devices/dev%2Dthis")] {
            let (f, open) = gated_fake(vec![("POST /api/auth/logout", 204, vec![]), ("DELETE /api/auth/session", 204, vec![]), ("DELETE /api/devices/dev%2Dthis", 204, vec![])], "");
            drop(open);
            let s = Stores::paired("u-paired");
            let b = s.bridge(&f.base);
            run(b.send(req(method, path, &[], None))).unwrap();
            assert_eq!(s.mark.get().as_deref(), Some("dev-this"), "{method} {path}");
        }
        // another device's unlink (from this computer's devices page), or a logout sent with credentials "omit" (it ends
        // no sign-in of this computer's), is no sign-out here
        let f = fake(vec![(204, vec![]), (204, vec![])]);
        let s = Stores::paired("u-paired");
        let b = s.bridge(&f.base);
        run(b.send(req("DELETE", "/api/devices/dev-phone", &[], None))).unwrap();
        run(b.send(omitting(req("POST", "/api/auth/logout", &[], None)))).unwrap();
        assert_eq!(s.mark.get(), None);
    }

    #[test]
    fn a_sign_out_here_cut_short_by_a_crash_still_erases_nothing() {
        // issue #29: the mark is kept before the unlink goes out; the app dies before the logout. After a restart (a new
        // bridge on the same stores) the list without the device erases nothing
        let s = Stores::paired("u-paired");
        {
            let (f, open) = gated_fake(vec![("DELETE /api/devices/dev-this", 204, vec![])], "DELETE /api/devices/dev-this");
            let b = s.bridge(&f.base);
            std::thread::scope(|sc| {
                let out = sc.spawn(|| run(b.send(req("DELETE", "/api/devices/dev-this", &[], None))));
                wait_for(&f, 1);
                assert_eq!(s.mark.get().as_deref(), Some("dev-this"), "the mark wasn't kept before the unlink went out");
                // the crash: this run ends right after the unlink, the logout never goes out
                drop(open);
                let _ = out.join();
            });
        }
        // the next start: the device is gone from the list, and even a device_unlinked (which the server doesn't send
        // for this computer's own unlink) erases nothing
        let f = fake(vec![(200, me("u-paired")), (200, device_list(&[("dev-phone", false)])), (401, UNLINKED.to_vec())]);
        let b = s.bridge(&f.base);
        let erased = counting_unlinked(&b);
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        assert_eq!(run(b.send(req("GET", "/api/devices", &[], None))).unwrap().status, 200);
        assert!(plain_401_for_the_page(&run(b.send(req("GET", "/api/relay/batches", &[], None))).unwrap()));
        assert_eq!(erased.load(Ordering::SeqCst), 0, "a Sign out here cut short by a crash erased");
    }

    #[test]
    fn unlinked_while_offline_erases_once_back_online_with_no_sign_in() {
        // issue #29: a lost computer, unlinked from another device while it was offline. Offline nothing happens; at the
        // next start online (a new bridge on the same stores, nobody's account known yet) its first call answers
        // device_unlinked, and the erase runs with no sign-in needed
        let s = Stores::paired("u-paired");
        let b = s.bridge(&unreachable());
        let erased = counting_unlinked(&b);
        assert!(run(b.send(req("GET", "/api/devices", &[], None))).is_err());
        assert!(run(b.send(req("POST", "/api/everyday/changes", &[], Some(br#"{"deviceId":"dev-this","changes":[]}"#)))).is_err());
        assert_eq!(erased.load(Ordering::SeqCst), 0);
        assert_eq!((s.ids.get().as_deref(), s.disk.get().as_deref()), (Some("dev-this"), Some("device-secret-M")));
        let f = fake(vec![(401, UNLINKED.to_vec())]);
        let b = s.bridge(&f.base);
        let (ended, erased) = (counting(&b), counting_unlinked(&b));
        assert_eq!(run(b.send(req("GET", "/api/everyday/changes?after=0", &[], None))).err().as_deref(), Some("network"));
        assert_eq!((ended.load(Ordering::SeqCst), erased.load(Ordering::SeqCst)), (0, 1));
    }

    #[test]
    fn a_mark_the_list_still_shows_listed_goes_and_the_erase_is_back() {
        // review of #29: a Sign out here whose unlink never reached the server leaves a mark; the next sign-in's list
        // still shows the device, so the mark is cleared, and a later unlink from elsewhere erases again
        let f = fake(vec![(200, me("u-paired")), (200, device_list(&[("dev-this", true)])), (401, UNLINKED.to_vec())]);
        let s = Stores::paired("u-paired");
        s.mark.set(Some("dev-this".into()));
        let b = s.bridge(&f.base);
        let erased = counting_unlinked(&b);
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        run(b.send(req("GET", "/api/devices", &[], None))).unwrap();
        assert_eq!(s.mark.get(), None, "a stale mark stayed");
        assert_eq!(run(b.send(req("GET", "/api/devices", &[], None))).err().as_deref(), Some("network"));
        assert_eq!(erased.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_list_asked_for_before_a_sign_out_here_keeps_its_mark() {
        // review of #29: a list that left before the mark was made (it can still show the device) clears nothing
        let (f, open) = gated_fake(
            vec![("GET /api/devices", 200, device_list(&[("dev-this", true)])), ("DELETE /api/devices/dev-this", 204, vec![])],
            "GET /api/devices",
        );
        let s = Stores::paired("u-paired");
        let b = s.bridge(&f.base);
        std::thread::scope(|sc| {
            let list = sc.spawn(|| run(b.send(req("GET", "/api/devices", &[], None))));
            wait_for(&f, 1);
            run(b.send(req("DELETE", "/api/devices/dev-this", &[], None))).unwrap();
            drop(open);
            list.join().unwrap().unwrap();
        });
        assert_eq!(s.mark.get().as_deref(), Some("dev-this"), "an older list cleared the mark");
    }

    #[test]
    fn a_mark_that_cant_be_kept_stops_the_unlink_here() {
        // review of #29: Credential Manager refused the mark; the unlink doesn't go out, so it can't later read as one
        // from elsewhere
        let f = fake(vec![(204, vec![])]);
        let s = Stores::paired("u-paired");
        let b = Bridge::with_all_stores(
            f.base.clone(),
            Box::new(s.disk.clone()),
            Box::new(s.ids.clone()),
            Box::new(s.accounts.clone()),
            Box::new(Refusing),
        );
        assert_eq!(run(b.send(req("DELETE", "/api/devices/dev-this", &[], None))).err().as_deref(), Some("network"));
        assert!(f.seen.lock().unwrap().is_empty(), "the unlink went out unmarked");
    }

    #[test]
    fn a_re_bind_of_the_marked_device_clears_a_stale_mark() {
        // a logout only (no unlink): signed in again, the page re-binds the very device marked, so it lives; a later
        // device_unlinked must erase
        let rebind = br#"{"name":"PC","kind":"desktop","rebind":{"deviceId":"dev-this","at":1,"sig":"x"}}"#;
        let f = fake(vec![(200, br#"{"id":"dev-this","kind":"desktop","current":true}"#.to_vec()), (401, UNLINKED.to_vec())]);
        let s = Stores::paired("u-paired");
        s.mark.set(Some("dev-this".into()));
        let b = s.bridge(&f.base);
        let erased = counting_unlinked(&b);
        run(b.send(req("POST", "/api/devices", &[], Some(rebind)))).unwrap();
        assert_eq!(s.mark.get(), None, "a stale mark stayed");
        assert_eq!(run(b.send(req("GET", "/api/devices", &[], None))).err().as_deref(), Some("network"));
        assert_eq!(erased.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_erase_forgets_every_token_the_device_and_the_mark() {
        let f = fake(vec![]);
        let s = Stores::paired("u-paired");
        s.mark.set(Some("dev-older".into()));
        let b = s.bridge(&f.base);
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        b.forget_all();
        assert_eq!((s.disk.get(), s.ids.get(), s.accounts.get(), s.mark.get()), (None, None, None, None));
        assert!(!b.has_session_cookie(&f.base));
    }

    /// The stores a bridge keeps in Credential Manager, shared so a "restart" (a new bridge) finds them: sync's token,
    /// this computer's device id `dev-this`, its account and the self sign-out mark.
    struct Stores {
        disk: Shared,
        ids: Shared,
        accounts: Shared,
        mark: Shared,
    }
    impl Stores {
        fn paired(account: &str) -> Self {
            let s = Stores { disk: Shared::default(), ids: Shared::default(), accounts: Shared::default(), mark: Shared::default() };
            s.disk.set(Some("device-secret-M".into()));
            s.ids.set(Some("dev-this".into()));
            s.accounts.set(Some(account.into()));
            s
        }
        fn bridge(&self, base: &Url) -> Bridge {
            Bridge::with_all_stores(
                base.clone(),
                Box::new(self.disk.clone()),
                Box::new(self.ids.clone()),
                Box::new(self.accounts.clone()),
                Box::new(self.mark.clone()),
            )
        }
    }

    /// A bridge whose unlinked hook (the erase) counts.
    fn counting_unlinked(b: &Bridge) -> Arc<std::sync::atomic::AtomicU32> {
        let hits = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let h = hits.clone();
        b.on_unlinked(Box::new(move || {
            h.fetch_add(1, Ordering::SeqCst);
        }));
        hits
    }

    #[test]
    fn a_403_pkce_claimer_reaches_the_page_untouched() {
        let body = br#"{"status":403,"code":"pkce_claimer","detail":"x"}"#;
        let f = fake(vec![(403, body.to_vec())]);
        let disk = Shared::default();
        disk.set(Some("device-secret-K".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        let ended = counting(&b);
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        let r = run(b.send(req("POST", "/api/pair/p-1/approve", &[], Some(b"{}")))).unwrap();
        assert_eq!(r.status, 403);
        assert_eq!(text(&r).as_bytes(), body);
        assert_eq!(ended.load(Ordering::SeqCst), 0);
        assert_eq!(disk.get().as_deref(), Some("device-secret-K"), "a 403 forgot the sign-in");
        assert!(b.has_session_cookie(&f.base), "a 403 ended the session");
    }

    #[test]
    fn a_410_claimer_gone_reaches_the_page_untouched() {
        // issue #28: the new device's poll (GET /api/pair/{id}) when the device that approved it was signed out or
        // unlinked meanwhile (PairingService: 410 claimer_gone): the page shows "Start again"; nothing here changes
        let body = br#"{"status":410,"code":"claimer_gone","detail":"The device that approved this was signed out. Start again"}"#;
        let f = fake(vec![(410, body.to_vec())]);
        let disk = Shared::default();
        disk.set(Some("device-secret-G".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        let ended = counting(&b);
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        let r = run(b.send(req("GET", "/api/pair/p-1", &[], None))).unwrap();
        assert_eq!(r.status, 410);
        assert_eq!(text(&r).as_bytes(), body);
        assert_eq!(ended.load(Ordering::SeqCst), 0);
        assert_eq!(disk.get().as_deref(), Some("device-secret-G"), "a 410 forgot the sign-in");
        assert!(b.has_session_cookie(&f.base), "a 410 ended the session");
        assert_eq!(b.pairing.get(), None, "a 410 brought a pairing token");
    }

    /// A bridge with this computer's device `dev-this` paired with account `paired` (none: an install from before the
    /// account was recorded), signed in with a token; its session-ended hook counts.
    type Counter = Arc<std::sync::atomic::AtomicU32>;
    fn paired_bridge(f: &Fake, paired: Option<&str>) -> (Bridge, Shared, Shared, Counter) {
        let disk = Shared::default();
        disk.set(Some("device-secret-A".into()));
        let (ids, accounts) = (Shared::default(), Shared::default());
        ids.set(Some("dev-this".into()));
        accounts.set(paired.map(str::to_string));
        let b = Bridge::with_account_store(f.base.clone(), Box::new(disk), Box::new(ids.clone()), Box::new(accounts.clone()));
        let ended = counting(&b);
        (b, ids, accounts, ended)
    }
    fn me(id: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"id": id, "email": format!("{id}@example.invalid")})).unwrap()
    }

    #[test]
    fn the_paired_account_is_recorded_at_registration() {
        let f = fake(vec![(200, me("u-alice")), (201, br#"{"id":"dev-registered","kind":"desktop","current":true}"#.to_vec())]);
        let disk = Shared::default();
        disk.set(Some("device-secret-P".into()));
        let (ids, accounts) = (Shared::default(), Shared::default());
        let b = Bridge::with_account_store(f.base.clone(), Box::new(disk), Box::new(ids.clone()), Box::new(accounts.clone()));
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        run(b.send(req("POST", "/api/devices", &[], Some(br#"{"name":"PC","kind":"desktop"}"#)))).unwrap();
        assert_eq!(ids.get().as_deref(), Some("dev-registered"));
        assert_eq!(accounts.get().as_deref(), Some("u-alice"));
    }

    #[test]
    fn another_account_on_this_computer_erases_nothing() {
        // another account signs in (its list never has this computer's device), registers anew: no hook, the sign-in
        // stays, the device id and account are the new registration's
        let f = fake(vec![(200, me("u-bob")), (200, device_list(&[("dev-bob-phone", true)])), (201, br#"{"id":"dev-bob-pc","kind":"desktop","current":true}"#.to_vec())]);
        let (b, ids, accounts, ended) = paired_bridge(&f, Some("u-alice"));
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        run(b.send(req("GET", "/api/devices", &[], None))).unwrap();
        run(b.send(req("POST", "/api/devices", &[], Some(br#"{"name":"PC","kind":"desktop"}"#)))).unwrap();
        assert_eq!(ended.load(Ordering::SeqCst), 0);
        assert_eq!((ids.get().as_deref(), accounts.get().as_deref()), (Some("dev-bob-pc"), Some("u-bob")));
        assert_eq!(b.device.get().as_deref(), Some("device-secret-A"), "the new sign-in stays");
    }

    #[test]
    fn a_new_device_taken_from_the_list_takes_the_signed_in_account_too() {
        // issue #28 M2: the id held isn't listed, `current` is this sign-in's: both the id and the account are the new ones
        {
            // its own scope: a fake holds the one-server lock until it is dropped
            let f = fake(vec![(200, me("u-bob")), (200, device_list(&[("dev-bob-phone", false), ("dev-bob-pc", true)]))]);
            let (b, ids, accounts, ended) = paired_bridge(&f, Some("u-alice"));
            run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
            run(b.send(req("GET", "/api/devices", &[], None))).unwrap();
            assert_eq!((ids.get().as_deref(), accounts.get().as_deref()), (Some("dev-bob-pc"), Some("u-bob")));
            assert_eq!(ended.load(Ordering::SeqCst), 0);
        }
        // no current device listed: neither changes
        let f = fake(vec![(200, me("u-bob")), (200, device_list(&[("dev-bob-phone", false)]))]);
        let (b, ids, accounts, _) = paired_bridge(&f, Some("u-alice"));
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        run(b.send(req("GET", "/api/devices", &[], None))).unwrap();
        assert_eq!((ids.get().as_deref(), accounts.get().as_deref()), (Some("dev-this"), Some("u-alice")));
    }

    #[test]
    fn an_older_install_records_its_account_from_a_list_that_has_this_device() {
        let f = fake(vec![(200, me("u-alice")), (200, device_list(&[("dev-this", true)]))]);
        let (b, _, accounts, _) = paired_bridge(&f, None);
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        run(b.send(req("GET", "/api/devices", &[], None))).unwrap();
        assert_eq!(accounts.get().as_deref(), Some("u-alice"));
    }

    /// A bridge whose session-ended hook counts.
    fn counting(b: &Bridge) -> Arc<std::sync::atomic::AtomicU32> {
        let hits = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let h = hits.clone();
        b.on_session_ended(Box::new(move || {
            h.fetch_add(1, Ordering::SeqCst);
        }));
        hits
    }

    #[test]
    fn only_the_unlinked_hook_erases_and_an_account_switch_never_does() {
        // issue #29 replaces "nothing in the app wipes on an unlink" (owner decision 2026-12-05): the erase is reached
        // only through the unlinked hook, which only the server's device_unlinked reaches, the mark read first
        let src = include_str!("bridge.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap();
        assert_eq!(code.matches("self.unlinked.get()").count(), 1, "the erase hook is called from one place");
        let judge = code.split("fn device_unlinked(&self").nth(1).unwrap().split("pub fn forget_all").next().unwrap();
        let erase = judge.find("self.unlinked.get()").unwrap();
        assert!(judge.find("signed_out_here.get()").unwrap() < erase, "the mark is read before the erase");
        assert!(judge.find("self.settled(marks_before)").unwrap() < erase, "a sign-out on its way is checked before the erase");
        // reached only after the server's own code was seen (on the call, or as Bearer::Unlinked from a refresh)
        let send = code.split("pub async fn send(&self").nth(1).unwrap();
        for call in send.match_indices("self.device_unlinked(marks_before)").map(|(i, _)| i) {
            let before = &send[..call];
            let last = before.rfind("Bearer::Unlinked").into_iter().chain(before.rfind("is_device_unlinked(")).max().unwrap();
            assert!(call - last < 900, "device_unlinked judged far from the server's code");
        }
        assert!(!code.contains("fn device_gone") && !code.contains("pushes_as_this_device"), "the 404 and list erases are back");
        for (name, s) in [("lib.rs", include_str!("lib.rs")), ("tracking.rs", include_str!("tracking.rs"))] {
            for n in [concat!("revoke", "::", "switched"), concat!("on_", "switched"), concat!("ClearBrowsing", "DataAll")] {
                assert!(!s.contains(n), "{name} has {n}");
            }
        }
    }
    fn race_routes() -> Vec<(&'static str, u16, Vec<u8>)> {
        vec![("GET /api/relay/batches", 401, b"{}".to_vec()), ("POST /api/auth/logout", 204, vec![]), ("DELETE /api/auth/session", 204, vec![])]
    }

    #[test]
    fn a_late_401_for_a_token_already_replaced_wipes_nothing() {
        // review: a sync call goes out with T1; a refresh ends T1's session and stores T2; T1's 401 comes back. T2 stays
        // and nothing is wiped
        let (f, open) = gated_fake(race_routes(), "GET /api/relay/batches");
        let store = MemoryTokenStore::default();
        store.set(Some("device-secret-T1".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(store));
        let hits = counting(&b);
        std::thread::scope(|s| {
            let out = s.spawn(|| run(b.send(req("GET", "/api/relay/batches", &[], None))));
            wait_for(&f, 1);
            assert!(b.keep_device_token("device-secret-T2".into(), b.sign_outs.load(Ordering::SeqCst)));
            open.send(()).unwrap();
            assert_eq!(out.join().unwrap().unwrap().status, 401);
        });
        assert_eq!(hits.load(Ordering::SeqCst), 0, "wiped after a refresh");
        assert_eq!(b.device.get().as_deref(), Some("device-secret-T2"));
    }

    #[test]
    fn a_sync_401_during_a_sign_out_is_the_sign_out_not_a_revoke() {
        // review: the person signs out (token or cookie) while a sync call is out; its 401 is the sign-out's doing
        for cookie in [false, true] {
            let (f, open) = gated_fake(race_routes(), "GET /api/relay/batches");
            let store = MemoryTokenStore::default();
            if !cookie {
                store.set(Some("device-secret-S1".into()));
            }
            let b = Bridge::with_store(f.base.clone(), Box::new(store));
            if cookie {
                b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
            }
            let hits = counting(&b);
            std::thread::scope(|s| {
                let out = s.spawn(|| run(b.send(req("GET", "/api/relay/batches", &[], None))));
                wait_for(&f, 1);
                assert_eq!(run(b.send(req("POST", "/api/auth/logout", &[], None))).unwrap().status, 204);
                open.send(()).unwrap();
                assert_eq!(out.join().unwrap().unwrap().status, 401);
            });
            assert_eq!(hits.load(Ordering::SeqCst), 0, "a sign-out wiped (cookie: {cookie})");
        }
    }

    #[test]
    fn a_late_401_for_a_cookie_already_replaced_wipes_nothing() {
        // PR #10 follow-up 6: a sync call goes out on session cookie C1; the person signs in again meanwhile (the jar now
        // holds C2); C1's 401 comes back. It is C1's answer, not C2's: the fresh session stays and nothing is wiped
        let (f, open) = gated_fake(race_routes(), "GET /api/relay/batches");
        let b = Bridge::new(f.base.clone());
        b.jar.add_cookie_str("ols_session=old-C1; Path=/", &f.base);
        let hits = counting(&b);
        std::thread::scope(|s| {
            let out = s.spawn(|| run(b.send(req("GET", "/api/relay/batches", &[], None))));
            wait_for(&f, 1);
            b.jar.add_cookie_str("ols_session=fresh-C2; Path=/", &f.base);
            open.send(()).unwrap();
            assert_eq!(out.join().unwrap().unwrap().status, 401);
        });
        assert_eq!(header_of(&f.seen.lock().unwrap()[0], "cookie").as_deref(), Some("ols_session=old-C1"));
        assert_eq!(hits.load(Ordering::SeqCst), 0, "a 401 for the old cookie ended the fresh session");
        assert_eq!(b.session_cookie(&f.base).as_deref(), Some("fresh-C2"));
    }

    #[test]
    fn a_failed_token_call_keeps_the_old_token() {
        assert_eq!(redact_token_answer(br#"{"token":"a"}"#, dev).1.as_deref(), Some("a"));
        assert_eq!(redact_token_answer(br#"{"token":""}"#, dev).1, None);
        assert_eq!(redact_token_answer(b"\xff", dev).1, None);
        let f = fake(vec![(400, br#"{"token":"nope"}"#.to_vec())]);
        let b = holding(f.base.clone(), "old");
        run(b.send(req("POST", "/api/auth/token/refresh", &[("Authorization", "Bearer held-by-the-app")], Some(b"{}")))).unwrap();
        assert_eq!(b.device.get().as_deref(), Some("old"));
    }

    #[test]
    fn a_password_never_leaves_through_the_page() {
        // plan p1c: the old sign-in (sync's device token), the page's login and sign-up are answered here, never sent
        let b = Bridge::new(unreachable());
        for p in ["/api/auth/token", "/api/auth/login", "/api/auth/register", "/api/auth/%74oken", "/api/auth/login/"] {
            let r = run(b.send(req("POST", p, &[("Content-Type", "application/json")], Some(br#"{"email":"a@b.c","password":"planted-password-1"}"#)))).unwrap();
            assert_eq!(r.status, 404, "{p}");
            let v: serde_json::Value = serde_json::from_slice(&B64.decode(&r.body).unwrap()).unwrap();
            assert_eq!(v["code"], "sign_in_in_browser", "{p}");
        }
        let origin = b.base().origin().ascii_serialization();
        let r = run(b.send(req("POST", &format!("{origin}/api/auth/token"), &[], Some(b"{}")))).unwrap();
        assert_eq!(r.status, 404, "the absolute form too");
        use reqwest::Method as M;
        assert!(!password_sign_in(&M::POST, "/api/auth/token/refresh"));
        assert!(!password_sign_in(&M::POST, "/api/auth/token/session"));
        assert!(!password_sign_in(&M::GET, "/api/auth/login"));
        assert!(!password_sign_in(&M::POST, "/api/auth/forgot-password"));
    }

    // ------------------------------------------------------------------ the sign-in through accounts (plan p1c)

    use crate::account::Account;
    use crate::signin::tests::{fake_accounts, token_json};
    use crate::signin::Tokens;

    /// A bridge signed in through accounts at `accounts` with `access` (ending at `until`) and `refresh`.
    fn signed_in_through(base: Url, accounts: &Url, access: &str, refresh: &str, until: i64) -> (Bridge, Arc<Account>) {
        let b = Bridge::new(base);
        let a = Arc::new(Account::new(accounts.clone(), Box::new(MemoryTokenStore::default())));
        assert!(a.signed_in_with(Tokens { access: access.into(), refresh: refresh.into(), expires_at: until }));
        b.set_signin(a.clone());
        (b, a)
    }
    fn later() -> i64 {
        crate::signin::now_secs() + 900
    }

    #[test]
    fn everyday_sync_on_the_access_token_ends_only_when_accounts_ends_the_sign_in() {
        // issue #28 M1, the credential the wellbeing SPA really sends: its same-origin /api/everyday/ calls carry the
        // access token. A 401, the refresh refused (invalid_grant): signed out, the session-ended hook runs
        let f = fake(vec![(401, b"{}".to_vec())]);
        let acc = fake_accounts(vec![(400, r#"{"error":"invalid_grant"}"#.into())], Duration::ZERO);
        let (b, a) = signed_in_through(f.base.clone(), &acc.base, "access-ev1", "refresh-ev1", later());
        let ended = counting(&b);
        let r = run(b.send(req("POST", "/api/everyday/changes", &[], Some(br#"{"deviceId":"d","changes":[]}"#)))).unwrap();
        assert_eq!(r.status, 401);
        assert_eq!(ended.load(Ordering::SeqCst), 1);
        assert!(!a.signed_in());
        drop((b, f)); // a fake holds the one-server lock until it is dropped
        // a 401, refreshed, and the fresh token refused again: the 401 reaches the page, the sign-in stays (STATUS:
        // open since p1c; the hook doesn't end the account's sign-in, so the page would come back signed in)
        let f = fake(vec![(401, b"{}".to_vec()), (401, b"{}".to_vec())]);
        let acc = fake_accounts(vec![(200, token_json("access-ev3", "refresh-ev3"))], Duration::ZERO);
        let (b, a) = signed_in_through(f.base.clone(), &acc.base, "access-ev2", "refresh-ev2", later());
        let ended = counting(&b);
        let r = run(b.send(req("GET", "/api/everyday/presence", &[], None))).unwrap();
        assert_eq!(r.status, 401);
        assert_eq!(ended.load(Ordering::SeqCst), 0);
        assert!(a.signed_in());
        assert_eq!(header_of(&f.seen.lock().unwrap()[1], "authorization").as_deref(), Some("Bearer access-ev3"));
    }

    #[test]
    fn account_calls_carry_the_access_token() {
        let f = fake(vec![(200, br#"{"id":"u1","email":"a@b.c"}"#.to_vec()), (200, b"[]".to_vec()), (200, b"{}".to_vec()), (200, b"{}".to_vec())]);
        let acc = fake_accounts(vec![], Duration::ZERO);
        let (b, _) = signed_in_through(f.base.clone(), &acc.base, "access-aa11", "refresh-aa11", later());
        // the page's account call (same origin, no bearer): the access token goes
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        // sync's relay and device calls the same way
        run(b.send(req("GET", "/api/devices", &[], None))).unwrap();
        // never with credentials "omit", nor on a public call
        run(b.send(omitting(req("GET", "/api/auth/me", &[], None)))).unwrap();
        run(b.send(req("POST", "/api/auth/forgot-password", &[], Some(b"{}")))).unwrap();
        let seen = f.seen.lock().unwrap();
        assert_eq!(header_of(&seen[0], "authorization").as_deref(), Some("Bearer access-aa11"));
        assert_eq!(header_of(&seen[1], "authorization").as_deref(), Some("Bearer access-aa11"));
        assert_eq!(header_of(&seen[2], "authorization"), None);
        assert_eq!(header_of(&seen[3], "authorization"), None);
        assert!(acc.forms.lock().unwrap().is_empty(), "a fresh token needs no refresh");
    }

    #[test]
    fn family_and_sites_calls_are_account_calls_with_every_method() {
        // the pinned web app's Family page (/api/family...) and Sites list (/api/sites...) use POST, PUT, PATCH and
        // DELETE as well as GET, with query strings and ids in the path: all reach the server with the access token
        let calls: [(&str, &str, Option<&[u8]>); 6] = [
            ("GET", "/api/family", None),
            ("POST", "/api/family/join/preview", Some(b"{}")),
            ("PATCH", "/api/family/reminders/r%201", Some(b"{}")),
            ("PUT", "/api/family/sharing", Some(b"{}")),
            ("DELETE", "/api/family/invites/i1", None),
            ("GET", "/api/sites?from=2026-12-01&to=2026-12-07", None),
        ];
        let f = fake(vec![(200, b"{}".to_vec()); 7]);
        let acc = fake_accounts(vec![], Duration::ZERO);
        let (b, a) = signed_in_through(f.base.clone(), &acc.base, "access-fs77", "refresh-fs77", later());
        for (m, path, body) in calls {
            assert_eq!(run(b.send(req(m, path, &[], body))).unwrap().status, 200, "{m} {path}");
        }
        run(b.send(req("DELETE", "/api/sites/browsers/b1", &[], None))).unwrap();
        let seen = f.seen.lock().unwrap();
        assert_eq!(seen.len(), 7);
        for s in seen.iter() {
            assert_eq!(header_of(s, "authorization").as_deref(), Some("Bearer access-fs77"));
        }
        assert!(a.signed_in());
        assert!(acc.forms.lock().unwrap().is_empty(), "a fresh token needs no refresh");
    }

    #[test]
    fn api_fetch_adds_bearer_and_retries_once_on_401() {
        let f = fake(vec![(401, b"{}".to_vec()), (200, br#"{"id":"u1","email":"a@b.c"}"#.to_vec())]);
        let acc = fake_accounts(vec![(200, token_json("access-new-bb22", "refresh-new-bb22"))], Duration::ZERO);
        let (b, a) = signed_in_through(f.base.clone(), &acc.base, "access-old-bb22", "refresh-old-bb22", later());
        let r = run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        assert_eq!(r.status, 200, "the page sees the retried answer");
        let seen = f.seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "sent once again, not more");
        assert_eq!(header_of(&seen[0], "authorization").as_deref(), Some("Bearer access-old-bb22"));
        assert_eq!(header_of(&seen[1], "authorization").as_deref(), Some("Bearer access-new-bb22"));
        assert_eq!(acc.forms.lock().unwrap().len(), 1);
        assert!(a.signed_in());
    }

    #[test]
    fn a_second_401_after_the_refresh_is_the_pages() {
        let f = fake(vec![(401, b"{}".to_vec()), (401, b"{}".to_vec())]);
        let acc = fake_accounts(vec![(200, token_json("access-new-cc33", "refresh-new-cc33"))], Duration::ZERO);
        let (b, _) = signed_in_through(f.base.clone(), &acc.base, "access-old-cc33", "refresh-old-cc33", later());
        let r = run(b.send(req("GET", "/api/relay/batches", &[], None))).unwrap();
        assert_eq!(r.status, 401);
        assert_eq!(f.seen.lock().unwrap().len(), 2, "one retry only");
    }

    #[test]
    fn signed_out_everywhere_ends_the_sign_in_here() {
        // Review Focus 5: next call 401, the refresh is refused (invalid_grant): tokens gone, the page asked to sign in
        let f = fake(vec![(401, b"{}".to_vec())]);
        let acc = fake_accounts(vec![(400, r#"{"error":"invalid_grant"}"#.into())], Duration::ZERO);
        let (b, a) = signed_in_through(f.base.clone(), &acc.base, "access-dd44", "refresh-dd44", later());
        let ended = Arc::new(AtomicU64::new(0));
        let e = ended.clone();
        b.on_session_ended(Box::new(move || {
            e.fetch_add(1, Ordering::SeqCst);
        }));
        let told = Arc::new(Mutex::new(Vec::new()));
        let t = told.clone();
        a.on_change(Box::new(move |on| t.lock().unwrap().push(on)));
        let r = run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        assert_eq!(r.status, 401);
        assert!(!a.signed_in());
        assert_eq!(a.held_access(), None);
        assert_eq!(ended.load(Ordering::SeqCst), 1, "the page wasn't asked to sign in again");
        assert_eq!(*told.lock().unwrap(), vec![false], "olsaccount");
        assert_eq!(f.seen.lock().unwrap().len(), 1, "nothing sent again");
    }

    #[test]
    fn signed_out_everywhere_found_by_the_first_refresh_ends_the_sign_in_here() {
        // review (important): after a restart (no access token held) or 15 idle minutes, the refresh comes before the
        // call; its invalid_grant must lock the page just as a 401's does
        let f = fake(vec![(401, b"{}".to_vec())]);
        let acc = fake_accounts(vec![(400, r#"{"error":"invalid_grant"}"#.into())], Duration::ZERO);
        let (b, a) = signed_in_through(f.base.clone(), &acc.base, "access-dd55", "refresh-dd55", 0);
        let ended = Arc::new(AtomicU64::new(0));
        let e = ended.clone();
        b.on_session_ended(Box::new(move || {
            e.fetch_add(1, Ordering::SeqCst);
        }));
        let r = run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        assert_eq!(r.status, 401);
        assert!(!a.signed_in());
        assert_eq!(ended.load(Ordering::SeqCst), 1, "the page wasn't asked to sign in again");
        let seen = f.seen.lock().unwrap();
        assert_eq!(header_of(&seen[0], "authorization"), None, "a dead token went out");
    }

    #[test]
    fn no_network_at_accounts_keeps_the_sign_in() {
        let f = fake(vec![(401, b"{}".to_vec())]);
        let (b, a) = signed_in_through(f.base.clone(), &unreachable(), "access-ee55", "refresh-ee55", later());
        let ended = Arc::new(AtomicU64::new(0));
        let e = ended.clone();
        b.on_session_ended(Box::new(move || {
            e.fetch_add(1, Ordering::SeqCst);
        }));
        // the API refused the token, and accounts can't be reached for a new one: the page gets no 401 (it would sign
        // out), it gets what an unreachable server gives (review I-1)
        assert_eq!(run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap_err(), "network");
        assert!(a.signed_in(), "a refresh that couldn't reach accounts signed out");
        assert_eq!(ended.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn accounts_down_and_the_api_up_sends_nothing_bare() {
        // review I-1: a lapsed access token (a restart, 15 idle minutes) and accounts unreachable, 5xx or 429: the call
        // never goes out without a token; the page sees "network" and keeps its signed-in account (offline path)
        let accounts_503 = fake_accounts(vec![(503, String::new()), (503, String::new())], Duration::ZERO);
        let accounts_429 = fake_accounts(vec![(429, String::new()), (429, String::new())], Duration::ZERO);
        for (why, accounts) in [("unreachable", unreachable()), ("503", accounts_503.base.clone()), ("429", accounts_429.base.clone())] {
            let f = fake(vec![(401, b"{}".to_vec())]);
            let (b, a) = signed_in_through(f.base.clone(), &accounts, "access-ii99", "refresh-ii99", 0);
            let ended = Arc::new(AtomicU64::new(0));
            let e = ended.clone();
            b.on_session_ended(Box::new(move || {
                e.fetch_add(1, Ordering::SeqCst);
            }));
            assert_eq!(run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap_err(), "network", "{why}");
            run(b.send(req("GET", &format!("{}api/relay/batches", f.base), &[("Authorization", "Bearer held-by-the-app")], None))).unwrap_err();
            assert!(f.seen.lock().unwrap().is_empty(), "{why}: a call went out with no token");
            assert!(a.signed_in(), "{why}");
            assert_eq!(ended.load(Ordering::SeqCst), 0, "{why}: the page was asked to sign in");
        }
    }

    #[test]
    fn a_logout_with_a_cookie_session_signs_the_account_out() {
        // review I-2: the jar holds an ols_session (the SPA's token→session trade) while signed in through accounts: the
        // account's token still goes on account calls, and Sign out ends the cookie session, the account's session and
        // the refresh token, and sync's token
        let (f, _open) = gated_fake(vec![("GET /api/auth/me", 200, br#"{"id":"u1","email":"a@b.c"}"#.to_vec()), ("POST /api/auth/logout", 204, vec![]), ("DELETE /api/auth/session", 204, vec![])], "none");
        let acc = fake_accounts(vec![], Duration::ZERO);
        let disk = Shared::default();
        disk.set(Some("device-secret-9i9i".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        let a = Arc::new(Account::new(acc.base.clone(), Box::new(MemoryTokenStore::default())));
        assert!(a.signed_in_with(Tokens { access: "access-jj00".into(), refresh: "refresh-jj00".into(), expires_at: later() }));
        b.set_signin(a.clone());
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        b.jar.add_cookie_str("XSRF-TOKEN=x1; Path=/", &f.base);
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        assert_eq!(run(b.send(req("POST", "/api/auth/logout", &[("Accept", "application/json")], None))).unwrap().status, 204);
        assert!(!a.signed_in(), "the refresh token outlived Sign out");
        assert_eq!(disk.get(), None, "sync's token outlived Sign out");
        assert!(!b.has_session_cookie(&f.base));
        let end = std::time::Instant::now() + Duration::from_secs(3);
        while f.seen.lock().unwrap().len() < 4 && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let seen = f.seen.lock().unwrap();
        assert_eq!(header_of(&seen[0], "authorization").as_deref(), Some("Bearer access-jj00"), "the account's token, cookie or not");
        let logout = seen.iter().find(|r| request_line(r).starts_with("POST /api/auth/logout ")).expect("the cookie session was never logged out");
        assert!(header_of(logout, "cookie").is_some_and(|c| c.contains("ols_session=browser")));
        assert_eq!(header_of(logout, "x-xsrf-token").as_deref(), Some("x1"));
        let ends: Vec<Option<String>> = seen.iter().filter(|r| request_line(r).starts_with("DELETE /api/auth/session ")).map(|r| header_of(r, "authorization")).collect();
        assert!(ends.contains(&Some("Bearer access-jj00".into())), "the account's session wasn't ended: {ends:?}");
        assert!(ends.contains(&Some("Bearer device-secret-9i9i".into())), "sync's session wasn't ended: {ends:?}");
    }

    #[test]
    fn a_cookie_logout_off_the_account_path_signs_the_account_out_too() {
        // review I-2, the fallback: an absolute-URL cookie logout with no bearer (not the account path) while signed in
        let (f, _open) = gated_fake(vec![("POST /api/auth/logout", 204, vec![]), ("DELETE /api/auth/session", 204, vec![])], "none");
        let acc = fake_accounts(vec![], Duration::ZERO);
        let (b, a) = signed_in_through(f.base.clone(), &acc.base, "access-ll22", "refresh-ll22", later());
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        let origin = f.base.origin().ascii_serialization();
        run(b.send(req("POST", &format!("{origin}/api/auth/logout"), &[], None))).unwrap();
        assert!(!a.signed_in(), "the refresh token outlived a cookie logout");
        let seen = f.seen.lock().unwrap();
        assert!(request_line(&seen[0]).starts_with("POST /api/auth/logout "));
        assert!(seen.iter().any(|r| request_line(r).starts_with("DELETE /api/auth/session ") && header_of(r, "authorization").as_deref() == Some("Bearer access-ll22")));
    }

    #[test]
    fn a_dead_stand_in_takes_the_accounts_token() {
        // review I-3: the device token is gone (a sign-out, a 401), the page still holds its stand-in: its sync calls
        // carry the account's token, not nothing. A made-up bearer, a call that ends a session, and a refresh still
        // get none.
        let f = fake(vec![(200, b"[]".to_vec()), (200, b"{}".to_vec()), (200, b"{}".to_vec()), (204, vec![]), (200, b"{}".to_vec()), (204, vec![])]);
        let acc = fake_accounts(vec![], Duration::ZERO);
        let disk = Shared::default();
        disk.set(Some("device-secret-kk11".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(disk.clone()));
        let a = Arc::new(Account::new(acc.base.clone(), Box::new(MemoryTokenStore::default())));
        assert!(a.signed_in_with(Tokens { access: "access-kk11".into(), refresh: "refresh-kk11".into(), expires_at: later() }));
        b.set_signin(a.clone());
        // the device token goes (a 401, a sign-out elsewhere): the page keeps its stand-in
        b.forget(Slot::Device);
        let origin = f.base.origin().ascii_serialization();
        const JWT_STAND_IN: &str = "eyJhbGciOiJIUzI1NiJ9.eyJzaWQiOiJkZXYifQ.held-by-the-app";
        let jwt_bearer = format!("Bearer {JWT_STAND_IN}");
        run(b.send(req("GET", &format!("{origin}/api/devices"), &[("Authorization", "Bearer held-by-the-app")], None))).unwrap();
        run(b.send(req("POST", &format!("{origin}/api/relay/batches"), &[("Authorization", jwt_bearer.as_str())], Some(b"{}")))).unwrap();
        run(b.send(req("GET", &format!("{origin}/api/relay/batches"), &[("Authorization", "Bearer made-up")], None))).unwrap();
        run(b.send(req("DELETE", &format!("{origin}/api/auth/session"), &[("Authorization", "Bearer held-by-the-app")], None))).unwrap();
        run(b.send(req("POST", &format!("{origin}/api/auth/token/refresh"), &[("Authorization", "Bearer held-by-the-app")], Some(b"{}")))).unwrap();
        // with a cookie session in the jar, a stale stand-in's logout (independent review) signs nobody out here either
        b.jar.add_cookie_str("ols_session=browser; Path=/", &f.base);
        run(b.send(req("POST", "/api/auth/logout", &[("Authorization", "Bearer held-by-the-app-for-pairing-1")], None))).unwrap();
        let seen = f.seen.lock().unwrap();
        assert_eq!(header_of(&seen[0], "authorization").as_deref(), Some("Bearer access-kk11"));
        assert_eq!(header_of(&seen[1], "authorization").as_deref(), Some("Bearer access-kk11"));
        assert_eq!(header_of(&seen[2], "authorization"), None, "a made-up bearer got the account's token");
        assert_eq!(header_of(&seen[3], "authorization"), None, "a stale stand-in ended a session with the account's token");
        assert_eq!(header_of(&seen[4], "authorization"), None, "a stale stand-in refreshed with the account's token");
        assert!(a.signed_in(), "a stale stand-in signed the account out");
        assert!(is_stand_in("held-by-the-app-for-pairing-3") && is_stand_in(JWT_STAND_IN));
        assert!(!is_stand_in("made-up") && !is_stand_in("a.b.c") && !is_stand_in("x.held-by-the-app"));
    }

    #[test]
    fn signed_in_through_accounts_a_sign_out_here_keeps_and_an_unlink_from_elsewhere_erases() {
        // issue #29 on the path the wellbeing page really takes: its calls carry the account's access token. Its Sign out
        // (DELETE /api/devices/{own id}, then POST /api/auth/logout, which becomes the session's end) leaves the mark, and
        // a device_unlinked erases nothing; without a sign-out here the same answer erases (and nothing is refreshed)
        for sign_out_here in [true, false] {
            let mut answers = vec![(200, me("u-paired"))];
            if sign_out_here {
                answers.extend([(204, vec![]), (204, vec![]), (200, me("u-paired"))]);
            }
            answers.push((401, UNLINKED.to_vec()));
            let f = fake(answers);
            let acc = fake_accounts(vec![], Duration::ZERO);
            let s = Stores::paired("u-paired");
            s.disk.set(None);
            let b = s.bridge(&f.base);
            let a = Arc::new(Account::new(acc.base.clone(), Box::new(MemoryTokenStore::default())));
            assert!(a.signed_in_with(Tokens { access: "access-29".into(), refresh: "refresh-29".into(), expires_at: later() }));
            b.set_signin(a.clone());
            let erased = counting_unlinked(&b);
            run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
            if sign_out_here {
                run(b.send(req("DELETE", "/api/devices/dev-this", &[], None))).unwrap();
                run(b.send(req("POST", "/api/auth/logout", &[], None))).unwrap();
                assert!(!a.signed_in());
                assert_eq!(s.mark.get().as_deref(), Some("dev-this"));
                // signed in again through the browser
                assert!(a.signed_in_with(Tokens { access: "access-29b".into(), refresh: "refresh-29b".into(), expires_at: later() }));
                run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
            }
            let r = run(b.send(req("GET", "/api/devices", &[], None)));
            let seen = f.seen.lock().unwrap();
            assert!(header_of(seen.last().unwrap(), "authorization").is_some_and(|h| h.starts_with("Bearer access-29")), "the list went without the account's token");
            if sign_out_here {
                assert!(plain_401_for_the_page(&r.unwrap()), "issue #36 ruling 5: a plain 401 for the page");
                assert_eq!(erased.load(Ordering::SeqCst), 0, "a Sign out here erased");
            } else {
                assert_eq!(r.err().as_deref(), Some("network"));
                assert_eq!(erased.load(Ordering::SeqCst), 1, "an unlink from elsewhere wasn't erased");
            }
            assert!(!a.signed_in(), "the unlinked sign-in stayed");
            assert!(acc.forms.lock().unwrap().is_empty(), "a device_unlinked was refreshed");
        }
        // the app keeps the mark in Credential Manager (a memory store wouldn't outlive the crash)
        assert!(include_str!("lib.rs").contains("tokens::signed_out_here_store(&base)"));
    }

    #[test]
    fn device_unlinked_on_a_refresh_erases() {
        // issue #29 (#791): a lost computer comes back (its access token long lapsed). First accounts can't be reached:
        // nothing happens. At the next start accounts answers the refresh 401 device_unlinked: the erase runs, and the
        // call never goes out. With the mark set, the same answer only signs out
        for marked in [false, true] {
            let refresh = Shared::default();
            let s = Stores::paired("u-paired");
            s.disk.set(None);
            if marked {
                s.mark.set(Some("dev-this".into()));
            }
            {
                let f = fake(vec![]);
                let b = s.bridge(&f.base);
                let a = Arc::new(Account::new(unreachable(), Box::new(refresh.clone())));
                assert!(a.signed_in_with(Tokens { access: "access-lost".into(), refresh: "refresh-lost".into(), expires_at: 0 }));
                b.set_signin(a.clone());
                let erased = counting_unlinked(&b);
                assert_eq!(run(b.send(req("GET", "/api/everyday/changes?after=0", &[], None))).err().as_deref(), Some("network"));
                assert_eq!(erased.load(Ordering::SeqCst), 0, "offline erased");
                assert!(a.signed_in());
            }
            // the next start, online: a new bridge and sign-in on the same stores (the refresh token only)
            let f = fake(vec![(401, b"".to_vec())]);
            let acc = fake_accounts(vec![(401, String::from_utf8(UNLINKED.to_vec()).unwrap())], Duration::ZERO);
            let b = s.bridge(&f.base);
            let a = Arc::new(Account::new(acc.base.clone(), Box::new(refresh.clone())));
            assert!(a.signed_in());
            b.set_signin(a.clone());
            let (ended, erased) = (counting(&b), counting_unlinked(&b));
            let r = run(b.send(req("GET", "/api/everyday/changes?after=0", &[], None)));
            assert!(!a.signed_in(), "marked {marked}: the unlinked sign-in stayed");
            assert_eq!(refresh.get(), None);
            if marked {
                assert_eq!(r.unwrap().status, 401);
                assert_eq!((erased.load(Ordering::SeqCst), ended.load(Ordering::SeqCst)), (0, 1));
            } else {
                assert_eq!(r.err().as_deref(), Some("network"));
                assert_eq!((erased.load(Ordering::SeqCst), ended.load(Ordering::SeqCst)), (1, 0));
                assert!(f.seen.lock().unwrap().is_empty(), "the call went out after the erase started");
            }
        }
    }

    /// Credential Manager in memory (the erase's pending mark in the crash test below).
    #[derive(Clone, Default)]
    struct MemVault(Arc<Mutex<std::collections::HashMap<String, String>>>);
    impl crate::tokens::Vault for MemVault {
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

    #[test]
    fn an_unlink_is_kept_as_pending_before_any_token_goes_and_a_crash_then_still_erases() {
        // issue #36 ruling 1 (review #2): on every path that recognises device_unlinked (a sync call on the device
        // token, an account call, the refresh before a call, the refresh after a refusal) the erase-pending mark is kept
        // while every token is still held; then the tokens go; then the erase. The crash: this run ends right after the
        // tokens went (the erase hook does nothing). The next start finds the mark and erases everything
        for path in ["device token", "account call", "refresh before", "refresh after refusal"] {
            let s = Stores::paired("u-paired");
            let refresh = Shared::default();
            let (answers, accounts, access_until) = match path {
                "device token" => (vec![(401, UNLINKED.to_vec())], vec![], later()),
                "account call" => (vec![(401, UNLINKED.to_vec())], vec![], later()),
                "refresh before" => (vec![], vec![(401, String::from_utf8(UNLINKED.to_vec()).unwrap())], 0),
                _ => (vec![(401, b"".to_vec())], vec![(401, String::from_utf8(UNLINKED.to_vec()).unwrap())], later()),
            };
            if path != "device token" {
                s.disk.set(None);
            }
            let f = fake(answers);
            let acc = fake_accounts(accounts, Duration::ZERO);
            let b = s.bridge(&f.base);
            let a = Arc::new(Account::new(acc.base.clone(), Box::new(refresh.clone())));
            if path != "device token" {
                assert!(a.signed_in_with(Tokens { access: "access-36".into(), refresh: "refresh-36".into(), expires_at: access_until }));
                b.set_signin(a.clone());
            }
            let pending = MemVault::default();
            // what was still held when the erase was kept as pending
            let held_then = Arc::new(Mutex::new(Vec::new()));
            let (h, p, disk, r) = (held_then.clone(), pending.clone(), s.disk.clone(), refresh.clone());
            b.on_erase_pending(Box::new(move || {
                h.lock().unwrap().push((disk.get().is_some(), r.get().is_some()));
                assert!(crate::revoke::keep_pending_now(&p, "1"));
            }));
            let erased = counting_unlinked(&b);
            let res = run(b.send(req("GET", "/api/everyday/changes?after=0", &[], None)));
            assert_eq!(res.err().as_deref(), Some("network"), "{path}: the answer reached the page");
            assert_eq!(erased.load(Ordering::SeqCst), 1, "{path}: not erased");
            let token_held = path == "device token";
            assert_eq!(*held_then.lock().unwrap(), vec![(token_held, !token_held)], "{path}: a token went before the erase was kept as pending");
            // the crash: the erase never ran; the tokens are gone all the same
            assert_eq!((s.disk.get(), refresh.get()), (None, None), "{path}: a token stayed");
            assert!(!a.signed_in());
            // the next start
            assert_eq!(crate::revoke::found_at_start(&pending), crate::revoke::Found::All, "{path}: the next start erases nothing");
        }
        // signed out here: no erase, so nothing is kept as pending
        let f = fake(vec![(401, UNLINKED.to_vec())]);
        let s = Stores::paired("u-paired");
        s.mark.set(Some("dev-this".into()));
        let b = s.bridge(&f.base);
        let kept = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let k = kept.clone();
        b.on_erase_pending(Box::new(move || {
            k.fetch_add(1, Ordering::SeqCst);
        }));
        run(b.send(req("GET", "/api/everyday/changes?after=0", &[], None))).unwrap();
        assert_eq!(kept.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn sign_out_calls_delete_session_then_deletes_tokens() {
        // p1a M-1: the server's session ends first, with the access token; then the tokens go here
        let f = fake(vec![(204, vec![])]);
        let acc = fake_accounts(vec![], Duration::ZERO);
        let (b, a) = signed_in_through(f.base.clone(), &acc.base, "access-ff66", "refresh-ff66", later());
        // the page's Sign out is a cookie logout with no bearer
        let r = run(b.send(req("POST", "/api/auth/logout", &[("Accept", "application/json")], None))).unwrap();
        assert_eq!(r.status, 204);
        let seen = f.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(request_line(&seen[0]), "DELETE /api/auth/session HTTP/1.1", "the logout became the apps' sign-out");
        assert_eq!(header_of(&seen[0], "authorization").as_deref(), Some("Bearer access-ff66"));
        assert!(!a.signed_in());
        assert_eq!(a.held_access(), None);
    }

    #[test]
    fn sign_out_with_a_lapsed_token_refreshes_first_and_offline_still_signs_out() {
        let f = fake(vec![(204, vec![])]);
        let acc = fake_accounts(vec![(200, token_json("access-fresh-gg77", "refresh-fresh-gg77"))], Duration::ZERO);
        let (b, a) = signed_in_through(f.base.clone(), &acc.base, "access-old-gg77", "refresh-old-gg77", 0);
        run(b.send(req("DELETE", "/api/auth/session", &[], None))).unwrap();
        assert_eq!(header_of(&f.seen.lock().unwrap()[0], "authorization").as_deref(), Some("Bearer access-fresh-gg77"));
        assert!(!a.signed_in());
        // offline: nothing reaches the server, the tokens go all the same
        let (b, a) = signed_in_through(unreachable(), &unreachable(), "access-hh88", "refresh-hh88", later());
        assert_eq!(run(b.send(req("POST", "/api/auth/logout", &[], None))).unwrap().status, 204);
        assert!(!a.signed_in());
    }

    #[test]
    fn page_never_receives_token() {
        // planted tokens echoed back by the server, as they are and inside a JWT-like value: the page sees none of them
        const SIG: &str = "c2lnbmF0dXJlLWFjY2Vzcy1wbGFudGVkLTk5";
        let access = format!("eyJhbGciOiJSUzI1NiJ9.eyJzaWQiOiJkZXNrIn0.{SIG}");
        let echo = format!(r#"{{"a":"{access}","r":"planted-refresh-9999","sig":"{SIG}"}}"#);
        let acc = fake_accounts(vec![], Duration::ZERO);
        {
            let f = fake(vec![(200, echo.into_bytes())]);
            let (b, _) = signed_in_through(f.base.clone(), &acc.base, &access, "planted-refresh-9999", later());
            let r = run(b.send(req("GET", "/api/x", &[], None))).unwrap();
            let body = String::from_utf8(B64.decode(&r.body).unwrap()).unwrap();
            assert!(!body.contains(SIG) && !body.contains("planted-refresh-9999"), "{body}");
        }
        // a made-up bearer of the page's never stands for the account (a dead stand-in does since review I-3:
        // `a_dead_stand_in_takes_the_accounts_token`)
        let f = fake(vec![(200, b"{}".to_vec())]);
        let (b, _) = signed_in_through(f.base.clone(), &acc.base, &access, "planted-refresh-9999", later());
        run(b.send(req("GET", "/api/x", &[("Authorization", "Bearer made-up-by-the-page")], None))).unwrap();
        assert_eq!(header_of(&f.seen.lock().unwrap()[0], "authorization"), None);
    }
}
