use std::sync::mpsc::{self, Receiver};

use eframe::egui;
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};

pub enum TrayAction {
    Show,
    Quit,
}

pub struct Tray {
    events: Receiver<TrayAction>,
    _icon: TrayIcon,
}

impl Tray {
    pub fn new(ctx: egui::Context) -> Result<Self, Box<dyn std::error::Error>> {
        let menu = Menu::new();
        let show = MenuItem::new(super::tr("Open Club Voice"), true, None);
        let quit = MenuItem::new(super::tr("Quit Club Voice"), true, None);
        menu.append_items(&[&show, &quit])?;
        let icon = TrayIconBuilder::new()
            .with_tooltip("Club Voice")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_icon(application_icon()?)
            .build()?;
        let (send, events) = mpsc::channel();
        let send_menu = send.clone();
        let ctx_menu = ctx.clone();
        let (show_id, quit_id) = (show.id().clone(), quit.id().clone());
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let action = if event.id == show_id {
                TrayAction::Show
            } else if event.id == quit_id {
                TrayAction::Quit
            } else {
                return;
            };
            if send_menu.send(action).is_ok() {
                ctx_menu.request_repaint();
            }
        }));
        let id = icon.id().clone();
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if matches!(event, TrayIconEvent::Click {
                id: ref event_id,
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } if *event_id == id)
                && send.send(TrayAction::Show).is_ok()
            {
                ctx.request_repaint();
            }
        }));
        Ok(Self {
            events,
            _icon: icon,
        })
    }

    pub fn next_action(&self) -> Option<TrayAction> {
        self.events.try_recv().ok()
    }
}

fn application_icon() -> Result<Icon, tray_icon::BadIcon> {
    let size = 32;
    let mut image = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let rounded_background = (3..=28).contains(&x)
                && (3..=28).contains(&y)
                && ((5..=26).contains(&x) || (5..=26).contains(&y));
            let bar = [(8, 6), (13, 11), (18, 8), (23, 4)]
                .into_iter()
                .any(|(start, height)| {
                    (start..start + 2).contains(&x) && (16 - height..16 + height).contains(&y)
                });
            let color = if bar {
                [219, 255, 242, 255]
            } else if rounded_background {
                [34, 96, 80, 255]
            } else {
                [0, 0, 0, 0]
            };
            image.extend_from_slice(&color);
        }
    }
    Icon::from_rgba(image, size as u32, size as u32)
}
