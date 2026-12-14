//! The tray icon: today's total (a line, not a button), "Pause tracking for 1 hour" / "Resume tracking", "Apps to
//! ignore…", "Check for updates…" (it says "Update to <version>…" once a check found one), "About My Digital Well Being…" (the
//! version and "Unsigned preview build"), Open and Quit, then "Part of OneLifeStack" (a line). A left click opens too. The tracker's loop keeps the first two
//! current (`show_state`).
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    Quit,
    /// pause for an hour, or resume when paused
    PauseOrResume,
    IgnoreApps,
    /// check for updates, or offer the one a check found
    Update,
    About,
}

pub const PAUSE: &str = "Pause tracking for 1 hour";
pub const RESUME: &str = "Resume tracking";
/// While the person hasn't allowed tracking: asks again (the notice, Allow / Not now).
pub const TURN_ON: &str = "Turn on tracking…";
pub const IGNORE: &str = "Apps to ignore…";
pub const CHECK: &str = "Check for updates…";
pub const ABOUT: &str = "About My Digital Well Being…";
/// The last line (owner, 14 Dec 2026): the app is part of the OneLifeStack platform. Not clickable.
pub const PLATFORM: &str = "Part of OneLifeStack";
/// One hour, in ms.
pub const PAUSE_MS: i64 = 3_600_000;

/// The menu, top to bottom (id, label); "today" is not clickable.
pub const ITEMS: &[(&str, &str)] = &[
    ("today", "Today: 0 min"),
    ("pause", PAUSE),
    ("ignore", IGNORE),
    ("update", CHECK),
    ("about", ABOUT),
    ("open", "Open"),
    ("quit", "Quit"),
    ("platform", PLATFORM),
];

pub fn action(id: &str) -> Option<Action> {
    match id {
        "open" => Some(Action::Open),
        "quit" => Some(Action::Quit),
        "pause" => Some(Action::PauseOrResume),
        "ignore" => Some(Action::IgnoreApps),
        "update" => Some(Action::Update),
        "about" => Some(Action::About),
        _ => None,
    }
}

/// The update item's words: check, or the version a check found.
pub fn update_label(found: Option<&str>) -> String {
    match found {
        Some(v) => format!("Update to {v}…"),
        None => CHECK.to_string(),
    }
}

/// The items whose words change.
pub struct TrayItems {
    today: MenuItem<Wry>,
    pause: MenuItem<Wry>,
    update: MenuItem<Wry>,
}

/// The update item after a check.
pub fn show_update(app: &AppHandle, found: Option<&str>) {
    if let Some(items) = app.try_state::<TrayItems>() {
        let _ = items.update.set_text(update_label(found));
    }
}

/// The update item: offer the update a check found, else check now (the answer is shown).
fn update(app: &AppHandle) {
    let found = app.state::<crate::update::Found>().0.lock().unwrap_or_else(|p| p.into_inner()).clone();
    match found {
        Some(u) => crate::update::offer(app, u),
        None => crate::update::check(app, true),
    }
}

/// The pause item's words: off until allowed, then pause or resume.
pub fn pause_label(allowed: bool, paused: bool) -> &'static str {
    match (allowed, paused) {
        (false, _) => TURN_ON,
        (true, true) => RESUME,
        (true, false) => PAUSE,
    }
}

/// Today's total and whether tracking is on or paused, on the menu and the tooltip.
pub fn show_state(app: &AppHandle, today: &str, paused: bool, allowed: bool) {
    if let Some(items) = app.try_state::<TrayItems>() {
        let _ = items.today.set_text(today);
        let _ = items.pause.set_text(pause_label(allowed, paused));
    }
    if let Some(tray) = app.tray_by_id("main") {
        let tip = match (allowed, paused) {
            (false, _) => "My Digital Well Being · tracking is off".to_string(),
            (true, true) => format!("My Digital Well Being · {today} · paused"),
            (true, false) => format!("My Digital Well Being · {today}"),
        };
        let _ = tray.set_tooltip(Some(tip));
    }
}

/// The menu and tooltip as they are now (after an answer to the consent confirm).
pub fn refresh(app: &AppHandle) {
    let (now, offset) = crate::tracking::now_and_offset();
    let state = app.state::<crate::tracking::Tracking>();
    let allowed = state.consent() == crate::tracking::Consent::Allowed;
    let (label, paused) = {
        let t = state.lock();
        (crate::tracker::today_label(t.today_ms(now, offset)), t.is_paused(now))
    };
    show_state(app, &label, paused, allowed);
}

fn pause_or_resume(app: &AppHandle) {
    let (now, offset) = crate::tracking::now_and_offset();
    let state = app.state::<crate::tracking::Tracking>();
    // not allowed yet: the item asks instead
    if state.consent() != crate::tracking::Consent::Allowed {
        crate::tracking::ask_consent(app);
        return;
    }
    // kept across a restart (PR #8 follow-up 12)
    if state.lock().is_paused(now) {
        state.resume();
    } else {
        state.pause_until(now, now + PAUSE_MS, offset);
    }
    refresh(app);
    // the page shows the pause at once (issue #19)
    crate::tracking::tell_page(app);
}

/// Quit: the whole app ends (lib.rs gives the page its last take first), so the page's sync, presence and reminders
/// stop with it, and the tracker's loop.
pub fn quit(app: &AppHandle) {
    app.exit(0);
}

/// The window, with the "Apps to ignore" panel open (bridge.js draws it).
fn ignore_apps(app: &AppHandle) {
    crate::focus_main(app);
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.eval("window.dispatchEvent(new Event('ols-ignore-apps'))");
    }
}

pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let today = MenuItem::with_id(app, "today", ITEMS[0].1, false, None::<&str>)?;
    let pause = MenuItem::with_id(app, "pause", PAUSE, true, None::<&str>)?;
    let ignore = MenuItem::with_id(app, "ignore", IGNORE, true, None::<&str>)?;
    let update = MenuItem::with_id(app, "update", CHECK, true, None::<&str>)?;
    let about = MenuItem::with_id(app, "about", ABOUT, true, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", "Open", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let line = PredefinedMenuItem::separator(app)?;
    let line2 = PredefinedMenuItem::separator(app)?;
    let line3 = PredefinedMenuItem::separator(app)?;
    let line4 = PredefinedMenuItem::separator(app)?;
    let platform = MenuItem::with_id(app, "platform", PLATFORM, false, None::<&str>)?;
    let menu = Menu::with_items(app, &[&today, &line, &pause, &ignore, &line2, &update, &about, &line3, &open, &quit, &line4, &platform])?;
    app.manage(TrayItems { today, pause, update });
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("My Digital Well Being")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match action(e.id().as_ref()) {
            Some(Action::Open) => crate::focus_main(app),
            Some(Action::Quit) => self::quit(app),
            Some(Action::PauseOrResume) => pause_or_resume(app),
            Some(Action::IgnoreApps) => ignore_apps(app),
            Some(Action::Update) => self::update(app),
            Some(Action::About) => crate::update::about(app),
            None => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                crate::focus_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_is_today_pause_ignore_update_about_open_quit() {
        assert_eq!(
            ITEMS.iter().map(|(_, l)| *l).collect::<Vec<_>>(),
            ["Today: 0 min", "Pause tracking for 1 hour", "Apps to ignore…", "Check for updates…", "About My Digital Well Being…", "Open", "Quit", "Part of OneLifeStack"]
        );
        // phase 5: the update check and About (version, "Unsigned preview build")
        assert_eq!(action("update"), Some(Action::Update));
        assert_eq!(action("about"), Some(Action::About));
        assert_eq!(update_label(None), "Check for updates…");
        assert_eq!(update_label(Some("0.2.0")), "Update to 0.2.0…");
        assert_eq!(action("open"), Some(Action::Open));
        assert_eq!(action("quit"), Some(Action::Quit));
        assert_eq!(action("pause"), Some(Action::PauseOrResume));
        assert_eq!(action("ignore"), Some(Action::IgnoreApps));
        assert_eq!(action("today"), None, "today's total is a line, not a button");
        assert_eq!(action("platform"), None, "the platform line is not a button");
        assert_eq!(action("other"), None);
        assert_eq!(PAUSE_MS, 60 * 60 * 1000);
        assert_eq!(RESUME, "Resume tracking");
        // PR #8 follow-up 2: until tracking is allowed, the item asks for it
        assert_eq!(pause_label(false, false), "Turn on tracking…");
        assert_eq!(pause_label(false, true), "Turn on tracking…");
        assert_eq!(pause_label(true, true), RESUME);
        assert_eq!(pause_label(true, false), PAUSE);
    }

    #[test]
    fn pausing_from_the_tray_records_nothing_for_an_hour() {
        // the tray's pause is the tracker's pause with an hour on it
        use crate::tracker::{App, Sample, Tracker};
        let mut t = Tracker::new();
        let s = 1_796_083_200_000;
        t.sample(&Sample { at: s, app: Some(App::new("a.exe", "A")), idle_ms: 0 }, 0);
        t.pause(s + 60_000, s + 60_000 + PAUSE_MS, 0);
        t.sample(&Sample { at: s + 120_000, app: Some(App::new("a.exe", "A")), idle_ms: 0 }, 0);
        assert!(t.is_paused(s + PAUSE_MS));
        assert!(!t.is_paused(s + 60_000 + PAUSE_MS));
    }
}
