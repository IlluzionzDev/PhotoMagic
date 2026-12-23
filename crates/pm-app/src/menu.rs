//! The native menu bar, on systems where winit windows can have one. Every item
//! stands for a keyboard shortcut, so menus and keys always do the same.

use anyhow::Result;
use winit::event_loop::EventLoopProxy;

use crate::Wake;

/// A key press that a menu item stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub key: &'static str,
    pub command: bool,
    pub shift: bool,
    pub alt: bool,
}

#[cfg(target_os = "macos")]
pub struct MenuBar(#[allow(dead_code)] muda::Menu);

#[cfg(target_os = "macos")]
pub fn install(proxy: EventLoopProxy<Wake>) -> Result<MenuBar> {
    use muda::accelerator::{Accelerator, Code, Modifiers};
    use muda::{IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem as Standard, Submenu};

    let mut shortcuts = Vec::new();
    // `keys` is the shortcut as our own key handler sees it: any of ^ (command),
    // + (shift) and ~ (option), then the key.
    let mut item = |label: &str, keys: &'static str| {
        let key = keys.trim_start_matches(['^', '+', '~']);
        let modifiers = &keys[..keys.len() - key.len()];
        let has = |c| modifiers.contains(c);
        let shortcut = Shortcut { key, command: has('^'), shift: has('+'), alt: has('~') };
        let code = match key {
            "o" => Code::KeyO,
            "e" => Code::KeyE,
            "z" => Code::KeyZ,
            "r" => Code::KeyR,
            "[" => Code::BracketLeft,
            "]" => Code::BracketRight,
            "=" => Code::Equal,
            "-" => Code::Minus,
            _ => Code::Digit0,
        };
        let mut held = Modifiers::META;
        held.set(Modifiers::SHIFT, shortcut.shift);
        held.set(Modifiers::ALT, shortcut.alt);
        // A plain letter as a menu shortcut would swallow it while typing, so
        // those are named in the label instead.
        let accelerator = shortcut.command.then(|| Accelerator::new(held, code));
        let label = if shortcut.command {
            label.into()
        } else {
            format!("{label}  ({})", key.to_uppercase())
        };
        let item = MenuItem::new(label, true, accelerator);
        shortcuts.push((item.id().clone(), shortcut));
        item
    };

    let quit =
        MenuItem::new("Quit PhotoMagic", true, Some(Accelerator::new(Modifiers::META, Code::KeyQ)));
    let quit_id = quit.id().clone();
    let submenu = |title: &str, items: &[&MenuItem]| {
        let items: Vec<&dyn IsMenuItem> = items.iter().map(|i| *i as &dyn IsMenuItem).collect();
        Submenu::with_items(title, true, &items)
    };
    let menu = Menu::with_items(&[
        &Submenu::with_items(
            "PhotoMagic",
            true,
            &[
                &Standard::about(None, None),
                &Standard::separator(),
                &Standard::hide(None),
                &Standard::separator(),
                &quit,
            ],
        )?,
        &submenu(
            "File",
            &[
                &item("Open Folder…", "^o"),
                &item("Export…", "^+e"),
                &item("Export with Last Settings", "^+~e"),
            ],
        )?,
        &submenu("Edit", &[&item("Undo", "^z"), &item("Redo", "^+z")])?,
        &submenu(
            "Photo",
            &[
                &item("Crop and Straighten", "r"),
                &item("Pick White Balance", "w"),
                &item("Rotate Left", "^["),
                &item("Rotate Right", "^]"),
                &item("Reset All Edits", "^+r"),
            ],
        )?,
        &submenu(
            "View",
            &[
                &item("Library", "g"),
                &item("Develop", "d"),
                &item("Zoom In", "^="),
                &item("Zoom Out", "^-"),
                &item("Fit in Window", "^0"),
                &item("Show Clipping", "j"),
            ],
        )?,
    ])?;
    menu.init_for_nsapp();
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
        if event.id == quit_id {
            let _ = proxy.send_event(Wake::Quit);
        } else if let Some((_, shortcut)) = shortcuts.iter().find(|(id, _)| *id == event.id) {
            let _ = proxy.send_event(Wake::Menu(*shortcut));
        }
    })));
    Ok(MenuBar(menu))
}

#[cfg(not(target_os = "macos"))]
pub struct MenuBar;

// The same actions are reachable from the window itself.
#[cfg(not(target_os = "macos"))]
pub fn install(_: EventLoopProxy<Wake>) -> Result<MenuBar> {
    Ok(MenuBar)
}
