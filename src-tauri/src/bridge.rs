//! The `/api` bridge. The pinned SPA calls its server two ways: relative, same-origin URLs (`fetch("/api/...")`, the
//! account calls) and absolute ones (`fetch(server + "/api/sync/...")` with `Authorization: Bearer`, device sync). In
//! this window the page's origin is the app itself and its CSP keeps `connect-src` to the app, so `bridge.js` (injected
//! before the page's own scripts) hands both kinds to [`api_fetch`], which sends them to the configured server. Only
//! `/api` paths, only that server's origin.
//!
//! Secrets stay on this side: the server's cookies (session, XSRF-TOKEN) live in this process's cookie jar, the XSRF
//! header is added here, and the bearer token comes from a [`TokenStore`]. A page-supplied `Authorization` is always
//! dropped; when the page asked for one, the stored token is sent instead. The token is captured from the server's
//! answer to `POST /api/auth/token` and `/api/auth/token/refresh` (the page gets a stand-in without the signature,
//! [`page_token`]) and cleared by `DELETE /api/auth/session`. Phase 2
//! puts the store in Windows Credential Manager. Bodies travel as base64 both ways, so files and form data keep their
//! bytes.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use reqwest::cookie::{CookieStore, Jar};
use serde::{Deserialize, Serialize};
use url::Url;

/// Preview builds talk to the homelab snapshot of `develop` (debug builds: unless `OLS_API_BASE` says otherwise).
pub const DEFAULT_API_BASE: &str = "https://homelab.tail38d2ad.ts.net:8445";
/// The script the window runs before the SPA; [`bridge_script`] fills in the server's origin.
const BRIDGE_JS: &str = include_str!("bridge.js");
const ORIGIN_SLOT: &str = "__OLS_SERVER_ORIGIN__";

/// Request headers the page may set; everything else (Cookie, Authorization, Host, Origin...) is dropped.
/// `X-Pair-Secret` is the page's own one-time pairing secret (the new device's poll needs it).
const PASS_REQUEST: &[&str] = &["accept", "content-type", "x-xsrf-token", "x-pair-secret"];
/// Response headers the page sees. Set-Cookie never does.
const PASS_RESPONSE: &[&str] = &["content-type", "cache-control", "retry-after", "location", "content-disposition"];
const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];
/// Answers that carry a new bearer token (`{"token": "..."}`), and the call that ends it.
const TOKEN_PATHS: &[&str] = &["/api/auth/token", "/api/auth/token/refresh"];
const PAIR_PREFIX: &str = "/api/pair/";
const SIGN_OUT_PATH: &str = "/api/auth/session";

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

/// A call whose successful answer carries a bearer token: sign-in for a device (`POST /api/auth/token`), a refresh,
/// or the new device's side of pairing (`GET /api/pair/{id}`, which mints one once).
pub fn carries_token(method: &reqwest::Method, path: &str) -> bool {
    let p = canonical_path(path);
    match *method {
        reqwest::Method::POST => TOKEN_PATHS.contains(&p.as_str()),
        // the server answers HEAD with the GET handler: it mints just the same
        reqwest::Method::GET | reqwest::Method::HEAD => p.strip_prefix(PAIR_PREFIX).is_some_and(|id| !id.is_empty() && !id.contains('/')),
        _ => false,
    }
}

/// The call that ends the bearer session (the SPA's "stop syncing").
pub fn ends_session(method: &reqwest::Method, path: &str) -> bool {
    *method == reqwest::Method::DELETE && canonical_path(path) == SIGN_OUT_PATH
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

/// Where the bearer token lives on the native side. In memory for now; Credential Manager in phase 2.
pub trait TokenStore: Send + Sync {
    fn get(&self) -> Option<String>;
    fn set(&self, token: Option<String>);
}

/// The phase 1 store: the token lasts until Quit.
#[derive(Default)]
pub struct MemoryTokenStore(Mutex<Option<String>>);
impl TokenStore for MemoryTokenStore {
    fn get(&self) -> Option<String> {
        self.0.lock().ok().and_then(|t| t.clone())
    }
    fn set(&self, token: Option<String>) {
        if let Ok(mut t) = self.0.lock() {
            *t = token;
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

/// The XSRF-TOKEN value from a `Cookie` header (`a=b; XSRF-TOKEN=c`).
pub fn xsrf_token(cookie_header: &str) -> Option<String> {
    cookie_header
        .split(';')
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, _)| *k == "XSRF-TOKEN")
        .map(|(_, v)| v.to_string())
        .filter(|v| !v.is_empty())
}

const HELD: &str = "held-by-the-app";

/// What the page gets instead of the token. A JWT keeps its header and claims (not secret; the pinned SPA reads the
/// `sid` claim) and loses its signature, so the page holds nothing the server would accept. Anything else is replaced.
pub fn page_token(token: &str) -> String {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() == 3 && parts.iter().all(|p| !p.is_empty()) {
        format!("{}.{}.{HELD}", parts[0], parts[1])
    } else {
        HELD.to_string()
    }
}

/// A successful answer to a token call: the body the page may see, and the token to keep. Fails closed: an answer
/// that isn't a JSON object reaches the page empty; a `token` that isn't a non-empty string becomes null. An object
/// without `token` (a pairing poll that isn't done yet) passes unchanged.
pub fn redact_token_answer(body: &[u8]) -> (Vec<u8>, Option<String>) {
    let mut v = match serde_json::from_slice::<serde_json::Value>(body) {
        Ok(v @ serde_json::Value::Object(_)) => v,
        _ => return (Vec::new(), None),
    };
    let Some(t) = v.get("token") else { return (body.to_vec(), None) };
    let token = t.as_str().filter(|t| !t.is_empty()).map(str::to_string);
    v["token"] = match &token {
        Some(t) => serde_json::Value::String(page_token(t)),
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
}

#[derive(Debug, Serialize)]
pub struct ApiResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// base64
    pub body: String,
}

pub struct Bridge {
    base: Url,
    jar: Arc<Jar>,
    client: reqwest::Client,
    tokens: Box<dyn TokenStore>,
    /// bumped by every sign-out; a token call stores its token only if none happened since it started
    sign_outs: AtomicU64,
    /// makes "check the count, then store" one step against a sign-out
    signed_out: Mutex<()>,
}

impl Bridge {
    pub fn new(base: Url) -> Self {
        Self::with_store(base, Box::new(MemoryTokenStore::default()))
    }
    pub fn with_store(base: Url, tokens: Box<dyn TokenStore>) -> Self {
        let jar = Arc::new(Jar::default());
        let client = reqwest::Client::builder()
            .cookie_provider(jar.clone())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .user_agent(concat!("OneLifeStack-desktop/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("http client");
        Self { base, jar, client, tokens, sign_outs: AtomicU64::new(0), signed_out: Mutex::new(()) }
    }
    pub fn base(&self) -> &Url {
        &self.base
    }

    pub async fn send(&self, req: ApiRequest) -> Result<ApiResponse, String> {
        let url = resolve_target(&self.base, &req.url).map_err(|e| e.to_string())?;
        let method = check_method(&req.method).map_err(|e| e.to_string())?;
        let changes = !matches!(method, reqwest::Method::GET | reqwest::Method::HEAD);
        let body = match (changes, req.body.as_deref()) {
            (true, Some(b)) => Some(B64.decode(b).map_err(|_| BridgeError::BadBody.to_string())?),
            _ => None,
        };
        let mut headers = request_headers(&req.headers);
        if changes && !headers.iter().any(|(k, _)| k == "x-xsrf-token") {
            let cookies = self.jar.cookies(&url).and_then(|h| h.to_str().ok().map(str::to_string));
            if let Some(t) = cookies.as_deref().and_then(xsrf_token) {
                headers.push(("x-xsrf-token".into(), t));
            }
        }
        let path = url.path().to_string();
        let bearer = if wants_bearer(&req.headers) { self.tokens.get() } else { None };
        if let Some(t) = bearer {
            headers.push(("authorization".into(), format!("Bearer {t}")));
        }
        let started = self.sign_outs.load(Ordering::SeqCst);
        // the page is done with this session whatever the server answers (the SPA forgets its copy on failure too)
        if ends_session(&method, &path) {
            let _g = self.signed_out.lock();
            self.sign_outs.fetch_add(1, Ordering::SeqCst);
            self.tokens.set(None);
        }
        let mut rb = self.client.request(method.clone(), url);
        for (k, v) in headers {
            rb = rb.header(k, v);
        }
        if let Some(b) = body {
            rb = rb.body(b);
        }
        // a network failure rejects, so the page's own "Can't reach OneLifeStack" path runs
        let res = rb.send().await.map_err(|_| "network".to_string())?;
        let status = res.status();
        let headers = response_headers(res.headers().iter().filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str(), v))));
        let mut bytes = res.bytes().await.map_err(|_| "network".to_string())?.to_vec();
        if status.is_success() && carries_token(&method, &path) {
            // the token stays here; the page gets a stand-in it can hand back as its "bearer"
            let (page_body, token) = redact_token_answer(&bytes);
            bytes = page_body;
            // a sign-out that started after this call wins over the token it brings back
            if let (Some(t), Ok(_g)) = (token, self.signed_out.lock()) {
                if self.sign_outs.load(Ordering::SeqCst) == started {
                    self.tokens.set(Some(t));
                }
            }
        }
        Ok(ApiResponse { status: status.as_u16(), headers, body: B64.encode(&bytes) })
    }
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

    fn req(method: &str, url: &str, headers: &[(&str, &str)], body: Option<&[u8]>) -> ApiRequest {
        ApiRequest {
            method: method.into(),
            url: url.into(),
            headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            body: body.map(|b| B64.encode(b)),
        }
    }

    /// One fake server answer per call: records each raw request, answers `status` with `body`.
    struct Fake {
        base: Url,
        seen: Arc<Mutex<Vec<Vec<u8>>>>,
    }
    fn fake(answers: Vec<(u16, Vec<u8>)>) -> Fake {
        fake_slow(answers, Duration::ZERO)
    }
    /// like [`fake`], with the first answer held back for `first_delay` after its request arrived
    fn fake_slow(answers: Vec<(u16, Vec<u8>)>, first_delay: Duration) -> Fake {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = parse_base(&format!("http://127.0.0.1:{}", l.local_addr().unwrap().port())).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for (i, (status, body)) in answers.into_iter().enumerate() {
                let (mut s, _) = l.accept().unwrap();
                if i == 0 {
                    std::thread::sleep(first_delay);
                }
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
                let head = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nLocation: /api/next\r\nContent-Disposition: attachment; filename=\"a.bin\"\r\nSet-Cookie: SESSION=s\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                s.write_all(head.as_bytes()).unwrap();
                s.write_all(&body).unwrap();
            }
        });
        Fake { base, seen }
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
    fn default_base_is_the_homelab_snapshot() {
        assert_eq!(resolve_base(None).as_str(), "https://homelab.tail38d2ad.ts.net:8445/");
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
        assert_eq!(target_url(&base(), "/api/auth/me").unwrap().as_str(), "https://homelab.tail38d2ad.ts.net:8445/api/auth/me");
        assert_eq!(target_url(&base(), "/api/x?a=1&b=2").unwrap().as_str(), "https://homelab.tail38d2ad.ts.net:8445/api/x?a=1&b=2");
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
            resolve_target(&b, "https://homelab.tail38d2ad.ts.net:8445/api/sync/pull?limit=500").unwrap().as_str(),
            "https://homelab.tail38d2ad.ts.net:8445/api/sync/pull?limit=500"
        );
        assert_eq!(resolve_target(&b, "https://homelab.tail38d2ad.ts.net:8445/api").unwrap().path(), "/api");
        let plain = parse_base("https://example.test").unwrap();
        assert_eq!(resolve_target(&plain, "https://example.test/api/auth/token").unwrap().as_str(), "https://example.test/api/auth/token");
    }

    #[test]
    fn absolute_urls_on_any_other_origin_are_refused() {
        for u in [
            "https://evil.test/api/sync/pull",
            "https://homelab.tail38d2ad.ts.net/api/x",                 // other port
            "https://homelab.tail38d2ad.ts.net:8446/api/x",            // other port
            "http://homelab.tail38d2ad.ts.net:8445/api/x",             // http, not https
            "https://homelab.tail38d2ad.ts.net:8445.evil.test/api/x",  // a longer host
            "https://homelab.tail38d2ad.ts.net:8445@evil.test/api/x",  // user info
            "https://user@homelab.tail38d2ad.ts.net:8445/api/x",       // user info
            "https://HOMELAB.tail38d2ad.ts.net:8445/api/x",            // not the browser's canonical form
            "https://homelab.tail38d2ad.ts.net:8445//evil.test/api/x",
            "https://homelab.tail38d2ad.ts.net:8445/index.html",
            "https://homelab.tail38d2ad.ts.net:8445/api/../admin",
            "https://homelab.tail38d2ad.ts.net:8445/api/%2e%2e/admin",
            "https://homelab.tail38d2ad.ts.net:8445/api/x#frag",
            "https://homelab.tail38d2ad.ts.net:8445",
            "ws://homelab.tail38d2ad.ts.net:8445/api/x",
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
        assert!(s.contains(r#"const SERVER = "https://homelab.tail38d2ad.ts.net:8445";"#));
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
        // nothing listens on port 9 here: the page must see a rejection (its "Can't reach OneLifeStack"), not a status
        let b = Bridge::new(parse_base("http://127.0.0.1:9").unwrap());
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
        let r = run(b.send(ApiRequest { method: "POST".into(), url: "/api/x".into(), headers: vec![], body: Some("not base64!".into()) }));
        assert_eq!(r.unwrap_err(), BridgeError::BadBody.to_string());
    }

    #[test]
    fn the_native_token_replaces_the_pages_bearer() {
        const PLANTED: &str = "planted-token-7f3a";
        let f = fake(vec![
            (200, format!(r#"{{"token":"{PLANTED}","user":{{"id":"u"}}}}"#).into_bytes()),
            (200, b"{}".to_vec()),
            (200, b"{}".to_vec()),
            (204, vec![]),
            (200, b"{}".to_vec()),
        ]);
        let origin = f.base.origin().ascii_serialization();
        let b = Bridge::new(f.base.clone());
        let abs = |p: &str| format!("{origin}{p}");

        // 1. sign in: the page sends no bearer, none is added; the answer's token is kept natively
        let r = run(b.send(req("POST", &abs("/api/auth/token"), &[("Content-Type", "application/json")], Some(b"{}")))).unwrap();
        assert_eq!(r.status, 200);
        // 2. a sync call with the page's own (stale or forged) bearer: the stored one goes instead
        run(b.send(req("GET", &abs("/api/sync/pull?limit=500"), &[("Authorization", "Bearer page-supplied")], None))).unwrap();
        // 3. a call without a bearer gets none
        run(b.send(req("GET", "/api/auth/me", &[], None))).unwrap();
        // 4. signing out clears the store
        run(b.send(req("DELETE", &abs("/api/auth/session"), &[("Authorization", "Bearer page-supplied")], None))).unwrap();
        // 5. after that, a bearer request carries nothing
        run(b.send(req("GET", &abs("/api/version"), &[("Authorization", "Bearer page-supplied")], None))).unwrap();

        let seen = f.seen.lock().unwrap();
        assert_eq!(header_of(&seen[0], "authorization"), None);
        assert_eq!(header_of(&seen[1], "authorization").as_deref(), Some(format!("Bearer {PLANTED}").as_str()));
        assert_eq!(header_of(&seen[2], "authorization"), None);
        assert_eq!(header_of(&seen[3], "authorization").as_deref(), Some(format!("Bearer {PLANTED}").as_str()));
        assert_eq!(header_of(&seen[4], "authorization"), None);
        for raw in seen.iter() {
            assert!(!String::from_utf8_lossy(raw).contains("page-supplied"), "the page's Authorization reached the server");
        }
        assert_eq!(b.tokens.get(), None);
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
        let b = Bridge::new(f.base.clone());
        let r = run(b.send(req("POST", "/api/auth/token/refresh", &[], Some(b"{}")))).unwrap();
        assert_eq!(b.tokens.get().as_deref(), Some(jwt.as_str()));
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
            (M::HEAD, "/api/pair/abc123"),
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
    }

    #[test]
    fn a_spelled_out_token_path_still_gets_the_stand_in() {
        let f = fake(vec![(200, br#"{"token":"real-secret"}"#.to_vec())]);
        let b = Bridge::new(f.base.clone());
        let r = run(b.send(req("POST", "/api/auth/%74oken/refresh", &[("Authorization", "Bearer x")], Some(b"{}")))).unwrap();
        assert!(!String::from_utf8(B64.decode(&r.body).unwrap()).unwrap().contains("real-secret"));
        assert_eq!(b.tokens.get().as_deref(), Some("real-secret"));
    }

    #[test]
    fn pairing_mints_a_token_the_page_never_holds() {
        let f = fake(vec![(200, br#"{"status":"done","sealedRoot":"r","token":"paired-secret"}"#.to_vec()), (204, vec![])]);
        let b = Bridge::new(f.base.clone());
        let r = run(b.send(req("GET", "/api/pair/p1", &[("X-Pair-Secret", "s3")], None))).unwrap();
        assert_eq!(header_of(&f.seen.lock().unwrap()[0], "x-pair-secret").as_deref(), Some("s3"), "the poll needs its secret");
        let v: serde_json::Value = serde_json::from_slice(&B64.decode(&r.body).unwrap()).unwrap();
        assert_eq!(v["token"], "held-by-the-app");
        assert_eq!(v["sealedRoot"], "r");
        // the trade for a cookie session sends the stand-in as its bearer; the server gets the real one
        run(b.send(req("POST", "/api/auth/token/session", &[("Authorization", "Bearer held-by-the-app")], None))).unwrap();
        assert_eq!(header_of(&f.seen.lock().unwrap()[1], "authorization").as_deref(), Some("Bearer paired-secret"));
    }

    #[test]
    fn signing_out_forgets_the_token_even_when_the_server_cannot_be_reached() {
        let store = MemoryTokenStore::default();
        store.set(Some("t".into()));
        let b = Bridge::with_store(parse_base("http://127.0.0.1:9").unwrap(), Box::new(store));
        assert_eq!(run(b.send(req("DELETE", "/api/auth/session", &[("Authorization", "Bearer x")], None))).unwrap_err(), "network");
        assert_eq!(b.tokens.get(), None);
    }

    #[test]
    fn a_token_that_is_not_a_jwt_is_replaced_whole() {
        assert_eq!(page_token("opaque-secret"), "held-by-the-app");
        assert_eq!(page_token("a.b.c"), "a.b.held-by-the-app");
        assert_eq!(page_token("a.b"), "held-by-the-app");
        let (body, token) = redact_token_answer(br#"{"token":"opaque-secret","x":1}"#);
        assert_eq!(token.as_deref(), Some("opaque-secret"));
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v, serde_json::json!({"token": "held-by-the-app", "x": 1}));
    }

    #[test]
    fn a_token_answer_that_cannot_be_read_reaches_the_page_empty() {
        // fails closed: never the raw bytes of a token call the bridge can't redact
        assert_eq!(redact_token_answer(b"token=raw-secret"), (Vec::new(), None));
        assert_eq!(redact_token_answer(br#"["raw-secret"]"#), (Vec::new(), None));
        let (body, token) = redact_token_answer(br#"{"token":{"value":"raw-secret"}}"#);
        assert_eq!(token, None);
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&body).unwrap(), serde_json::json!({"token": null}));
        // a pairing poll that isn't done yet has no token and passes unchanged
        assert_eq!(redact_token_answer(br#"{"status":"open"}"#), (br#"{"status":"open"}"#.to_vec(), None));
        let f = fake(vec![(200, b"token=raw-secret".to_vec())]);
        let b = Bridge::new(f.base.clone());
        let r = run(b.send(req("POST", "/api/auth/token", &[], Some(b"{}")))).unwrap();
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
        // the refresh's answer is held back; sign-out starts meanwhile; the late token must not come back
        let f = fake_slow(vec![(200, br#"{"token":"late-secret"}"#.to_vec()), (204, vec![])], Duration::from_millis(800));
        let b = Bridge::new(f.base.clone());
        std::thread::scope(|s| {
            let refresh = s.spawn(|| run(b.send(req("POST", "/api/auth/token/refresh", &[("Authorization", "Bearer x")], Some(b"{}")))));
            std::thread::sleep(Duration::from_millis(300));
            let out = s.spawn(|| run(b.send(req("DELETE", "/api/auth/session", &[("Authorization", "Bearer x")], None))));
            refresh.join().unwrap().unwrap();
            out.join().unwrap().unwrap();
        });
        assert_eq!(b.tokens.get(), None);
    }

    #[test]
    fn a_failed_token_call_keeps_the_old_token() {
        assert_eq!(redact_token_answer(br#"{"token":"a"}"#).1.as_deref(), Some("a"));
        assert_eq!(redact_token_answer(br#"{"token":""}"#).1, None);
        assert_eq!(redact_token_answer(b"\xff").1, None);
        let f = fake(vec![(401, br#"{"token":"nope"}"#.to_vec())]);
        let store = MemoryTokenStore::default();
        store.set(Some("old".into()));
        let b = Bridge::with_store(f.base.clone(), Box::new(store));
        run(b.send(req("POST", "/api/auth/token", &[], Some(b"{}")))).unwrap();
        assert_eq!(b.tokens.get().as_deref(), Some("old"));
    }
}
