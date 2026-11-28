use anyhow::Result;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

pub enum TrayEvent {
    ShowWindow,
    PauseAll,
    ResumeAll,
    Quit,
}

pub struct SystemTrayManager {
    pub _tray: Option<TrayIcon>,
    pub show_id: MenuId,
    pub pause_id: MenuId,
    pub resume_id: MenuId,
    pub quit_id: MenuId,
}

impl SystemTrayManager {
    pub fn init() -> Result<Self> {
        let menu = Menu::new();
        let show_item = MenuItem::new("Show", true, None);
        let pause_item = MenuItem::new("Pause All", true, None);
        let resume_item = MenuItem::new("Resume All", true, None);
        let quit_item = MenuItem::new("Exit", true, None);

        let show_id = show_item.id().clone();
        let pause_id = pause_item.id().clone();
        let resume_id = resume_item.id().clone();
        let quit_id = quit_item.id().clone();

        let _ = menu.append(&show_item);
        let _ = menu.append(&pause_item);
        let _ = menu.append(&resume_item);
        let _ = menu.append(&quit_item);

        let icon = build_default_icon()?;
        let tray = TrayIconBuilder::new()
            .with_tooltip("IDM Native Download Manager")
            .with_menu(Box::new(menu))
            .with_icon(icon)
            .build()
            .ok();

        Ok(Self {
            _tray: tray,
            show_id,
            pause_id,
            resume_id,
            quit_id,
        })
    }

    pub fn poll_event(&self) -> Option<TrayEvent> {
        if let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == self.show_id {
                return Some(TrayEvent::ShowWindow);
            } else if ev.id == self.pause_id {
                return Some(TrayEvent::PauseAll);
            } else if ev.id == self.resume_id {
                return Some(TrayEvent::ResumeAll);
            } else if ev.id == self.quit_id {
                return Some(TrayEvent::Quit);
            }
        }
        while let Ok(tray_ev) = TrayIconEvent::receiver().try_recv() {
            if matches!(tray_ev, TrayIconEvent::Click { .. }) {
                return Some(TrayEvent::ShowWindow);
            }
        }
        None
    }
}

fn build_default_icon() -> Result<Icon> {
    let mut rgba = Vec::with_capacity(16 * 16 * 4);
    for _ in 0..(16 * 16) {
        rgba.extend_from_slice(&[37, 99, 235, 255]);
    }
    Ok(Icon::from_rgba(rgba, 16, 16)?)
}
