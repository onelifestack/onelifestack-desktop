//! Reminders as Windows toasts (plan 5 phase 4). The SPA's reminders engine decides what is due and shows its own
//! pop-up in the page, with Done (only when it counts) / Snooze 10 min / Skip; it also creates a browser
//! `Notification`. In this window `desktop.js` stands in for `Notification`: it finds the page's pop-up, reads its
//! buttons and calls [`reminder_toast`], which shows a Windows toast with the same buttons (it stays on screen until
//! answered, like an alarm clock's reminder, and shows with the window hidden in the tray).
//!
//! A press on the toast goes back to the page ([`action_js`]): `desktop.js` presses the same button on that very pop-up,
//! so the SPA's own handler records the answer and sync sends it on, exactly as a click in the window would. A click on
//! the toast itself opens the window.
//!
//! The toast's words are generic ([`REMINDER_TEXT`]; PR #10 follow-up 3): Windows keeps toasts in its notification
//! database, so no reminder's title or message is ever handed to it (the page doesn't even send them here); the window
//! shows which reminder it is. Each toast carries a tag (its number) in the app's group, so it is taken out of Action
//! Center once it is answered: by a press on it, or in the window (`desktop.js` asks with `gone`; follow-up 1).
use serde::Deserialize;
use tauri::{AppHandle, Manager};

/// The page's buttons and what the toast hands back for each: the reminders engine's three answers.
pub const ACTIONS: &[(&str, &str)] = &[("Done", "done"), ("Snooze 10 min", "snoozed"), ("Skip", "skipped")];
/// All a reminder's toast says (with its buttons).
pub const REMINDER_TEXT: &str = "Reminder from OneLifeStack";
/// All a notification that isn't a reminder's says (Focus's timer, say).
pub const PLAIN_TEXT: &str = "Notification from OneLifeStack";
/// The toasts' group in Action Center (the tag is the toast's number).
pub const GROUP: &str = "ols";

/// The answer a toast button stands for, by its label.
pub fn action_for(label: &str) -> Option<&'static str> {
    ACTIONS.iter().find(|(l, _)| *l == label).map(|(_, a)| *a)
}

/// The label of an answer the toast handed back.
pub fn label_for(action: &str) -> Option<&'static str> {
    ACTIONS.iter().find(|(_, a)| *a == action).map(|(l, _)| *l)
}

/// The most toasts in any minute (reminders come a few an hour; more is a page gone wrong, or a script that shouldn't
/// be there). A toast shown again after a press the page couldn't record (follow-up 2) counts too.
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

/// What the page asks for: show toast `id` with these buttons, or (`gone`) take toast `id` away. No words: a reminder's
/// title and message never leave the page.
#[derive(Debug, Deserialize)]
pub struct ReminderToast {
    /// the page's number for this reminder showing
    pub id: u32,
    /// labels, as on the page's pop-up
    #[serde(default)]
    pub buttons: Vec<String>,
    /// its pop-up is gone (answered in the window): the toast goes from the screen and Action Center
    #[serde(default)]
    pub gone: bool,
}

/// A toast button: its label and the answer it hands back.
pub type Button = (&'static str, &'static str);

/// Only the engine's own buttons, in the page's order (an unknown label is refused: the page can't put buttons of its own
/// on a toast). None: a plain toast (a notification that isn't a reminder's).
pub fn checked(t: &ReminderToast) -> Result<Vec<Button>, String> {
    let mut buttons = Vec::new();
    for b in &t.buttons {
        let (label, action) = ACTIONS.iter().find(|(l, _)| l == b).ok_or_else(|| "not a reminder button".to_string())?;
        if !buttons.iter().any(|(l, _)| l == label) {
            buttons.push((*label, *action));
        }
    }
    Ok(buttons)
}

/// The toast's XML: generic words, and for a reminder its buttons and the "reminder" scenario (it stays until answered).
/// A click on the toast itself hands back "open".
pub fn toast_xml(buttons: &[Button]) -> String {
    let mut x = String::from("<toast launch=\"open\"");
    if !buttons.is_empty() {
        x.push_str(" scenario=\"reminder\"");
    }
    x.push_str("><visual><binding template=\"ToastGeneric\"><text>");
    x.push_str(if buttons.is_empty() { PLAIN_TEXT } else { REMINDER_TEXT });
    x.push_str("</text></binding></visual>");
    if !buttons.is_empty() {
        x.push_str("<actions>");
        for (label, action) in buttons {
            // labels and answers are this file's own constants (checked): nothing to escape
            x.push_str(&format!("<action content=\"{label}\" arguments=\"{action}\" activationType=\"foreground\"/>"));
        }
        x.push_str("</actions>");
    }
    x.push_str("</toast>");
    x
}

/// The script that hands a toast's answer to the page: `action` is "done", "snoozed", "skipped", or "open" (the toast
/// itself was clicked). Anything else is nothing.
pub fn action_js(id: u32, action: &str) -> Option<String> {
    let label = if action == "open" { "open" } else { label_for(action)? };
    Some(format!("window.__olsToastAction && window.__olsToastAction({id}, {})", serde_json::to_string(label).ok()?))
}

/// A toast was answered (or clicked): it leaves Action Center, and the answer goes to the page. A click on the toast
/// itself also opens the window.
pub fn activated(app: &AppHandle, id: u32, action: Option<&str>) {
    let action = action.unwrap_or("open");
    remove(app, id);
    if action == "open" {
        crate::focus_main(app);
    }
    if let (Some(js), Some(w)) = (action_js(id, action), app.get_webview_window("main")) {
        let _ = w.eval(&js);
    }
}

/// The page shows a reminder: a Windows toast with its buttons. Or its pop-up went away: the toast goes.
#[tauri::command]
pub fn reminder_toast(app: AppHandle, toast: ReminderToast) -> Result<(), String> {
    let id = toast.id;
    if toast.gone {
        eprintln!("toast: {id} answered in the window; taken away");
        remove(&app, id);
        return Ok(());
    }
    let buttons = checked(&toast)?;
    let gate = app.state::<std::sync::Mutex<ToastGate>>();
    if !gate.lock().unwrap_or_else(|p| p.into_inner()).allow(std::time::Instant::now()) {
        eprintln!("toast: {id} not shown (more than {MAX_PER_MINUTE} in a minute)");
        return Err("too many toasts".into());
    }
    eprintln!("toast: shown {id} [{}]", buttons.iter().map(|(l, _)| *l).collect::<Vec<_>>().join(", "));
    show(&app, id, &buttons)?;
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

/// An installed app has its identifier as its AppUserModelID (its Start menu shortcut); a build that isn't installed
/// (debug, the lab) shows under PowerShell's, or Windows would show nothing.
#[cfg(windows)]
fn app_id(app: &AppHandle) -> String {
    const POWERSHELL_APP_ID: &str = "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe";
    if cfg!(debug_assertions) {
        POWERSHELL_APP_ID.to_string()
    } else {
        app.config().identifier.clone()
    }
}

#[cfg(windows)]
fn show(app: &AppHandle, id: u32, buttons: &[Button]) -> Result<(), String> {
    use windows::core::{IInspectable, Interface, HSTRING};
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::Foundation::TypedEventHandler;
    use windows::UI::Notifications::{ToastActivatedEventArgs, ToastNotification, ToastNotificationManager};
    let shown = || -> windows::core::Result<()> {
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(toast_xml(buttons)))?;
        let n = ToastNotification::CreateToastNotification(&doc)?;
        n.SetTag(&HSTRING::from(id.to_string()))?;
        n.SetGroup(&HSTRING::from(GROUP))?;
        let answer = app.clone();
        n.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(move |_, args| {
            let args: &Option<IInspectable> = &args;
            let action = args
                .as_ref()
                .and_then(|a| a.cast::<ToastActivatedEventArgs>().ok())
                .and_then(|a| a.Arguments().ok())
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty());
            activated(&answer, id, action.as_deref());
            Ok(())
        }))?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id(app)))?.Show(&n)
    };
    shown().map_err(|e| format!("the toast was not shown: {e}"))
}

/// Takes toast `id` off the screen and out of Action Center (nothing when it is gone already).
#[cfg(windows)]
fn remove(app: &AppHandle, id: u32) {
    use windows::core::HSTRING;
    use windows::UI::Notifications::ToastNotificationManager;
    let r = ToastNotificationManager::History().and_then(|h| {
        h.RemoveGroupedTagWithId(&HSTRING::from(id.to_string()), &HSTRING::from(GROUP), &HSTRING::from(app_id(app)))
    });
    if let Err(e) = r {
        eprintln!("toast: {id} not taken away: {e}");
    }
}

#[cfg(not(windows))]
fn show(_: &AppHandle, _: u32, _: &[Button]) -> Result<(), String> {
    Err("toasts are Windows only for now".into())
}

#[cfg(not(windows))]
fn remove(_: &AppHandle, _: u32) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn toast(buttons: &[&str]) -> ReminderToast {
        ReminderToast { id: 7, buttons: buttons.iter().map(|b| b.to_string()).collect(), gone: false }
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
        assert_eq!(checked(&toast(&["Done", "Snooze 10 min", "Skip"])).unwrap(), vec![("Done", "done"), ("Snooze 10 min", "snoozed"), ("Skip", "skipped")]);
        // no Done when the reminder doesn't count one (markDone false)
        assert_eq!(checked(&toast(&["Snooze 10 min", "Skip"])).unwrap(), vec![("Snooze 10 min", "snoozed"), ("Skip", "skipped")]);
        assert!(checked(&toast(&["Done", "Open this link"])).is_err());
        // a notification that isn't a reminder's: a plain toast
        assert_eq!(checked(&toast(&[])).unwrap(), vec![]);
    }

    #[test]
    fn the_toast_says_only_generic_words() {
        // PR #10 follow-up 3: Windows keeps toasts in its notification database, so no reminder's words go there. The
        // page sends none (a title or message it sent anyway is not even read), and the XML is the generic text plus
        // the engine's buttons
        let t: ReminderToast = serde_json::from_str(r#"{"id":3,"title":"Call the bank","body":"about the loan","buttons":["Done","Skip"]}"#).unwrap();
        let xml = toast_xml(&checked(&t).unwrap());
        assert_eq!(
            xml,
            r#"<toast launch="open" scenario="reminder"><visual><binding template="ToastGeneric"><text>Reminder from OneLifeStack</text></binding></visual><actions><action content="Done" arguments="done" activationType="foreground"/><action content="Skip" arguments="skipped" activationType="foreground"/></actions></toast>"#
        );
        assert!(!xml.contains("bank") && !xml.contains("loan"));
        assert_eq!(toast_xml(&[]), r#"<toast launch="open"><visual><binding template="ToastGeneric"><text>Notification from OneLifeStack</text></binding></visual></toast>"#);
        let js = include_str!("desktop.js");
        let call = js.split("invoke(\"reminder_toast\"").nth(1).unwrap().split(')').next().unwrap();
        assert!(!call.contains("title") && !call.contains("body"), "desktop.js sends reminder words: {call}");
    }

    #[test]
    fn an_answered_toast_leaves_action_center() {
        // PR #10 follow-ups 1 and 3: every toast has a tag (its number) in the app's group; a press takes it away, and
        // so does the page when its pop-up went (answered in the window)
        let src = include_str!("toast.rs");
        let show = src.split("#[cfg(windows)]\nfn show(").nth(1).unwrap();
        assert!(show.contains("SetTag(&HSTRING::from(id.to_string()))") && show.contains("SetGroup(&HSTRING::from(GROUP))"));
        let rm = src.split("#[cfg(windows)]\nfn remove(").nth(1).unwrap();
        assert!(rm.contains("RemoveGroupedTagWithId(&HSTRING::from(id.to_string()), &HSTRING::from(GROUP), &HSTRING::from(app_id(app)))"));
        let act = src.split("pub fn activated(").nth(1).unwrap().split("\n}\n").next().unwrap();
        assert!(act.contains("remove(app, id)"));
        let cmd = src.split("pub fn reminder_toast(").nth(1).unwrap();
        assert!(cmd.find("if toast.gone").unwrap() < cmd.find("allow(").unwrap(), "taking a toast away never counts against the gate");
        let gone: ReminderToast = serde_json::from_str(r#"{"id":9,"gone":true}"#).unwrap();
        assert!(gone.gone && gone.buttons.is_empty());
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
    fn the_log_names_no_reminder_words() {
        // nothing about a reminder goes to a file or a log: only the toast's number and its buttons
        let src = include_str!("toast.rs");
        for line in src.lines().filter(|l| l.contains("eprintln!")) {
            assert!(!line.contains("title") && !line.contains("body"), "{line}");
        }
    }
}
