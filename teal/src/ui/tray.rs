//! The icon in the notification area, which keeps Teal reachable while its window is closed.

use super::icon;
use anyhow::Result;
use eframe::egui::Context;
use std::sync::{Arc, mpsc};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

pub enum TrayAction {
    Open,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    pub actions: mpsc::Receiver<TrayAction>,
    text: String,
}

impl Tray {
    /// Must be called on the window's thread.
    pub fn new(ctx: &Context) -> Result<Self> {
        let open = MenuItem::new("Open Teal", true, None);
        let quit = MenuItem::new("Quit Teal", true, None);
        let menu = Menu::with_items(&[&open, &PredefinedMenuItem::separator(), &quit])?;
        let (tx, actions) = mpsc::channel();

        let (quit_id, menu_tx, menu_ctx) = (quit.id().clone(), tx.clone(), ctx.clone());
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            let _ = menu_tx.send(if e.id == quit_id {
                TrayAction::Quit
            } else {
                TrayAction::Open
            });
            menu_ctx.request_repaint();
        })));
        let ctx = ctx.clone();
        TrayIconEvent::set_event_handler(Some(move |e| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
            {
                let _ = tx.send(TrayAction::Open);
                ctx.request_repaint();
            }
        }));

        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("Teal")
            .with_icon(Icon::from_rgba(icon::rgba(32), 32, 32)?)
            .build()?;
        Ok(Self {
            icon,
            actions,
            text: "Teal".into(),
        })
    }

    pub fn set_text(&mut self, text: String) {
        if text != self.text {
            let _ = self.icon.set_tooltip(Some(&text));
            self.text = text;
        }
    }
}
