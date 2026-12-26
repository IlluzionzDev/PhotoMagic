//! The native menu bar, on systems where winit windows can have one. It holds
//! the same commands as the command palette.

use anyhow::Result;
use winit::event_loop::EventLoopProxy;

use crate::Wake;
#[cfg(target_os = "macos")]
use crate::commands::Command;
use crate::commands::Keymap;

/// In the order they appear.
#[cfg(target_os = "macos")]
const MENUS: [&str; 9] =
    ["File", "Edit", "Photo", "Actions", "Retouch", "Rate", "Presets", "View", "Help"];

#[cfg(target_os = "macos")]
pub struct MenuBar {
    _menu: muda::Menu,
    items: Vec<(Command, muda::MenuItem)>,
}

#[cfg(target_os = "macos")]
impl MenuBar {
    pub fn install(proxy: EventLoopProxy<Wake>, keymap: &Keymap) -> Result<Self> {
        use muda::accelerator::{Accelerator, Code, Modifiers};
        use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem as Standard, Submenu};

        let keys = Accelerator::new(Modifiers::META, Code::KeyQ);
        let quit = MenuItem::new("Quit PhotoMagic", true, Some(keys));
        let quit_id = quit.id().clone();
        let menu = Menu::with_items(&[&Submenu::with_items(
            "PhotoMagic",
            true,
            &[
                &Standard::about(None, None),
                &Standard::separator(),
                &Standard::hide(None),
                &Standard::separator(),
                &quit,
            ],
        )?])?;
        let mut items = Vec::new();
        for title in MENUS {
            let submenu = Submenu::new(title, true);
            for command in Command::offered().filter(|c| c.menu() == title) {
                let item = MenuItem::new(command.label(), true, None);
                submenu.append(&item)?;
                items.push((command, item));
            }
            menu.append(&submenu)?;
        }
        menu.init_for_nsapp();
        let commands: Vec<_> = items.iter().map(|(c, item)| (item.id().clone(), *c)).collect();
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
            if event.id == quit_id {
                let _ = proxy.send_event(Wake::Quit);
            } else if let Some((_, command)) = commands.iter().find(|(id, _)| *id == event.id) {
                let _ = proxy.send_event(Wake::Command(*command));
            }
        })));
        let bar = Self { _menu: menu, items };
        bar.show_keys(keymap);
        Ok(bar)
    }

    /// Puts the current shortcuts next to the commands.
    pub fn show_keys(&self, keymap: &Keymap) {
        for (command, item) in &self.items {
            let keys = keymap.keys(*command);
            // A plain letter as a menu shortcut would swallow it while typing,
            // so those are only named.
            let real = keys.iter().find(|k| k.command).and_then(|k| k.written().parse().ok());
            let named = keys.first().filter(|_| real.is_none());
            let _ = item.set_key_accelerator(real);
            item.set_text(match named {
                Some(key) => format!("{}  ({key})", command.label()),
                None => command.label().into(),
            });
        }
    }
}

// Elsewhere everything is reachable from the window and the command palette.
#[cfg(not(target_os = "macos"))]
pub struct MenuBar;

#[cfg(not(target_os = "macos"))]
impl MenuBar {
    pub fn install(_: EventLoopProxy<Wake>, _: &Keymap) -> Result<Self> {
        Ok(Self)
    }

    pub fn show_keys(&self, _: &Keymap) {}
}
