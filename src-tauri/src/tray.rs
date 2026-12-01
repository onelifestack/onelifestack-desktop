//! The tray icon: Open and Quit. A left click opens too.
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::AppHandle;

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    Quit,
}

pub const ITEMS: &[(&str, &str)] = &[("open", "Open"), ("quit", "Quit")];

pub fn action(id: &str) -> Option<Action> {
    match id {
        "open" => Some(Action::Open),
        "quit" => Some(Action::Quit),
        _ => None,
    }
}

pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let items = ITEMS
        .iter()
        .map(|(id, label)| MenuItem::with_id(app, *id, *label, true, None::<&str>))
        .collect::<tauri::Result<Vec<_>>>()?;
    let refs: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> = items.iter().map(|i| i as _).collect();
    let menu = Menu::with_items(app, &refs)?;
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("OneLifeStack")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match action(e.id().as_ref()) {
            Some(Action::Open) => crate::focus_main(app),
            Some(Action::Quit) => app.exit(0),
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
    fn menu_is_open_then_quit() {
        assert_eq!(ITEMS.iter().map(|(_, l)| *l).collect::<Vec<_>>(), ["Open", "Quit"]);
        assert_eq!(action("open"), Some(Action::Open));
        assert_eq!(action("quit"), Some(Action::Quit));
        assert_eq!(action("other"), None);
    }
}
