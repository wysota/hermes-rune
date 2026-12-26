//! System tray icon, context menu and window-reopen/quit actions.
//!
//! The app runs with [`rune::App::keep_running`] so closing the main window hides it while the
//! tray stays available. Rune reports a primary tray click (including the clicks of a double
//! click) as [`TrayEvent::Activate`]; we restore and focus the window on that event and from the
//! context menu's Open Window item. The tray is created once from the app's first-frame
//! `on_ready` hook and held for the lifetime of the process.

use std::cell::RefCell;
use std::rc::Rc;

use rune::{AppHandle, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};

use crate::state::State;

const TRAY_ID: &str = "hermes-rune";
const OPEN_MENU_ID: &str = "open";
const QUIT_MENU_ID: &str = "quit";
const TRAY_TITLE: &str = "Hermes Rune";
const MENU_OPEN_LABEL: &str = "Open Window";
const MENU_QUIT_LABEL: &str = "Quit Hermes Rune";

/// Keeps the tray icon alive while the main window is hidden.
pub type TrayHolder = Rc<RefCell<Option<Tray>>>;

/// Action selected by a tray event.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TrayCommand {
    Open { activation_token: Option<String> },
    Quit,
}

pub fn tray_holder() -> TrayHolder {
    Rc::new(RefCell::new(None))
}

/// Create the tray once and retain it in `holder`; reopening a recreated native window calls
/// `on_ready` again, which must not add a second tray icon.
pub fn install_once(holder: &TrayHolder, handle: AppHandle<State>) {
    if holder.borrow().is_some() {
        return;
    }
    let spec = TraySpec::new(TRAY_ID, TRAY_TITLE, tray_icon())
        .tooltip(TRAY_TITLE)
        .menu(menu_items());
    match Tray::new(spec, move |event| dispatch_tray_event(&handle, event)) {
        Ok(tray) => *holder.borrow_mut() = Some(tray),
        Err(error) => eprintln!("hermes-rune: system tray unavailable: {error}"),
    }
}

fn menu_items() -> Vec<TrayItem> {
    vec![
        TrayItem::Action {
            id: OPEN_MENU_ID.to_owned(),
            label: MENU_OPEN_LABEL.to_owned(),
            enabled: true,
        },
        TrayItem::Separator,
        TrayItem::Action {
            id: QUIT_MENU_ID.to_owned(),
            label: MENU_QUIT_LABEL.to_owned(),
            enabled: true,
        },
    ]
}

fn command_for_event(event: &TrayEvent) -> Option<TrayCommand> {
    match event {
        TrayEvent::Activate { token } => Some(TrayCommand::Open {
            activation_token: token.clone(),
        }),
        TrayEvent::Menu(id) if id == OPEN_MENU_ID => Some(TrayCommand::Open {
            activation_token: None,
        }),
        TrayEvent::Menu(id) if id == QUIT_MENU_ID => Some(TrayCommand::Quit),
        _ => None,
    }
}

fn dispatch_tray_event(handle: &AppHandle<State>, event: TrayEvent) {
    match command_for_event(&event) {
        Some(TrayCommand::Open {
            activation_token: Some(token),
        }) => handle.activate(token),
        Some(TrayCommand::Open {
            activation_token: None,
        }) => handle.open(),
        Some(TrayCommand::Quit) => handle.quit(),
        None => {}
    }
}

const TRAY_ICON_1X_PNG: &[u8] = include_bytes!("../assets/icons/tray-22.png");
const TRAY_ICON_2X_PNG: &[u8] = include_bytes!("../assets/icons/tray-44.png");

fn tray_icon() -> TrayIcon {
    let icon_1x = TrayIcon::from_png(TRAY_ICON_1X_PNG).expect("embedded tray icon 22px decodes");
    let icon_2x = TrayIcon::from_png(TRAY_ICON_2X_PNG).expect("embedded tray icon 44px decodes");
    icon_1x.with_representation(icon_2x).point_size(22.0, 22.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_contains_the_embedded_1x_and_2x_bitmaps() {
        let icon = tray_icon();
        assert_eq!((icon.width, icon.height), (22, 22));
        assert_eq!(icon.rgba.len(), 22 * 22 * 4);
        assert_eq!(icon.variants.len(), 1);
        assert_eq!((icon.variants[0].width, icon.variants[0].height), (44, 44));
        assert_eq!(icon.variants[0].rgba.len(), 44 * 44 * 4);
        let expected_1x = TrayIcon::from_png(TRAY_ICON_1X_PNG).unwrap();
        let expected_2x = TrayIcon::from_png(TRAY_ICON_2X_PNG).unwrap();
        assert_eq!(icon.rgba, expected_1x.rgba);
        assert_eq!(icon.variants[0].rgba, expected_2x.rgba);
        // The simplified mark is a full-bleed dark tile with opaque gold artwork.
        let pixels = icon.rgba.as_chunks::<4>().0;
        assert!(pixels.iter().all(|px| px[3] == 255));
        assert!(
            pixels
                .iter()
                .any(|px| px[0] > 180 && px[1] > 120 && px[2] < 130)
        );
    }

    #[test]
    fn tray_menu_has_open_and_quit_actions() {
        let menu = menu_items();
        assert_eq!(
            menu,
            vec![
                TrayItem::Action {
                    id: "open".to_owned(),
                    label: "Open Window".to_owned(),
                    enabled: true,
                },
                TrayItem::Separator,
                TrayItem::Action {
                    id: "quit".to_owned(),
                    label: "Quit Hermes Rune".to_owned(),
                    enabled: true,
                },
            ]
        );
    }

    #[test]
    fn tray_activation_and_menu_items_map_to_open_and_quit() {
        assert_eq!(
            command_for_event(&TrayEvent::Activate { token: None }),
            Some(TrayCommand::Open {
                activation_token: None,
            })
        );
        assert_eq!(
            command_for_event(&TrayEvent::Activate {
                token: Some("wayland-token".to_owned()),
            }),
            Some(TrayCommand::Open {
                activation_token: Some("wayland-token".to_owned()),
            })
        );
        // A double click delivers two primary activations; both reopen/focus the window.
        let clicks = [
            TrayEvent::Activate { token: None },
            TrayEvent::Activate { token: None },
        ];
        assert!(clicks.iter().all(|event| {
            command_for_event(event)
                .is_some_and(|command| matches!(command, TrayCommand::Open { .. }))
        }));
        assert_eq!(
            command_for_event(&TrayEvent::Menu("open".to_owned())),
            Some(TrayCommand::Open {
                activation_token: None,
            })
        );
        assert_eq!(
            command_for_event(&TrayEvent::Menu("quit".to_owned())),
            Some(TrayCommand::Quit)
        );
        assert_eq!(
            command_for_event(&TrayEvent::Menu("other".to_owned())),
            None
        );
        assert_eq!(command_for_event(&TrayEvent::MenuOpened), None);
        assert_eq!(command_for_event(&TrayEvent::HostChanged(true)), None);
    }
}
