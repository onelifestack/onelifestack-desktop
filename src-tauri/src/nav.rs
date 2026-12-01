//! What the main window may load. Only the app itself (the embedded SPA); a public web address opens in the system
//! browser; anything else (file:, javascript:, custom schemes, this computer or the local network) goes nowhere.
//! New-window requests (target=_blank, window.open) never make a window: web addresses go to the browser the same way.
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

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

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn the_app_itself_loads_in_the_window() {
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
}
