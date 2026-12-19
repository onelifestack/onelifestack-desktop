//! OneLifeStack for desktop, phase 1: one window with the pinned screen-time SPA (dist/, scripts/fetch-spa), its `/api`
//! calls bridged to the server (bridge.rs), the window kept to the app's own pages (nav.rs), a tray with Open and Quit,
//! one running copy, and start at login registered (hidden in the tray, `--minimized`) but left off until onboarding
//! (phase 2) asks.
//! Phase 2: the bearer token is kept in Windows Credential Manager (tokens.rs), and opening the system browser asks the
//! person first.
pub mod account;
pub mod bridge;
#[cfg(windows)]
mod endsession;
pub mod files;
pub mod nav;
pub mod presence;
pub mod revoke;
pub mod signin;
pub mod startup;
pub mod toast;
pub mod tokens;
pub mod tracker;
#[cfg(windows)]
pub mod tracker_win;
pub mod tracking;
pub mod tray;
pub mod update;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Manager, RunEvent, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_opener::OpenerExt;

/// What the desktop adds to the page for sync, presence and reminders (after bridge.js, before the SPA).
pub const DESKTOP_JS: &str = include_str!("desktop.js");

/// The flag start at login launches with: the app starts hidden in the tray.
pub const MINIMIZED: &str = "--minimized";

/// Debug builds only: a second launch with `--lab-quit` quits the running copy the way the tray's Quit does.
pub fn lab_quit<S: AsRef<str>>(args: &[S]) -> bool {
    cfg!(debug_assertions) && args.iter().skip(1).any(|a| a.as_ref() == "--lab-quit")
}

pub fn starts_hidden<S: AsRef<str>>(args: impl IntoIterator<Item = S>) -> bool {
    args.into_iter().skip(1).any(|a| a.as_ref() == MINIMIZED)
}

/// A public page the window won't show: the person is asked first ("Open <host> in your browser?" Open / Cancel), one
/// prompt at a time and at most one every 2 seconds (nav::OpenGate); anything over that is dropped. The dialog is shown
/// from Rust, so the window needs no dialog permission. Never blocks: this runs on the navigation callback.
fn open_outside(app: &AppHandle, url: &url::Url) {
    if !app.state::<nav::OpenGate>().begin(url.host_str().unwrap_or(""), Instant::now()) {
        return;
    }
    let answer_app = app.clone();
    let target = url.to_string();
    app.dialog()
        .message(nav::prompt_text(url))
        .title("My Digital Wellbeing")
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom("Open".to_string(), "Cancel".to_string()))
        .show(move |open| {
            answer_app.state::<nav::OpenGate>().done(open, Instant::now());
            if open {
                let _ = answer_app.opener().open_url(target, None::<&str>);
            }
        });
}

/// Where settings are kept: Credential Manager on Windows (DPAPI, this user); nowhere elsewhere (Windows only for now).
fn settings_vault() -> Box<dyn tokens::Vault> {
    #[cfg(windows)]
    {
        Box::new(tokens::CredentialManager)
    }
    #[cfg(not(windows))]
    {
        struct Nowhere;
        impl tokens::Vault for Nowhere {
            fn read(&self, _: &str) -> Result<Option<String>, String> {
                Ok(None)
            }
            fn write(&self, _: &str, _: &str) -> Result<(), String> {
                Err("no settings store on this platform".into())
            }
            fn delete(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
        }
        Box::new(Nowhere)
    }
}

/// The script that tells the page the sign-in through accounts started or ended: fixed text, one of two.
pub fn account_event_js(signed_in: bool) -> &'static str {
    if signed_in {
        "window.dispatchEvent(new CustomEvent('olsaccount', { detail: { signedIn: true } }))"
    } else {
        "window.dispatchEvent(new CustomEvent('olsaccount', { detail: { signedIn: false } }))"
    }
}

/// Shows the main window, restores it if it was minimized and gives it focus.
pub fn focus_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        if w.is_minimized().unwrap_or(false) {
            let _ = w.unminimize();
        }
        let _ = w.set_focus();
    }
}

pub fn run() {
    let base = bridge::resolve_base(bridge::base_override().as_deref());
    // where this computer signs in, once, through the browser (signin.rs); the refresh token is kept in Credential
    // Manager (<prefix>refresh/<accounts origin>), the access token in memory (account.rs)
    let accounts = signin::resolve_accounts(signin::accounts_override().as_deref());
    // a debug build in the window check's lab keeps its Credential Manager targets under a prefix of its own
    // (OLS_CRED_PREFIX), never the owner's (issue #19)
    if tokens::prefix() != tokens::TARGET_PREFIX {
        eprintln!("lab: Credential Manager targets under {}", tokens::prefix());
    }
    // what earlier lab runs left under the app's own targets (a local server's sign-in, device id, account) goes; the
    // settings, the tracking answer included, are never touched (issue #19)
    tokens::sweep_leftovers_at_start(&base, &accounts);
    // the device token from Credential Manager (com.onelifestack.desktop/<server origin>), so sync works after a restart
    // and this computer's device id (com.onelifestack.desktop/device-id/<server origin>), and the account it was
    // registered with (com.onelifestack.desktop/device-account/<server origin>), and the self sign-out mark
    // (com.onelifestack.desktop/signed-out-here/<server origin>): an unlink from elsewhere erases, a Sign out here doesn't
    // (issue #29)
    let bridge = bridge::Bridge::with_all_stores(
        base.clone(),
        tokens::device_store(&base),
        tokens::device_id_store(&base),
        tokens::paired_account_store(&base),
        tokens::signed_out_here_store(&base),
    );
    // the sign-in through accounts: its access token goes on the page's account calls (plan p1c)
    bridge.set_signin(std::sync::Arc::new(account::Account::new(accounts.clone(), tokens::refresh_store(&accounts))));
    tauri::Builder::default()
        // one running copy: a second launch brings this one forward (has to be the first plugin); in debug builds a second
        // launch with --lab-quit is the tray's Quit (the window check's lab part: nobody can click the tray)
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if lab_quit(&args) {
                tray::quit(app);
            } else if update::lab_update(&args) {
                update::check(app, true);
            } else {
                focus_main(app)
            }
        }))
        // turned on only by the person (onboarding's last step, Settings: startup.rs); the window has no plugin permission
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec![MINIMIZED])))
        // used from Rust only (the navigation guard below); the window has no opener permission
        .plugin(tauri_plugin_opener::init())
        // the "Open in your browser?" confirm, shown from Rust; the window has no dialog permission
        .plugin(tauri_plugin_dialog::init())
        .manage(nav::OpenGate::default())
        .manage(std::sync::Mutex::new(toast::ToastGate::default()))
        .manage(update::Found::default())
        .manage(bridge)
        .invoke_handler(tauri::generate_handler![
            bridge::api_fetch,
            signin::account_sign_in,
            files::open_file,
            tracking::tracker_take,
            tracking::tracker_settings,
            tracking::tracker_status,
            tracking::tracker_ask_consent,
            tracking::tracker_pause,
            startup::startup_status,
            startup::startup_set,
            toast::reminder_toast
        ])
        .setup(|app| {
            // temporary copies of vault files opened in their own app: this run's folder (the last run's is deleted)
            let local = app.path().app_local_data_dir()?;
            // a lab build (its own Credential Manager prefix) keeps its copies apart: the folder is cleared at start and
            // by the erase, and the real app's is in the same app data
            let files_base = if tokens::prefix() == tokens::TARGET_PREFIX { local.clone() } else { local.join("lab") };
            app.manage(files::OpenFiles::start(&files_base));
            // the tracker, with the apps to ignore from Credential Manager and what waited for the page at the last Quit
            // (kept encrypted for this Windows user next to the WebView data, issue #28; a lab build's file is its own)
            let (now, offset) = tracking::now_and_offset();
            let outbox = tracking::ProtectedFile { path: local.join(tracking::outbox_file_name(tokens::prefix())) };
            app.manage(tracking::Tracking::start_with(
                tracking::IgnoredApps::new(settings_vault(), tracking::ignored_target()),
                settings_vault(),
                Box::new(outbox),
                now,
                offset,
            ));
            // the window is declared in tauri.conf.json with "create": false, so the bridge runs before the SPA
            let conf = app.config().app.windows.iter().find(|w| w.label == "main").expect("main window in tauri.conf.json").clone();
            let script = bridge::bridge_script(app.state::<bridge::Bridge>().base());
            let nav_app = app.handle().clone();
            let popup_app = app.handle().clone();
            // sync refused this computer's sign-in (401): sign in again, nothing erased yet (revoke.rs, Ruling 2026-12-01).
            // This computer's device unlinked from somewhere else (not by a Sign out here): erase and start again (owner
            // decision 2026-12-05, issue #29)
            let ended_app = app.handle().clone();
            app.state::<bridge::Bridge>().on_session_ended(Box::new(move || revoke::sign_in_again(&ended_app)));
            let revoke_app = app.handle().clone();
            app.state::<bridge::Bridge>().on_unlinked(Box::new(move || revoke::revoke(&revoke_app)));
            // judged an erase: kept as pending before any token goes (issue #36 ruling 1)
            app.state::<bridge::Bridge>().on_erase_pending(Box::new(revoke::keep_pending_before_erase));
            // the sign-in through accounts started or ended (a sign-in, Sign out, accounts' invalid_grant): the page is
            // told with the window event `olsaccount` (detail {signedIn}); never a token
            let account_app = app.handle().clone();
            if let Some(a) = app.state::<bridge::Bridge>().signin() {
                a.on_change(Box::new(move |on| {
                    // signed in: screen time that waited (signed out, or from before the last Quit) goes to the page now
                    if on {
                        account_app.state::<tracking::Tracking>().signed_in();
                        // perhaps another account: no unlink is judged until its own /api/auth/me (issue #29)
                        account_app.state::<bridge::Bridge>().account_signed_in();
                    }
                    if let Some(w) = account_app.get_webview_window("main") {
                        let _ = w.eval(account_event_js(on));
                    }
                }));
            }
            let window = WebviewWindowBuilder::from_config(app.handle(), &conf)?
                .initialization_script(&script)
                // presence from this computer's input, the vault's idle lock, reminders as toasts (desktop.js)
                .initialization_script(DESKTOP_JS)
                .visible(!starts_hidden(std::env::args()))
                // the window shows the app and nothing else: web links open in the system browser
                .on_navigation(move |url| match nav::decide(url) {
                    // the app's own pages only while no erase has the bridge shut (review of PR #38, 2)
                    nav::Nav::Allow => revoke::may_navigate(revoke::wiping(), url.as_str()),
                    nav::Nav::External => {
                        open_outside(&nav_app, url);
                        false
                    }
                    nav::Nav::Block => false,
                })
                // no popups: target=_blank and window.open go to the system browser too
                .on_new_window(move |url, _features| {
                    if nav::decide_new_window(&url) == nav::Nav::External {
                        open_outside(&popup_app, &url);
                    }
                    NewWindowResponse::Deny
                })
                // an erase locked on "Finishing…": a reload of the window shows it again at once (issue #37 item 2)
                .on_page_load(|w, p| {
                    if p.event() == PageLoadEvent::Finished {
                        revoke::page_loaded(&w, p.url());
                    }
                })
                .build()?;
            // closing the window keeps My Digital Wellbeing in the tray; Quit there ends it
            let w = window.clone();
            window.on_window_event(move |e| {
                if let WindowEvent::CloseRequested { api, .. } = e {
                    api.prevent_close();
                    let _ = w.hide();
                }
            });
            // Windows signing out or shutting down: the open session goes to the page first (endsession.rs)
            #[cfg(windows)]
            if let Ok(h) = window.hwnd() {
                endsession::watch(h.0 as _, app.handle().clone());
            }
            // an erase after an unlink from elsewhere that the app's end cut short runs again now (issue #29)
            revoke::resume_pending(app.handle());
            tray::build(app.handle())?;
            // nothing is tracked until the person allows it: asked now when never answered, the autostart launch
            // (hidden in the tray) included (PR #8 follow-up 2)
            tracking::ask_consent_at_start(app.handle());
            tray::refresh(app.handle());
            // the repo's releases, quietly: a newer version only shows on the tray ("Update to …"); phase 5
            update::check(app.handle(), false);            // every 5 s from now on, window shown or not (the tray keeps it running); Quit ends it
            #[cfg(windows)]
            tracking::run_loop(app.handle().clone());
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building My Digital Wellbeing")
        .run(|app, event| match event {
            // Quit: first the tracker's open session ends and the page gets a last take (it nudges, then waits for the
            // ack, at most LAST_TAKE_WAIT, on another thread so the page's take is still answered); then the real exit
            RunEvent::ExitRequested { api, .. } => {
                if !LAST_TAKE.swap(true, Ordering::SeqCst) {
                    api.prevent_exit();
                    tracking::finish(app);
                    let app = app.clone();
                    std::thread::spawn(move || {
                        let started = Instant::now();
                        let until = started + tracking::LAST_TAKE_WAIT;
                        while tracking::waiting(&app) && Instant::now() < until {
                            std::thread::sleep(std::time::Duration::from_millis(50));
                        }
                        // the window check's Quit (lab/wincheck.mjs --lab) reads this line
                        let taken = !tracking::waiting(&app);
                        eprintln!("quit: last take {} after {} ms", if taken { "taken" } else { "not taken" }, started.elapsed().as_millis());
                        // what the page didn't take is kept for the next start (issue #28); taken, the file goes
                        tracking::persist(&app);
                        // an update to install (update.rs): its installer starts now, after the last take
                        if update::run_pending() {
                            app.exit(0);
                        } else {
                            // the installer didn't start (No to Windows' question): this version goes on
                            app.request_restart();
                        }
                    });
                }
            }
            // the temporary copies go (a file still open in its app is left for the next start)
            RunEvent::Exit => {
                if let Some(f) = app.try_state::<files::OpenFiles>() {
                    files::clear(&f.root);
                }
            }
            _ => {}
        });
}

/// Set once Quit has given the page its last take; the exit after that goes through.
static LAST_TAKE: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
mod tests {
    use serde_json::Value;

    fn conf() -> Value {
        serde_json::from_str(include_str!("../tauri.conf.json")).unwrap()
    }

    #[test]
    fn identity() {
        let c = conf();
        assert_eq!(c["identifier"], "com.onelifestack.desktop");
        assert_eq!(c["productName"], "My Digital Wellbeing");
    }

    #[test]
    fn the_installer_hook_cleans_up_the_old_onelifestack_copy_and_nothing_more() {
        let hook = include_str!("../windows/hooks.nsh");
        let lower = hook.to_lowercase();
        assert!(hook.contains("!macro NSIS_HOOK_POSTINSTALL"));
        let old_key = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\OneLifeStack";
        assert!(hook.contains(old_key), "reads the old copy's uninstall entry");
        // what the old uninstaller would do to the person's data, and anything that runs a program or removes a tree
        for (what, needle) in [
            ("a recursive remove", concat!("/", "r")),
            ("running a program", concat!("exec", "wait")),
            ("the app's data folder name", concat!("com.onelifestack", ".desktop")),
            ("the app's data folders", concat!("app", "data")),
        ] {
            assert!(!lower.contains(needle), "the hook must not use {what}");
        }
        // an old copy that is running stays whole: the guard comes before anything is unregistered
        let guard = hook.find("IfErrors").expect("a guard on the deletes");
        let first_key = hook.find("DeleteRegKey").expect("removes the old registration");
        assert!(guard < first_key, "IfErrors comes before the DeleteRegKeys");
        // the new copy gets its shortcut (with the toast id) before the old shortcut goes, and the new folder is never "old"
        let make_start = hook.find(r#"CreateShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk""#).expect("creates the Start menu shortcut");
        let set_id = hook.find(r#"SetLnkAppUserModelId "$SMPROGRAMS\${PRODUCTNAME}.lnk""#).expect("gives it the toast id");
        let del_old = hook.find(r#"Delete "$SMPROGRAMS\OneLifeStack.lnk""#).expect("removes the old shortcut");
        assert!(make_start < set_id && set_id < del_old, "the new shortcut exists before the old one is deleted");
        // both builds' program is onelifestack-desktop.exe: a file can't tell the folders apart (re-review of fix 1)
        assert!(!hook.contains(r#"IfFileExists "$R0\${MAINBINARYNAME}.exe""#), "a guard on the shared exe name would skip every real update");
        // the same folder (trailing backslashes trimmed) skips only the file deletes: shortcuts first, registration after
        let same = hook.find("StrCmp $R0 $R3 ols_old_registration").expect("the same-folder check");
        let first_file = hook.find(r#"Delete "$R0\"#).expect("deletes the old files");
        let registration = hook.find("ols_old_registration:").expect("the registration step");
        assert!(set_id < same && same < first_file && first_file < registration && registration < del_old);
        // the in-app update quits the old app just after starting this installer: a bounded wait
        let wait = hook.find("Sleep 500").expect("waits for the old app to quit");
        assert!(first_file < guard && guard < wait && wait < hook.find(r#"Delete "$R0\uninstall.exe""#).unwrap());
        assert!(guard < del_old);
        // issue #28 I2 (this replaces "after the wait the old copy stays whole"): it gives up to a path that keeps the
        // old files and uninstall entry but removes the old shortcuts and start at login all the same
        let post = hook.split("!macro NSIS_HOOK_POSTINSTALL").nth(1).unwrap().split("!macroend").next().unwrap();
        assert!(post.contains("IntCmp $R1 30 ols_old_give_up 0 ols_old_give_up"), "the wait is bounded");
        let give_up = post.split("ols_old_give_up:").nth(1).expect("the give-up path").split("ols_old_copy_done:").next().unwrap();
        for step in [r#"Delete "$SMPROGRAMS\OneLifeStack.lnk""#, r#"Delete "$DESKTOP\OneLifeStack.lnk""#, r#"DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "OneLifeStack""#] {
            assert!(give_up.contains(step), "giving up still does {step}");
        }
        assert!(!give_up.contains("DeleteRegKey") && !give_up.contains(r#"Delete "$R0"#), "giving up removes no files or entry");
        // the registration path doesn't fall into the give-up path
        let reg = post.split("ols_old_registration:").nth(1).unwrap().split("ols_old_give_up:").next().unwrap();
        assert!(reg.trim_end().ends_with("Goto ols_old_copy_done"));
        // before anything is installed, the old program (another folder) is waited for, then closed through the
        // Restart Manager; asked first unless the setup is passive (the in-app update) or silent; Cancel aborts
        let pre = hook.split("!macro NSIS_HOOK_PREINSTALL").nth(1).expect("a pre-install hook").split("!macroend").next().unwrap();
        let at = |s: &str| pre.find(s).unwrap_or_else(|| panic!("pre-install: {s}"));
        assert!(at("StrCmp $R0 $R3 ols_pre_done") < at(r#"FileOpen $R2 "$R0\onelifestack-desktop.exe" a"#));
        assert!(pre.contains("IntCmp $R1 20 ols_pre_close"), "the wait is bounded (10 s)");
        assert!(at("ols_pre_close:") < at("IfSilent ols_pre_shut") && at("StrCmp $PassiveMode 1 ols_pre_shut") < at("MessageBox MB_OKCANCEL"));
        assert!(at("MessageBox MB_OKCANCEL") < at("Abort ") && at("Abort ") < at("ols_pre_shut:"));
        assert!(at("ols_pre_shut:") < at(r#"!insertmacro RestartManager_ShutdownFile "$R0\onelifestack-desktop.exe""#));
        // Tauri's own check labels itself by line: never inserted a second time in the install section
        assert!(!hook.contains("CheckIfAppIsRunning"));
        for (what, needle) in [("deleting", "Delete"), ("writing to the registry", "WriteReg"), ("unregistering", "DeleteReg"), ("running a program", "Exec")] {
            assert!(!pre.contains(needle), "the pre-install hook must not be {what}");
        }
        assert_eq!(
            conf()["bundle"]["windows"]["nsis"]["installerHooks"],
            "windows/hooks.nsh",
            "the bundle uses the hook"
        );
    }

    #[test]
    fn the_program_is_onelifestack_desktop_exe_as_in_0_1_2() {
        // issue #28 I2: the hook finds the old copy's program by this name. 0.1.2 (e408e48) set no mainBinaryName, so its
        // program was the package's name; this build's must be the same
        assert!(conf().get("mainBinaryName").is_none(), "a mainBinaryName renames the program");
        let cargo = include_str!("../Cargo.toml");
        assert!(cargo.contains("\n[package]\nname = \"onelifestack-desktop\"\n") || cargo.starts_with("[package]\nname = \"onelifestack-desktop\"\n"));
        assert!(include_str!("../windows/hooks.nsh").contains(r#""$R0\onelifestack-desktop.exe""#));
    }

    #[test]
    fn main_window_is_built_in_setup_with_the_classic_background() {
        let w = &conf()["app"]["windows"][0];
        assert_eq!(w["label"], "main");
        assert_eq!(w["create"], false, "setup() builds it, with the /api bridge");
        assert_eq!(w["dragDropEnabled"], false);
        assert_eq!(w["backgroundColor"], "#ffffff");
    }

    #[test]
    fn the_window_may_call_the_apps_own_commands_and_nothing_else() {
        let cap: Value = serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
        assert_eq!(cap["windows"], serde_json::json!(["main"]));
        // issue #28 M4: the app's name now
        let about = cap["description"].as_str().unwrap();
        assert!(about.contains("My Digital Wellbeing") && !about.contains("OneLifeStack"), "{about}");
        // phase 4 added allow-reminder-toast (a reminder as a Windows toast); issue #19 the tracking status and the
        // page's Turn on (which only shows the confirm); plan p1c the browser sign-in; nothing else
        assert_eq!(
            cap["permissions"],
            serde_json::json!([
                "allow-api-fetch",
                "allow-open-file",
                "allow-tracker-take",
                "allow-tracker-settings",
                "allow-tracker-status",
                "allow-tracker-ask-consent",
                "allow-reminder-toast",
                "allow-account-sign-in",
                "allow-tracker-pause",
                "allow-startup-status",
                "allow-startup-set"
            ])
        );
        let build: String = include_str!("../build.rs").split_whitespace().collect();
        assert!(
            build.contains(r#".commands(&["api_fetch","open_file","tracker_take","tracker_settings","tracker_status","tracker_ask_consent","reminder_toast","account_sign_in","tracker_pause","startup_status","startup_set",])"#),
            "the app manifest declares exactly these"
        );
        for p in cap["permissions"].as_array().unwrap() {
            assert!(!p.as_str().unwrap().contains(':'), "a core or plugin permission: {p}");
        }
    }

    #[test]
    fn start_at_login_starts_hidden_in_the_tray() {
        assert!(super::starts_hidden(["app.exe", "--minimized"]));
        assert!(!super::starts_hidden(["app.exe"]));
        assert!(!super::starts_hidden(["--minimized"]), "argv[0] is the program, not a flag");
        // the needles are built with concat! so they never match this test's own text
        for src in [include_str!("lib.rs"), include_str!("tray.rs"), include_str!("bridge.rs"), include_str!("nav.rs")] {
            assert!(!src.contains(concat!(".en", "able()")), "start at login stays off");
        }
        assert!(include_str!("lib.rs").contains(concat!("LaunchAgent, ", "Some(vec![MINIMIZED])")), "autostart registers with --minimized");
    }

    #[test]
    fn the_labs_quit_is_the_trays_quit_and_only_in_debug_builds() {
        assert_eq!(super::lab_quit(&["app.exe", "--lab-quit"]), cfg!(debug_assertions));
        assert!(!super::lab_quit(&["app.exe"]));
        assert!(!super::lab_quit(&["--lab-quit"]), "argv[0] is the program");
        let lib = include_str!("lib.rs");
        assert!(lib.contains("if lab_quit(&args) {\n                tray::quit(app);"));
        assert!(include_str!("tray.rs").contains("Some(Action::Quit) => self::quit(app),"));
    }

    #[test]
    fn quit_and_a_windows_shutdown_give_the_page_a_last_take() {
        // PR #8 follow-up 3: both ends close the open session (tracking::finish) and wait, bounded, for the page
        let lib = include_str!("lib.rs");
        let exit = lib.split("RunEvent::ExitRequested").nth(1).expect("ExitRequested is handled");
        assert!(exit.contains("tracking::finish(app)") && exit.contains("tracking::LAST_TAKE_WAIT"));
        let end = include_str!("endsession.rs");
        for msg in ["WM_QUERYENDSESSION =>", "WM_ENDSESSION if wp != 0 =>"] {
            assert!(end.contains(msg), "{msg}");
        }
        // review: only the real end stops tracking; the ask (cancellable) only flushes
        let ask = end.split("WM_QUERYENDSESSION =>").nth(1).unwrap().split("WM_ENDSESSION").next().unwrap();
        assert!(ask.contains("flush_now(app)") && !ask.contains("finish(app)"));
        let real = end.split("WM_ENDSESSION if wp != 0 =>").nth(1).unwrap();
        assert!(real.contains("crate::tracking::finish(app)") && real.contains("files::clear"));
        assert!(lib.contains("endsession::watch("));
        // issue #28: after the wait, what wasn't taken is kept (both ends), and a sign-in starts the nudges again
        assert!(exit.find("tracking::LAST_TAKE_WAIT").unwrap() < exit.find("tracking::persist(&app)").expect("Quit keeps it"));
        assert!(real.find("LAST_TAKE_WAIT").unwrap() < real.find("crate::tracking::persist(app)").expect("the end of the session keeps it"));
        let change = lib.split("a.on_change(").nth(1).unwrap();
        assert!(change.contains("if on {\n                        account_app.state::<tracking::Tracking>().signed_in();"));
    }

    #[test]
    fn content_policy_keeps_the_page_to_itself() {
        let csp = conf()["app"]["security"]["csp"].as_str().unwrap().to_string();
        assert!(csp.contains("default-src 'self'"));
        assert!(csp.contains("connect-src 'self' ipc: http://ipc.localhost"));
        // sql.js (the device vault) is WebAssembly: 'wasm-unsafe-eval' lets it compile; plain 'unsafe-eval' stays out
        assert!(csp.contains("script-src 'self' 'wasm-unsafe-eval';"));
        assert!(!csp.contains("'unsafe-eval'"));
        assert!(!csp.contains("homelab"), "the server is reached through the bridge, never by the page");
    }

    #[test]
    fn installer_is_nsis_for_all_users_in_program_files_onelifestack() {
        // owner, 14 Dec 2026: C:\Program Files\OneLifeStack\MyDigitalWellbeing by default (so setup asks for admin)
        let b = &conf()["bundle"];
        assert_eq!(b["targets"], serde_json::json!(["nsis"]));
        assert_eq!(b["windows"]["nsis"]["installMode"], "perMachine");
        let hook = include_str!("../windows/hooks.nsh");
        // only Tauri's own default is swapped (a picked, /D= or remembered folder stays), on the folder page and for
        // a silent setup before the files go in
        assert!(hook.contains(r#"StrCmp $INSTDIR "$PROGRAMFILES64\${PRODUCTNAME}" 0 ols_dir_done"#));
        assert!(hook.contains(r#"StrCpy $INSTDIR "$PROGRAMFILES64\OneLifeStack\MyDigitalWellbeing""#));
        assert!(hook.contains("!define MUI_CUSTOMFUNCTION_GUIINIT OlsGuiInit"));
        let pre = hook.split("!macro NSIS_HOOK_PREINSTALL").nth(1).unwrap().split("!macroend").next().unwrap();
        assert!(pre.contains("!insertmacro OLS_DEFAULT_DIR") && pre.contains("SetOutPath $INSTDIR"));
        // the rename (owner, 19 Dec 2026): 0.3.0 registered itself as "My Digital Well Being", for all users, and older
        // builds for one user. Both are looked for by that name, never by the new one, and go after install: files by
        // name, never run, never the data
        assert!(hook.contains("!define OLS_PREVIOUS_NAME \"My Digital Well\u{20}Being\""));
        assert_ne!(conf()["productName"], "My Digital Well\u{20}Being");
        let post = hook.split("!macro NSIS_HOOK_POSTINSTALL").nth(1).unwrap().split("!macroend").next().unwrap();
        assert!(post.trim_end().ends_with("!insertmacro OLS_REMOVE_PREVIOUS_COPY HKLM all\n  !insertmacro OLS_REMOVE_PREVIOUS_COPY HKCU current\n  !insertmacro OLS_KEEP_START_AT_LOGIN"));
        // the folder is settled first: a copy in the same one is Tauri's own check's to close
        let close = pre.find("!insertmacro OLS_CLOSE_PREVIOUS_COPY HKLM").expect("closes the all-users one");
        assert!(pre.find("!insertmacro OLS_DEFAULT_DIR").unwrap() < close && pre.contains("!insertmacro OLS_CLOSE_PREVIOUS_COPY HKCU"));
        let prev = hook.split("!macro OLS_REMOVE_PREVIOUS_COPY").nth(1).unwrap().split("!macroend").next().unwrap();
        let at = |s: &str| prev.find(s).unwrap_or_else(|| panic!("previous copy: {s}"));
        assert!(!prev.contains(r#"Delete "$SMPROGRAMS\${PRODUCTNAME}"#) && !prev.contains(r#"Delete "$DESKTOP\${PRODUCTNAME}"#));
        assert!(at(r#"CreateShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk""#) < at("StrCmp $R0 $R3 ols_prev_registration_${HIVE}"));
        assert!(at("StrCmp $R0 $R3 ols_prev_registration_${HIVE}") < at(r#"Delete "$R0\onelifestack-desktop.exe""#));
        assert!(at("IfErrors 0 ols_prev_exe_gone_${HIVE}") < at("DeleteRegKey"));
        assert!(at("ols_prev_registration_${HIVE}:\n  SetShellVarContext ${CTX}") < at(r#"Delete "$SMPROGRAMS\${OLS_PREVIOUS_NAME}.lnk""#));
        let give_up = prev.split("ols_prev_give_up_${HIVE}:").nth(1).unwrap();
        assert!(!give_up.contains("DeleteRegKey") && !give_up.contains(r#"Delete "$R0"#));
        // the empty OneLifeStack folder goes after uninstall (RMDir without /r only removes an empty one)
        assert!(hook.contains("!macro NSIS_HOOK_POSTUNINSTALL\n  RMDir \"$PROGRAMFILES64\\OneLifeStack\"\n!macroend"));
    }

    #[test]
    fn spa_pin_is_one_full_commit() {
        let pin = include_str!("../../SPA_COMMIT").trim();
        assert_eq!(pin.len(), 40);
        assert!(pin.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }
}
