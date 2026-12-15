//! The in-app update check (plan 5 phase 5; the desktop pipeline's update proof). Preview builds are unsigned (no code
//! signing, no update signing: the owner's), so Tauri's updater (which needs update signatures) is not used. Instead:
//! - the repo's releases on GitHub (`GET /repos/onelifestack/onelifestack-desktop/releases`, no sign-in) are read; a
//!   release newer than this build with an NSIS installer (`*-setup.exe`) and GitHub's SHA-256 digest of it is an
//!   update. Drafts never count (GitHub shows them to nobody without a sign-in anyway);
//! - the person is asked (About → Check for updates, or the tray's "Update to …" once a start-up check found one);
//! - Install downloads the installer from that release only, checks its SHA-256 against the digest, and runs it
//!   (`/P /R /UPDATE`: passive, starts the app again) once the app has quit the usual way (the page's last take first).
//!
//! Debug builds read `OLS_UPDATE_FEED` (a local fake feed, the window check's lab) instead of GitHub; release builds
//! never do. `OLS_UPDATE_ANSWER=install` (debug only) answers the questions, as `OLS_TOAST_ANSWER` does for toasts.
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Deserialize;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

/// Where release builds look for updates.
pub const RELEASES_API: &str = "https://api.github.com/repos/onelifestack/onelifestack-desktop/releases";
/// Passive, start the app again, an update (Tauri's NSIS template).
const INSTALLER_ARGS: &str = "/P /R /UPDATE";
/// The only place a release build downloads an installer from (GitHub then redirects to its file storage).
pub const DOWNLOAD_PREFIX: &str = "https://github.com/onelifestack/onelifestack-desktop/releases/download/";
/// What About says about this build.
pub const PREVIEW: &str = "Unsigned preview build";
/// The most an installer may weigh.
pub const MAX_INSTALLER: usize = 200 * 1024 * 1024;

/// A newer release, ready to install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub version: String,
    pub name: String,
    pub url: String,
    /// lowercase hex
    pub sha256: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

/// `v1.2.3` or `1.2.3-preview.1` → numbers and the pre-release part (none: a release).
pub fn parse_version(s: &str) -> Option<(u64, u64, u64, Option<String>)> {
    let s = s.trim().trim_start_matches('v');
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p.to_string())),
        None => (s, None),
    };
    let core = core.split('+').next()?;
    let mut n = core.split('.').map(|p| p.parse::<u64>().ok());
    let v = (n.next()??, n.next()??, n.next()??);
    if n.next().is_some() {
        return None;
    }
    Some((v.0, v.1, v.2, pre))
}

/// Whether `a` is newer than `b` (semver order: a release is newer than its pre-releases).
pub fn newer(a: &str, b: &str) -> bool {
    let (Some(a), Some(b)) = (parse_version(a), parse_version(b)) else { return false };
    if (a.0, a.1, a.2) != (b.0, b.1, b.2) {
        return (a.0, a.1, a.2) > (b.0, b.1, b.2);
    }
    match (&a.3, &b.3) {
        (None, Some(_)) => true,
        (Some(x), Some(y)) => pre_newer(x, y),
        _ => false,
    }
}

fn pre_newer(a: &str, b: &str) -> bool {
    for (x, y) in a.split('.').zip(b.split('.')) {
        let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            (Ok(_), Err(_)) => std::cmp::Ordering::Less,
            (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
            _ => x.cmp(y),
        };
        if ord != std::cmp::Ordering::Equal {
            return ord == std::cmp::Ordering::Greater;
        }
    }
    a.split('.').count() > b.split('.').count()
}

/// The newest release in `body` (GitHub's release list) that is newer than `current`, has an NSIS installer under
/// `prefix` and GitHub's SHA-256 digest of it. Drafts never count.
pub fn newest(body: &[u8], current: &str, prefix: &str) -> Result<Option<Update>, String> {
    let list: Vec<Release> = serde_json::from_slice(body).map_err(|_| "not a release list".to_string())?;
    let mut best: Option<Update> = None;
    for r in list.into_iter().filter(|r| !r.draft && newer(&r.tag_name, current)) {
        let Some(a) = r.assets.into_iter().find(|a| {
            a.name.ends_with("-setup.exe") && a.browser_download_url.starts_with(prefix) && !a.name.contains(['/', '\\'])
        }) else {
            continue;
        };
        let Some(sha) = a.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())) else {
            continue; // no digest: nothing to check the download against
        };
        let version = r.tag_name.trim_start_matches('v').to_string();
        if best.as_ref().is_none_or(|b| newer(&version, &b.version)) {
            best = Some(Update { version, name: a.name, url: a.browser_download_url, sha256: sha.to_ascii_lowercase() });
        }
    }
    Ok(best)
}

/// SHA-256 of `bytes`, lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether a downloaded installer is the one the release names.
pub fn verified(bytes: &[u8], u: &Update) -> bool {
    !bytes.is_empty() && bytes.len() <= MAX_INSTALLER && sha256_hex(bytes) == u.sha256
}

/// What About says.
pub fn about_text(version: &str) -> String {
    format!(
        "My Digital Well Being {version}\n{PREVIEW}: it isn't code-signed yet, so Windows may warn you when you install or update it."
    )
}

/// The feed and the download prefix: GitHub, or (debug builds) `OLS_UPDATE_FEED` and that feed's origin.
pub fn feed() -> (String, String) {
    #[cfg(debug_assertions)]
    if let Some(f) = std::env::var("OLS_UPDATE_FEED").ok().and_then(|f| url::Url::parse(&f).ok()) {
        return (f.to_string(), format!("{}/", f.origin().ascii_serialization()));
    }
    (RELEASES_API.to_string(), DOWNLOAD_PREFIX.to_string())
}

/// Debug builds only: the lab's answer to the update's questions.
fn lab_answer() -> bool {
    cfg!(debug_assertions) && std::env::var("OLS_UPDATE_ANSWER").is_ok_and(|a| a == "install")
}

/// The update found, if any (the tray offers it).
#[derive(Default)]
pub struct Found(pub Mutex<Option<Update>>);

/// The installer to run once the app has quit, with the SHA-256 it must still have then.
static PENDING: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);

/// Runs the installer at `path` only if it still is the checked one (PR #14 review 7: the temp folder is the user's,
/// so the file could be swapped between the download and Quit). The file is opened so nobody may write to it, read
/// and checked through that handle, and started while the handle is held: what is checked is what runs.
pub fn run_checked(path: &Path, sha256: &str, start: impl FnOnce(&Path) -> std::io::Result<()>) -> Result<(), String> {
    use std::io::Read;
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        open.share_mode(1); // FILE_SHARE_READ only: no writes, no delete or rename while held
    }
    let mut file = open.open(path).map_err(|e| format!("the installer can't be opened: {e}"))?;
    let mut bytes = Vec::new();
    file.by_ref().take(MAX_INSTALLER as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.is_empty() || bytes.len() > MAX_INSTALLER || sha256_hex(&bytes) != sha256 {
        return Err("the installer changed since it was checked (SHA-256 differs); not run".into());
    }
    let started = start(path).map_err(|e| format!("the installer didn't start: {e}"));
    drop(file);
    started
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("OneLifeStack-desktop")
        .https_only(!cfg!(debug_assertions))
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .unwrap_or_default()
}

async fn fetch_newest(current: &str) -> Result<Option<Update>, String> {
    let (url, prefix) = feed();
    let r = client().get(url).header("accept", "application/vnd.github+json").send().await.map_err(|_| "network".to_string())?;
    if !r.status().is_success() {
        return Err(format!("the release list answered {}", r.status().as_u16()));
    }
    let body = r.bytes().await.map_err(|_| "network".to_string())?;
    newest(&body, current, &prefix)
}

/// Checks for an update. `asked`: the person pressed Check for updates (the answer is shown either way); otherwise (at
/// start) a newer version only goes on the tray.
pub fn check(app: &AppHandle, asked: bool) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let current = app.package_info().version.to_string();
        let found = fetch_newest(&current).await;
        match &found {
            Ok(Some(u)) => eprintln!("update: {} is available (this is {current})", u.version),
            Ok(None) => eprintln!("update: {current} is the newest"),
            Err(e) => eprintln!("update: no answer ({e})"),
        }
        if let Ok(u) = &found {
            *app.state::<Found>().0.lock().unwrap_or_else(|p| p.into_inner()) = u.clone();
            crate::tray::show_update(&app, u.as_ref().map(|u| u.version.as_str()));
        }
        match found {
            Ok(Some(u)) if asked => offer(&app, u),
            Ok(None) if asked => tell(&app, &format!("You have the newest version ({current}).")),
            Err(_) if asked => tell(&app, "Couldn't check for updates. Check your connection and try again."),
            _ => {}
        }
    });
}

fn tell(app: &AppHandle, text: &str) {
    if lab_answer() {
        return;
    }
    app.dialog().message(text).title("My Digital Well Being").kind(MessageDialogKind::Info).show(|_| {});
}

/// Asks whether to install `u` now.
pub fn offer(app: &AppHandle, u: Update) {
    if lab_answer() {
        return install(app, u);
    }
    let text = format!(
        "My Digital Well Being {} is ready to install. My Digital Well Being closes, updates and starts again; your data stays.\n\nIt's an {}: Windows may warn you about it.",
        u.version,
        PREVIEW.to_lowercase()
    );
    let answer = app.clone();
    app.dialog()
        .message(text)
        .title("Update My Digital Well Being")
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom("Install".into(), "Not now".into()))
        .show(move |yes| {
            if yes {
                install(&answer, u);
            }
        });
}

/// Downloads and checks the installer, then quits; the installer runs once the app is gone ([`run_pending`]).
pub fn install(app: &AppHandle, u: Update) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let (_, prefix) = feed();
        let got = async {
            if !u.url.starts_with(&prefix) {
                return Err("not this repo's release".to_string());
            }
            let r = client().get(&u.url).send().await.map_err(|_| "network".to_string())?;
            if !r.status().is_success() {
                return Err(format!("the download answered {}", r.status().as_u16()));
            }
            if r.content_length().is_some_and(|n| n as usize > MAX_INSTALLER) {
                return Err("too large".into());
            }
            let bytes = r.bytes().await.map_err(|_| "network".to_string())?;
            if !verified(&bytes, &u) {
                return Err("the download isn't the release's installer (SHA-256 differs)".into());
            }
            let dir = std::env::temp_dir().join("My Digital Well Being-update");
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let path = dir.join(&u.name);
            std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
            Ok(path)
        }
        .await;
        match got {
            Ok(path) => {
                eprintln!("update: {} downloaded and checked; installing after quit", u.version);
                *PENDING.lock().unwrap_or_else(|p| p.into_inner()) = Some((path, u.sha256.clone()));
                app.exit(0);
            }
            Err(e) => {
                eprintln!("update: not installed ({e})");
                tell(&app, "The update couldn't be downloaded. Try again later.");
            }
        }
    });
}

/// At the very end of Quit (after the page's last take): starts the installer waiting, if any. False when there was one
/// and it didn't start (the person answered No to Windows, for one): the app then starts again instead of staying gone.
pub fn run_pending() -> bool {
    let Some((path, sha256)) = PENDING.lock().unwrap_or_else(|p| p.into_inner()).take() else { return true };
    match run_checked(&path, &sha256, start_installer) {
        Ok(()) => {
            eprintln!("update: installer started");
            true
        }
        Err(e) => {
            eprintln!("update: {e}");
            false
        }
    }
}

/// Starts the installer through the Windows shell. It installs for all users, so its manifest asks for administrator
/// rights, and only the shell shows that question: CreateProcess (`std::process::Command`) from this unelevated app fails
/// with ERROR_ELEVATION_REQUIRED (740). Returns once the person has answered; a No is an error (1223).
#[cfg(windows)]
fn start_installer(path: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let file: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let args: Vec<u16> = INSTALLER_ARGS.encode_utf16().chain([0]).collect();
    // SAFETY: a zeroed SHELLEXECUTEINFOW is valid (all optional); both strings end in 0 and outlive the call
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        // NOASYNC: this thread has no message loop and the app quits right after. NO_UI: no error box (the administrator
        // question is not one and still shows)
        info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        info.lpFile = file.as_ptr();
        info.lpParameters = args.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        if ShellExecuteExW(&mut info) == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn start_installer(_: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other(format!("only Windows has an installer ({INSTALLER_ARGS})")))
}

/// About: the version and "Unsigned preview build", with Check for updates.
pub fn about(app: &AppHandle) {
    let version = app.package_info().version.to_string();
    let answer = app.clone();
    app.dialog()
        .message(about_text(&version))
        .title("About My Digital Well Being")
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom("Check for updates".into(), "Close".into()))
        .show(move |check_now| {
            if check_now {
                check(&answer, true);
            }
        });
}

/// Debug builds only: a second launch with `--lab-update` checks for updates as Check for updates does.
pub fn lab_update<S: AsRef<str>>(args: &[S]) -> bool {
    cfg!(debug_assertions) && args.iter().skip(1).any(|a| a.as_ref() == "--lab-update")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "4f1c1b0b2b6a4e5f8d9c0a1b2c3d4e5f60718293a4b5c6d7e8f9001122334455";

    fn release(tag: &str, draft: bool, asset: &str, url_prefix: &str, digest: Option<&str>) -> serde_json::Value {
        serde_json::json!({
            "tag_name": tag, "draft": draft, "prerelease": true,
            "assets": [{ "name": asset, "browser_download_url": format!("{url_prefix}{tag}/{asset}"), "digest": digest }]
        })
    }

    #[test]
    fn versions_compare_as_semver() {
        assert!(newer("0.2.0", "0.1.0"));
        assert!(newer("v0.1.10", "0.1.9"));
        assert!(newer("1.0.0", "1.0.0-preview.2"));
        assert!(newer("1.0.0-preview.10", "1.0.0-preview.9"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.1.0", "0.2.0"));
        assert!(!newer("0.1.0-preview.1", "0.1.0"));
        assert!(!newer("latest", "0.1.0"));
        assert!(!newer("0.1", "0.0.9"));
    }

    #[test]
    fn the_newest_published_release_with_a_checked_installer_is_the_update() {
        let p = DOWNLOAD_PREFIX;
        let s = format!("sha256:{SHA}");
        let list = serde_json::json!([
            release("v0.3.0", true, "OneLifeStack_0.3.0_x64-setup.exe", p, Some(&s)), // a draft: never
            release("v0.2.1", false, "OneLifeStack_0.2.1_x64-setup.exe", p, None),     // no digest: nothing to check against
            release("v0.2.0", false, "OneLifeStack_0.2.0_x64-setup.exe", p, Some(&s)),
            release("v0.1.5", false, "OneLifeStack_0.1.5_x64-setup.exe", p, Some(&s)),
            release("v0.2.2", false, "OneLifeStack_0.2.2_x64-setup.exe", "https://example.com/", Some(&s)), // elsewhere
            release("v0.2.3", false, "OneLifeStack_0.2.3_x64.msi", p, Some(&s)), // not the NSIS installer
            release("v0.0.9", false, "OneLifeStack_0.0.9_x64-setup.exe", p, Some(&s)),
        ]);
        let u = newest(list.to_string().as_bytes(), "0.1.0", p).unwrap().unwrap();
        assert_eq!(u.version, "0.2.0");
        assert_eq!(u.url, format!("{p}v0.2.0/OneLifeStack_0.2.0_x64-setup.exe"));
        assert_eq!(u.sha256, SHA);
        assert_eq!(newest(list.to_string().as_bytes(), "0.2.0", p).unwrap(), None, "nothing newer");
        assert!(newest(b"{\"message\":\"Not Found\"}", "0.1.0", p).is_err());
        assert_eq!(newest(b"[]", "0.1.0", p).unwrap(), None);
    }

    #[test]
    fn only_the_release_named_installer_is_run() {
        let bytes = b"MZ installer bytes";
        let u = Update { version: "0.2.0".into(), name: "x-setup.exe".into(), url: String::new(), sha256: sha256_hex(bytes) };
        assert!(verified(bytes, &u));
        assert!(!verified(b"MZ something else", &u));
        assert!(!verified(b"", &Update { sha256: sha256_hex(b""), ..u.clone() }));
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        // the download happens only from this repo's releases, and the installer only after a match
        let src = include_str!("update.rs");
        let inst = src.split("pub fn install(").nth(1).unwrap().split("pub fn run_pending").next().unwrap();
        assert!(inst.find("u.url.starts_with(&prefix)").unwrap() < inst.find("client().get(&u.url)").unwrap());
        assert!(inst.find("verified(&bytes, &u)").unwrap() < inst.find("std::fs::write(&path").unwrap());
        assert!(!inst.contains("Command::new"), "the installer runs only after Quit (run_pending)");
    }

    #[test]
    fn the_installer_is_checked_again_right_before_it_runs() {
        let dir = std::env::temp_dir().join(format!("ols-update-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x-setup.exe");
        let good = b"MZ the checked installer";
        std::fs::write(&path, good).unwrap();
        let sha = sha256_hex(good);
        // swapped in the temp folder after the download's check: refused, never started
        std::fs::write(&path, b"MZ something else").unwrap();
        let mut ran = 0;
        assert!(run_checked(&path, &sha, |_| {
            ran += 1;
            Ok(())
        })
        .is_err());
        assert_eq!(ran, 0, "a changed installer ran");
        // the checked one: started, and while it starts nobody can write to it
        std::fs::write(&path, good).unwrap();
        assert!(run_checked(&path, &sha, |p| {
            ran += 1;
            if cfg!(windows) {
                assert!(std::fs::OpenOptions::new().write(true).open(p).is_err(), "writable while being started");
            }
            Ok(())
        })
        .is_ok());
        assert_eq!(ran, 1);
        assert!(run_checked(&dir.join("missing.exe"), &sha, |_| Ok(())).is_err());
        let src = include_str!("update.rs");
        let pending = src.split("pub fn run_pending() -> bool").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(pending.contains("run_checked(&path, &sha256,"), "run_pending starts the installer only through the check");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_installer_is_started_through_the_shell_and_a_no_brings_the_app_back() {
        let conf = include_str!("../tauri.conf.json");
        assert!(conf.contains(r#""installMode": "perMachine""#));
        // everything before this module: this test's own words don't count
        let src = include_str!("update.rs").split("mod tests").next().unwrap();
        assert!(!src.contains("Command::new"), "CreateProcess can't start an installer that asks for administrator rights");
        assert!(src.contains("ShellExecuteExW(&mut info)"));
        let lib = include_str!("lib.rs");
        assert!(lib.contains("if update::run_pending() {"));
        assert!(lib.contains("app.request_restart();"));
    }

    #[test]
    fn release_builds_ask_only_github_and_download_only_this_repos_releases() {
        assert_eq!(RELEASES_API, "https://api.github.com/repos/onelifestack/onelifestack-desktop/releases");
        let (url, prefix) = feed();
        if !cfg!(debug_assertions) || std::env::var("OLS_UPDATE_FEED").is_err() {
            assert_eq!(url, RELEASES_API);
            assert_eq!(prefix, DOWNLOAD_PREFIX);
        }
        let src = include_str!("update.rs");
        let f = src.split("pub fn feed()").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(f.contains("#[cfg(debug_assertions)]\n    if let Some(f) = std::env::var(\"OLS_UPDATE_FEED\")"), "release builds never read the feed override");
        assert!(src.contains(".https_only(!cfg!(debug_assertions))"));
        assert!(!lab_update(&["app.exe"]) && !lab_update(&["--lab-update"]));
        assert_eq!(lab_update(&["app.exe", "--lab-update"]), cfg!(debug_assertions));
    }

    #[test]
    fn about_says_the_version_and_unsigned_preview_build() {
        let t = about_text("0.2.0");
        assert!(t.starts_with("My Digital Well Being 0.2.0\nUnsigned preview build"));
    }
}
