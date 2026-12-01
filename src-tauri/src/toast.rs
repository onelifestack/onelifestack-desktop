//! Reminders as Windows toasts (plan 5 phase 4). The SPA's reminders engine decides what is due and shows its own
//! pop-up in the page, with Done (only when it counts) / Snooze 10 min / Skip; it also creates a browser
//! `Notification`. In this window `desktop.js` stands in for `Notification`: it reads the buttons the page's pop-up has
//! and calls [`reminder_toast`], which shows a Windows toast with the same buttons (it stays on screen until answered,
//! like an alarm clock's reminder, and shows with the window hidden in the tray).
//!
//! A press on the toast goes back to the page ([`action_js`]): `desktop.js` presses the same button on the page's pop-up,
//! so the SPA's own handler records the answer and sync sends it on, exactly as a click in the window would. A click on
//! the toast itself opens the window. Nothing about a reminder is written anywhere here: the toast's words are the
//! page's, and the log names only the toast's number and its buttons.
use serde::Deserialize;
use tauri::{AppHandle, Manager};

/// The page's buttons and what the toast hands back for each: the reminders engine's three answers.
pub const ACTIONS: &[(&str, &str)] = &[("Done", "done"), ("Snooze 10 min", "snoozed"), ("Skip", "skipped")];
/// Longest title and message a toast shows (more is cut).
pub const MAX_TITLE: usize = 120;
pub const MAX_BODY: usize = 400;

/// The answer a toast button stands for, by its label.
pub fn action_for(label: &str) -> Option<&'static str> {
    ACTIONS.iter().find(|(l, _)| *l == label).map(|(_, a)| *a)
}

/// The label of an answer the toast handed back.
pub fn label_for(action: &str) -> Option<&'static str> {
    ACTIONS.iter().find(|(_, a)| *a == action).map(|(l, _)| *l)
}

/// The most toasts in any minute (reminders come a few an hour; more is a page gone wrong, or a script that shouldn't
/// be there).
pub const MAX_PER_MINUTE: usize = 6;

/// Counts the toasts of the last minute.
#[derive(Debug, Default)]
pub struct ToastGate {
    recent: std::collections::VecDeque<std::time::Instant>,
}

impl ToastGate {
    pub fn allow(&mut self, now: std::time::Instant) -> bool {
        while self.recent.front().is_some_and(|t| now.duration_since(*t) >= std::time::Duration::from_secs(60)) {
            self.recent.pop_front();
        }
        if self.recent.len() >= MAX_PER_MINUTE {
            return false;
        }
        self.recent.push_back(now);
        true
    }
}

/// What the page asks for.
#[derive(Debug, Deserialize)]
pub struct ReminderToast {
    /// the page's number for this reminder showing
    pub id: u32,
    pub title: String,
    pub body: String,
    /// labels, as on the page's pop-up
    pub buttons: Vec<String>,
}

fn cut(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// A toast button: its label and the answer it hands back.
pub type Button = (&'static str, &'static str);

/// The toast as shown: words cut to size, and only the engine's own buttons, in the page's order (an unknown label is
/// refused: the page can't put buttons of its own on a toast).
pub fn checked(t: &ReminderToast) -> Result<(String, String, Vec<Button>), String> {
    let mut buttons = Vec::new();
    for b in &t.buttons {
        let (label, action) = ACTIONS.iter().find(|(l, _)| l == b).ok_or_else(|| "not a reminder button".to_string())?;
        if !buttons.iter().any(|(l, _)| l == label) {
            buttons.push((*label, *action));
        }
    }
    // no buttons: a plain toast (a notification that isn't a reminder's, like Focus's timer)
    Ok((cut(&t.title, MAX_TITLE), cut(&t.body, MAX_BODY), buttons))
}

/// The script that hands a toast's answer to the page: `action` is "done", "snoozed", "skipped", or "open" (the toast
/// itself was clicked). Anything else is nothing.
pub fn action_js(id: u32, action: &str) -> Option<String> {
    let label = if action == "open" { "open" } else { label_for(action)? };
    Some(format!("window.__olsToastAction && window.__olsToastAction({id}, {})", serde_json::to_string(label).ok()?))
}

/// A toast was answered (or clicked): to the page. A click on the toast itself also opens the window.
pub fn activated(app: &AppHandle, id: u32, action: Option<&str>) {
    let action = action.unwrap_or("open");
    if action == "open" {
        crate::focus_main(app);
    }
    if let (Some(js), Some(w)) = (action_js(id, action), app.get_webview_window("main")) {
        let _ = w.eval(&js);
    }
}

/// The page shows a reminder: a Windows toast with its buttons.
#[tauri::command]
pub fn reminder_toast(app: AppHandle, toast: ReminderToast) -> Result<(), String> {
    let (title, body, buttons) = checked(&toast)?;
    let id = toast.id;
    let gate = app.state::<std::sync::Mutex<ToastGate>>();
    if !gate.lock().unwrap_or_else(|p| p.into_inner()).allow(std::time::Instant::now()) {
        eprintln!("toast: {id} not shown (more than {MAX_PER_MINUTE} in a minute)");
        return Err("too many toasts".into());
    }
    eprintln!("toast: shown {id} [{}]", buttons.iter().map(|(l, _)| *l).collect::<Vec<_>>().join(", "));
    show(&app, id, &title, &body, &buttons)?;
    // debug builds only (the window check's lab part, nobody at the keyboard): OLS_TOAST_ANSWER=done answers each toast
    // after 8 s through the same path a press takes (8 s: the sync of the reminder's own "fired" is over by then, so a
    // batch after the answer is the answer's)
    #[cfg(debug_assertions)]
    if let Ok(a) = std::env::var("OLS_TOAST_ANSWER") {
        if label_for(&a).is_some() {
            let app = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(8));
                eprintln!("toast: answered {id} {a} (OLS_TOAST_ANSWER)");
                activated(&app, id, Some(&a));
            });
        }
    }
    Ok(())
}

#[cfg(windows)]
fn show(app: &AppHandle, id: u32, title: &str, body: &str, buttons: &[(&str, &str)]) -> Result<(), String> {
    use tauri_winrt_notification::{Scenario, Toast};
    // an installed app has its identifier as its AppUserModelID (its Start menu shortcut); a build that isn't installed
    // (debug, the lab) shows under PowerShell's, or Windows would show nothing
    let app_id = if cfg!(debug_assertions) { Toast::POWERSHELL_APP_ID.to_string() } else { app.config().identifier.clone() };
    let mut t = Toast::new(&app_id).title(title).text1(body);
    // a reminder stays on screen until it is answered (a plain notification goes by itself)
    if !buttons.is_empty() {
        t = t.scenario(Scenario::Reminder);
    }
    for (label, action) in buttons {
        t = t.add_button(label, action);
    }
    let answer = app.clone();
    t.on_activated(move |action| {
        activated(&answer, id, action.as_deref());
        Ok(())
    })
    .show()
    .map_err(|e| format!("the toast was not shown: {e}"))
}

#[cfg(not(windows))]
fn show(_: &AppHandle, _: u32, _: &str, _: &str, _: &[(&str, &str)]) -> Result<(), String> {
    Err("toasts are Windows only for now".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toast(buttons: &[&str]) -> ReminderToast {
        ReminderToast { id: 7, title: "Time for a break".into(), body: "You've been on screens for 50 min.".into(), buttons: buttons.iter().map(|b| b.to_string()).collect() }
    }

    #[test]
    fn a_toast_press_maps_to_the_engines_done_snooze_and_skip() {
        // the toast hands back the engine's own answers (ReminderHost: "done" | "snoozed" | "skipped"), and the page
        // gets the label of the pop-up's button to press for each
        assert_eq!(action_for("Done"), Some("done"));
        assert_eq!(action_for("Snooze 10 min"), Some("snoozed"));
        assert_eq!(action_for("Skip"), Some("skipped"));
        assert_eq!(action_js(7, "done").unwrap(), r#"window.__olsToastAction && window.__olsToastAction(7, "Done")"#);
        assert_eq!(action_js(7, "snoozed").unwrap(), r#"window.__olsToastAction && window.__olsToastAction(7, "Snooze 10 min")"#);
        assert_eq!(action_js(7, "skipped").unwrap(), r#"window.__olsToastAction && window.__olsToastAction(7, "Skip")"#);
        assert_eq!(action_js(7, "open").unwrap(), r#"window.__olsToastAction && window.__olsToastAction(7, "open")"#);
        // anything else a toast could hand back reaches nothing
        for a in ["", "Done", "delete", "done\"); alert(1); (\"", "fired"] {
            assert_eq!(action_js(7, a), None, "{a}");
        }
    }

    #[test]
    fn the_toast_has_the_pages_buttons_and_no_others() {
        let (_, _, b) = checked(&toast(&["Done", "Snooze 10 min", "Skip"])).unwrap();
        assert_eq!(b, vec![("Done", "done"), ("Snooze 10 min", "snoozed"), ("Skip", "skipped")]);
        // no Done when the reminder doesn't count one (markDone false)
        let (_, _, b) = checked(&toast(&["Snooze 10 min", "Skip"])).unwrap();
        assert_eq!(b, vec![("Snooze 10 min", "snoozed"), ("Skip", "skipped")]);
        assert!(checked(&toast(&["Done", "Open this link"])).is_err());
        // a notification that isn't a reminder's: a plain toast
        assert_eq!(checked(&toast(&[])).unwrap().2, vec![]);
    }

    #[test]
    fn a_page_cant_flood_the_screen_with_toasts() {
        // review: at most MAX_PER_MINUTE toasts in any minute, whatever the page asks
        let mut g = ToastGate::default();
        let t0 = std::time::Instant::now();
        let shown = (0..20).filter(|i| g.allow(t0 + std::time::Duration::from_millis(i * 100))).count();
        assert_eq!(shown, MAX_PER_MINUTE);
        assert!(!g.allow(t0 + std::time::Duration::from_secs(59)));
        assert!(g.allow(t0 + std::time::Duration::from_secs(61)), "a minute later, a toast again");
    }

    #[test]
    fn long_words_are_cut() {
        let mut t = toast(&["Skip"]);
        t.title = "x".repeat(500);
        t.body = "y".repeat(5000);
        let (title, body, _) = checked(&t).unwrap();
        assert_eq!(title.chars().count(), MAX_TITLE);
        assert!(title.ends_with('…'));
        assert_eq!(body.chars().count(), MAX_BODY);
    }

    #[test]
    fn the_log_names_no_reminder_words() {
        // nothing about a reminder goes to a file or a log: only the toast's number and its buttons
        let src = include_str!("toast.rs");
        for line in src.lines().filter(|l| l.contains("eprintln!")) {
            assert!(!line.contains("title") && !line.contains("body"), "{line}");
        }
    }
}
