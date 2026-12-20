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

fn tray_icon() -> TrayIcon {
    TrayIcon::rgba(22, 22, render_icon_rgba(22))
        .with_rgba(44, 44, render_icon_rgba(44))
        .point_size(22.0, 22.0)
}

/// Draws a small Hermes badge: amber disc with a dark H, supersampled for clean small-size edges.
fn render_icon_rgba(size: u32) -> Vec<u8> {
    const AMBER: [u8; 3] = [0xFF, 0xBF, 0x00];
    const INK: [u8; 3] = [0x1B, 0x15, 0x00];
    const SAMPLES: u32 = 4;
    let dim = size as f32;
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let mut rgb = [0.0f32; 3];
            let mut covered = 0u32;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let fx = (x as f32 + (sx as f32 + 0.5) / SAMPLES as f32) / dim;
                    let fy = (y as f32 + (sy as f32 + 0.5) / SAMPLES as f32) / dim;
                    if !inside_badge(fx, fy) {
                        continue;
                    }
                    let color = if inside_h(fx, fy) { INK } else { AMBER };
                    for (channel, value) in rgb.iter_mut().zip(color) {
                        *channel += f32::from(value);
                    }
                    covered += 1;
                }
            }
            if covered == 0 {
                continue;
            }
            let index = ((y * size + x) * 4) as usize;
            let samples = (SAMPLES * SAMPLES) as f32;
            for (offset, channel) in rgb.iter().enumerate() {
                pixels[index + offset] = (channel / covered as f32).round() as u8;
            }
            pixels[index + 3] = (covered as f32 / samples * 255.0).round() as u8;
        }
    }
    pixels
}

fn inside_badge(x: f32, y: f32) -> bool {
    let dx = x - 0.5;
    let dy = y - 0.5;
    dx * dx + dy * dy <= 0.47 * 0.47
}

fn inside_h(x: f32, y: f32) -> bool {
    let left = (0.30..=0.39).contains(&x) && (0.24..=0.76).contains(&y);
    let right = (0.61..=0.70).contains(&x) && (0.24..=0.76).contains(&y);
    let crossbar = (0.36..=0.64).contains(&x) && (0.455..=0.545).contains(&y);
    left || right || crossbar
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_contains_1x_and_2x_rgba_bitmaps() {
        let icon = tray_icon();
        assert_eq!((icon.width, icon.height), (22, 22));
        assert_eq!(icon.rgba.len(), 22 * 22 * 4);
        assert_eq!(icon.variants.len(), 1);
        assert_eq!((icon.variants[0].width, icon.variants[0].height), (44, 44));
        assert_eq!(icon.variants[0].rgba.len(), 44 * 44 * 4);
        // Transparent corners, opaque amber centre (dark H covers the exact middle, so sample a
        // pixel inside the disc just outside the crossbar).
        assert_eq!(&icon.rgba[0..4], &[0, 0, 0, 0]);
        let sample = ((5 * 22 + 4) * 4) as usize;
        assert_eq!(&icon.rgba[sample..sample + 4], &[0xFF, 0xBF, 0x00, 0xFF]);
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
