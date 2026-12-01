//! What the main window may load. Only the app itself (the embedded SPA); any other web address opens in the system
//! browser; anything else (file:, javascript:, custom schemes) goes nowhere. New-window requests (target=_blank,
//! window.open) never make a window: web addresses go to the browser the same way.
use url::Url;

#[derive(Debug, PartialEq, Eq)]
pub enum Nav {
    /// the app's own pages
    Allow,
    /// a web page: the system browser, not this window
    External,
    /// nowhere
    Block,
}

/// The app's own origin: `http://tauri.localhost` on Windows (`https://` when the https scheme is on),
/// `tauri://localhost` on macOS and Linux. `about:blank` is the webview's own empty page.
pub fn is_app(url: &Url) -> bool {
    match url.scheme() {
        "tauri" => url.host_str() == Some("localhost"),
        "http" | "https" => url.host_str() == Some("tauri.localhost") && url.port().is_none() && url.username().is_empty(),
        "about" => url.as_str() == "about:blank",
        _ => false,
    }
}

pub fn decide(url: &Url) -> Nav {
    if is_app(url) {
        Nav::Allow
    } else if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() {
        Nav::External
    } else {
        Nav::Block
    }
}

/// A new-window request: never a window here; a web page (or one of the app's own, opened in a tab) has nowhere to go
/// but the system browser, and only real web addresses are handed over.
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
        for s in ["http://tauri.localhost/", "http://tauri.localhost/welcome?x=1", "https://tauri.localhost/a", "tauri://localhost/", "about:blank"] {
            assert_eq!(decide(&u(s)), Nav::Allow, "{s}");
        }
    }

    #[test]
    fn other_web_pages_go_to_the_browser() {
        for s in [
            "https://homelab.tail38d2ad.ts.net:8445/",
            "https://example.com/help",
            "http://example.com/",
            "http://tauri.localhost.evil.test/",
            "http://tauri.localhost:8080/",
            "http://user@tauri.localhost/",
        ] {
            assert_eq!(decide(&u(s)), Nav::External, "{s}");
        }
    }

    #[test]
    fn everything_else_goes_nowhere() {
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
    }
}
