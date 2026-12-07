//! What the main window may load. Only the app itself (the embedded SPA); a public web address opens in the system
//! browser; anything else (file:, javascript:, custom schemes, this computer or the local network) goes nowhere.
//! New-window requests (target=_blank, window.open) never make a window: web addresses go to the browser the same way.
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use url::{Host, Url};

#[derive(Debug, PartialEq, Eq)]
pub enum Nav {
    /// the app's own pages
    Allow,
    /// a public web page: the system browser, not this window
    External,
    /// nowhere
    Block,
}

/// The app's start page, on its own origin (the only one the window shows).
pub fn app_start() -> Url {
    Url::parse(if cfg!(windows) { "http://tauri.localhost/" } else { "tauri://localhost/" }).expect("the app's start page")
}

/// The app's own origin: `http://tauri.localhost` on Windows (Tauri's default, no https scheme), `tauri://localhost`
/// elsewhere. `about:blank` is the webview's own empty page.
pub fn is_app(url: &Url) -> bool {
    if url.as_str() == "about:blank" {
        return true;
    }
    let plain = url.username().is_empty() && url.password().is_none() && url.port().is_none();
    if cfg!(windows) {
        plain && url.scheme() == "http" && url.host_str() == Some("tauri.localhost")
    } else {
        plain && url.scheme() == "tauri" && url.host_str() == Some("localhost")
    }
}

fn local_v4(ip: Ipv4Addr) -> bool {
    ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified() || ip.is_broadcast() || ip.octets()[0] == 100 && (ip.octets()[1] & 0xc0) == 64
}
fn local_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments()[0];
    ip.is_loopback() || ip.is_unspecified() || (s & 0xfe00) == 0xfc00 || (s & 0xffc0) == 0xfe80 || ip.to_ipv4_mapped().is_some_and(local_v4)
}

/// This computer or the local network (loopback, private, link-local and shared ranges, `localhost`, `*.localhost`,
/// `*.local`, single-label names): the page must not make the system browser call those.
pub fn is_local_host(url: &Url) -> bool {
    match url.host() {
        None => true,
        Some(Host::Ipv4(ip)) => local_v4(ip),
        Some(Host::Ipv6(ip)) => local_v6(ip),
        Some(Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            d == "localhost" || d.ends_with(".localhost") || d.ends_with(".local") || !d.contains('.') || d.parse::<IpAddr>().is_ok()
        }
    }
}

pub fn decide(url: &Url) -> Nav {
    if is_app(url) {
        Nav::Allow
    } else if matches!(url.scheme(), "http" | "https") && url.username().is_empty() && url.password().is_none() && !is_local_host(url) {
        Nav::External
    } else {
        Nav::Block
    }
}

/// A new-window request: never a window here; only a public web page is handed to the system browser.
pub fn decide_new_window(url: &Url) -> Nav {
    match decide(url) {
        Nav::External => Nav::External,
        _ => Nav::Block,
    }
}

/// After a prompt closes, no other for this long, so a page can't flood the person with prompts.
pub const PROMPT_EVERY: Duration = Duration::from_secs(2);

/// After Cancel, the same host gets no prompt for this long (a page that keeps navigating there is ignored).
pub const CANCEL_QUIET: Duration = Duration::from_secs(10);

/// The words of the confirm: the host only (no path or query, which a page could fill with something misleading).
pub fn prompt_text(url: &Url) -> String {
    format!("Open {} in your browser?", url.host_str().unwrap_or("this page"))
}

#[derive(Default)]
struct GateState {
    /// the host whose prompt is showing now
    showing: Option<String>,
    /// when the last prompt closed
    closed: Option<Instant>,
    /// the last host the person said Cancel to, and when
    cancelled: Option<(String, Instant)>,
}

/// Opening the system browser (or a file in its app) needs the person: never a second dialog while one shows; none
/// within [`PROMPT_EVERY`] after one closes; none for a host within [`CANCEL_QUIET`] after Cancel on it.
#[derive(Default)]
pub struct OpenGate(Mutex<GateState>);

impl OpenGate {
    /// True when a prompt about `host` may show now (it then counts as showing until [`OpenGate::done`]).
    pub fn begin(&self, host: &str, now: Instant) -> bool {
        let host = host.to_ascii_lowercase();
        let mut g = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if g.showing.is_some() || g.closed.is_some_and(|c| now.saturating_duration_since(c) < PROMPT_EVERY) {
            return false;
        }
        if g.cancelled.as_ref().is_some_and(|(h, at)| *h == host && now.saturating_duration_since(*at) < CANCEL_QUIET) {
            return false;
        }
        g.showing = Some(host);
        true
    }
    /// The prompt closed: `open` is the person's answer.
    pub fn done(&self, open: bool, now: Instant) {
        let mut g = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let host = g.showing.take();
        g.closed = Some(now);
        if !open {
            g.cancelled = host.map(|h| (h, now));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn the_app_itself_loads_in_the_window() {
        // the erase's start page (revoke.rs) is the app's own
        assert!(is_app(&app_start()) && app_start().path() == "/");
        let app: &[&str] = if cfg!(windows) { &["http://tauri.localhost/", "http://tauri.localhost/welcome?x=1"] } else { &["tauri://localhost/", "tauri://localhost/welcome"] };
        for s in app.iter().chain(&["about:blank"]) {
            assert_eq!(decide(&u(s)), Nav::Allow, "{s}");
        }
    }

    #[test]
    fn only_the_platforms_own_app_origin() {
        let other: &[&str] = if cfg!(windows) { &["https://tauri.localhost/", "tauri://localhost/"] } else { &["http://tauri.localhost/", "https://tauri.localhost/"] };
        for s in other {
            assert_ne!(decide(&u(s)), Nav::Allow, "{s}");
        }
    }

    #[test]
    fn public_web_pages_go_to_the_browser() {
        for s in ["https://homelab.tail38d2ad.ts.net:8445/", "https://example.com/help", "http://example.com/", "http://tauri.localhost.example.com/", "http://93.184.216.34/"] {
            assert_eq!(decide(&u(s)), Nav::External, "{s}");
        }
    }

    #[test]
    fn this_computer_and_the_local_network_go_nowhere() {
        for s in [
            "http://localhost:8080/", "http://127.0.0.1/", "http://[::1]/", "http://10.0.0.1/admin", "http://192.168.1.1/", "http://172.16.0.1/",
            "http://169.254.169.254/", "http://100.64.0.1/", "http://0.0.0.0/", "http://[fd00::1]/", "http://[fe80::1]/", "http://[::ffff:127.0.0.1]/",
            "http://2130706433/", "http://0x7f.1/", "http://127.1/", "http://localhost./", "http://127.0.0.1./",
            "http://router/", "http://printer.local/", "http://tauri.localhost:8080/", "http://x.localhost/", "http://user@example.com/",
        ] {
            assert_eq!(decide(&u(s)), Nav::Block, "{s}");
        }
    }

    #[test]
    fn other_schemes_go_nowhere() {
        for s in ["file:///c:/windows/system32/", "javascript:alert(1)", "ms-settings:privacy", "data:text/html,hi", "blob:http://tauri.localhost/x", "about:srcdoc", "mailto:a@b.c"] {
            assert_eq!(decide(&u(s)), Nav::Block, "{s}");
        }
    }

    #[test]
    fn no_popups() {
        assert_eq!(decide_new_window(&u("https://example.com/")), Nav::External);
        assert_eq!(decide_new_window(&u("http://tauri.localhost/welcome")), Nav::Block);
        assert_eq!(decide_new_window(&u("about:blank")), Nav::Block);
        assert_eq!(decide_new_window(&u("file:///c:/x")), Nav::Block);
        assert_eq!(decide_new_window(&u("http://127.0.0.1/")), Nav::Block);
    }

    #[test]
    fn one_prompt_at_a_time_and_at_most_one_every_two_seconds() {
        let t0 = Instant::now();
        let s = |x: u64| t0 + Duration::from_millis(x);
        let g = OpenGate::default();
        assert!(g.begin("a.example", s(0)));
        // follow-up 7: never a second dialog while one shows, however long it stays open
        assert!(!g.begin("b.example", s(5_000)));
        assert!(!g.begin("b.example", s(600_000)), "a prompt left open still blocks (no stuck fallback)");
        // the 2 s count from when it closes, not when it opened
        g.done(true, s(601_000));
        assert!(!g.begin("b.example", s(602_999)), "closed 1.999 s ago");
        assert!(g.begin("b.example", s(603_000)));
        g.done(true, s(604_000));
        // a burst of opens gets one prompt
        let shown = (0..50).filter(|i| g.begin("c.example", s(610_000 + i * 10))).count();
        assert_eq!(shown, 1);
    }

    #[test]
    fn after_a_cancel_the_same_host_is_left_alone_for_ten_seconds() {
        let t0 = Instant::now();
        let s = |x: u64| t0 + Duration::from_millis(x);
        let g = OpenGate::default();
        assert!(g.begin("pushy.example", s(0)));
        g.done(false, s(1_000));
        assert!(!g.begin("pushy.example", s(3_500)), "the same host again, 2.5 s after Cancel");
        assert!(!g.begin("PUSHY.example", s(10_999)), "hosts compare without case");
        assert!(g.begin("other.example", s(3_500)), "another host may ask once the 2 s are over");
        g.done(false, s(4_000));
        assert!(g.begin("pushy.example", s(11_000)), "10 s after its Cancel");
        g.done(true, s(12_000));
        // an Open doesn't hold the host back
        assert!(g.begin("pushy.example", s(14_000)));
    }

    #[test]
    fn the_prompt_names_the_host_only() {
        assert_eq!(prompt_text(&u("https://example.com/help?x=Click%20Open")), "Open example.com in your browser?");
        assert_eq!(prompt_text(&u("https://docs.example.org:8443/a")), "Open docs.example.org in your browser?");
    }
}
