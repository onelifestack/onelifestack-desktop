//! The `/api` bridge. The pinned SPA calls its server with relative, same-origin URLs (`fetch("/api/...")`), and in this
//! window its origin is the app itself, not a server. `bridge.js` (injected before the page's own scripts) hands every
//! same-origin `/api/...` fetch to [`api_fetch`], which sends it to the configured server. The server's cookies (session,
//! XSRF-TOKEN) stay in this process's cookie jar and never reach the page; the XSRF header is added here.
//! Phase 2 replaces the cookie session with a bearer app token kept in Windows Credential Manager.
use std::time::Duration;

use reqwest::cookie::{CookieStore, Jar};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use url::Url;

/// Preview builds talk to the homelab snapshot of `develop` unless `OLS_API_BASE` says otherwise.
pub const DEFAULT_API_BASE: &str = "https://homelab.tail38d2ad.ts.net:8445";
/// The script the window runs before the SPA.
pub const BRIDGE_JS: &str = include_str!("bridge.js");

/// Request headers the page may set; everything else (Cookie, Authorization, Host, Origin...) is dropped.
const PASS_REQUEST: &[&str] = &["accept", "content-type", "x-xsrf-token"];
/// Response headers the page sees. Set-Cookie never does.
const PASS_RESPONSE: &[&str] = &["content-type", "cache-control", "retry-after"];
const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];

#[derive(Debug, PartialEq, Eq)]
pub enum BridgeError {
    BadBase(String),
    BadPath(String),
    BadMethod(String),
}
impl std::fmt::Display for BridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadBase(s) => write!(f, "server address not allowed: {s}"),
            Self::BadPath(s) => write!(f, "only /api/ paths go to the server: {s}"),
            Self::BadMethod(s) => write!(f, "method not allowed: {s}"),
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

/// `OLS_API_BASE` when it is set and valid, else [`DEFAULT_API_BASE`]. (A Settings field comes with sign-in, phase 2.)
pub fn resolve_base(env: Option<&str>) -> Url {
    env.and_then(|s| parse_base(s).ok())
        .unwrap_or_else(|| parse_base(DEFAULT_API_BASE).expect("default base is valid"))
}

/// The server URL for a page path. Only `/api` and below, with no tricks that could leave the server or the prefix.
pub fn target_url(base: &Url, path_and_query: &str) -> Result<Url, BridgeError> {
    let bad = || BridgeError::BadPath(path_and_query.to_string());
    let path = path_and_query.split(['?', '#']).next().unwrap_or("");
    if !(path == "/api" || path.starts_with("/api/")) || path.contains('\\') || path_and_query.contains('#') {
        return Err(bad());
    }
    let lower = path.to_ascii_lowercase();
    if path.split('/').any(|seg| seg == ".." || seg == ".") || lower.contains("%2e") || lower.contains("%2f") || lower.contains("%5c") {
        return Err(bad());
    }
    let u = base.join(path_and_query).map_err(|_| bad())?;
    if u.origin() != base.origin() || !(u.path() == "/api" || u.path().starts_with("/api/")) {
        return Err(bad());
    }
    Ok(u)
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

#[derive(Debug, Deserialize)]
pub struct ApiRequest {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ApiResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

pub struct Bridge {
    base: Url,
    jar: Arc<Jar>,
    client: reqwest::Client,
}

impl Bridge {
    pub fn new(base: Url) -> Self {
        let jar = Arc::new(Jar::default());
        let client = reqwest::Client::builder()
            .cookie_provider(jar.clone())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .user_agent(concat!("OneLifeStack-desktop/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("http client");
        Self { base, jar, client }
    }
    pub fn base(&self) -> &Url {
        &self.base
    }

    pub async fn send(&self, req: ApiRequest) -> Result<ApiResponse, String> {
        let url = target_url(&self.base, &req.path).map_err(|e| e.to_string())?;
        let method = check_method(&req.method).map_err(|e| e.to_string())?;
        let mut headers = request_headers(&req.headers);
        let changes = !matches!(method, reqwest::Method::GET | reqwest::Method::HEAD);
        if changes && !headers.iter().any(|(k, _)| k == "x-xsrf-token") {
            let cookies = self.jar.cookies(&url).and_then(|h| h.to_str().ok().map(str::to_string));
            if let Some(t) = cookies.as_deref().and_then(xsrf_token) {
                headers.push(("x-xsrf-token".into(), t));
            }
        }
        let mut rb = self.client.request(method, url);
        for (k, v) in headers {
            rb = rb.header(k, v);
        }
        if changes {
            if let Some(b) = req.body {
                rb = rb.body(b);
            }
        }
        // a network failure rejects, so the page's own "Can't reach OneLifeStack" path runs
        let res = rb.send().await.map_err(|_| "network".to_string())?;
        let status = res.status().as_u16();
        let headers = response_headers(res.headers().iter().filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str(), v))));
        let body = res.text().await.map_err(|_| "network".to_string())?;
        Ok(ApiResponse { status, headers, body })
    }
}

#[tauri::command]
pub async fn api_fetch(state: tauri::State<'_, Bridge>, request: ApiRequest) -> Result<ApiResponse, String> {
    state.send(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        parse_base(DEFAULT_API_BASE).unwrap()
    }

    #[test]
    fn default_base_is_the_homelab_snapshot() {
        assert_eq!(resolve_base(None).as_str(), "https://homelab.tail38d2ad.ts.net:8445/");
    }

    #[test]
    fn env_base_wins_only_when_valid() {
        assert_eq!(resolve_base(Some("https://example.test")).as_str(), "https://example.test/");
        assert_eq!(resolve_base(Some("http://localhost:8080")).as_str(), "http://localhost:8080/");
        assert_eq!(resolve_base(Some("http://example.test")), base());
        assert_eq!(resolve_base(Some("not a url")), base());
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
            assert!(target_url(&base(), p).is_err(), "{p}");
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
    }

    #[test]
    fn page_never_sees_set_cookie() {
        let h = response_headers([("Set-Cookie", "SESSION=s"), ("Content-Type", "application/json"), ("X-Other", "1")].into_iter());
        assert_eq!(h, vec![("content-type".into(), "application/json".into())]);
    }

    #[test]
    fn xsrf_token_from_cookie_header() {
        assert_eq!(xsrf_token("SESSION=a; XSRF-TOKEN=b-c"), Some("b-c".into()));
        assert_eq!(xsrf_token("XSRF-TOKEN="), None);
        assert_eq!(xsrf_token("SESSION=a"), None);
    }

    #[test]
    fn bridge_script_routes_only_same_origin_api() {
        assert!(BRIDGE_JS.contains("api_fetch"));
        assert!(BRIDGE_JS.contains("location.origin"));
    }

    #[test]
    fn refused_paths_never_reach_the_network() {
        let b = Bridge::new(parse_base("https://example.invalid").unwrap());
        let r = tauri::async_runtime::block_on(b.send(ApiRequest { method: "GET".into(), path: "/secret".into(), headers: vec![], body: None }));
        assert!(r.unwrap_err().contains("only /api/"));
    }

    #[test]
    fn unreachable_server_rejects_as_network() {
        // nothing listens on port 9 here: the page must see a rejection (its "Can't reach OneLifeStack"), not a status
        let b = Bridge::new(parse_base("http://127.0.0.1:9").unwrap());
        let r = tauri::async_runtime::block_on(b.send(ApiRequest { method: "GET".into(), path: "/api/auth/me".into(), headers: vec![], body: None }));
        assert_eq!(r.unwrap_err(), "network");
    }
}
