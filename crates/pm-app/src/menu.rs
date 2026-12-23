//! The native menu bar, on systems where winit windows can have one.

use anyhow::Result;
use winit::event_loop::EventLoopProxy;

use crate::Wake;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Open,
    Library,
    Develop,
    Reset,
}

#[cfg(target_os = "macos")]
pub struct MenuBar(#[allow(dead_code)] muda::Menu);

#[cfg(target_os = "macos")]
pub fn install(proxy: EventLoopProxy<Wake>) -> Result<MenuBar> {
    use muda::accelerator::{Accelerator, Code, Modifiers};
    use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem as Standard, Submenu};

    let command = |code| Some(Accelerator::new(Modifiers::META, code));
    let open = MenuItem::new("Open Folder…", true, command(Code::KeyO));
    let library = MenuItem::new("Library", true, None);
    let develop = MenuItem::new("Develop", true, None);
    let reset = MenuItem::new(
        "Reset Adjustments",
        true,
        Some(Accelerator::new(Modifiers::META | Modifiers::SHIFT, Code::KeyR)),
    );
    let commands = [
        (open.id().clone(), Command::Open),
        (library.id().clone(), Command::Library),
        (develop.id().clone(), Command::Develop),
        (reset.id().clone(), Command::Reset),
    ];

    let menu = Menu::with_items(&[
        &Submenu::with_items(
            "PhotoMagic",
            true,
            &[
                &Standard::about(None, None),
                &Standard::separator(),
                &Standard::hide(None),
                &Standard::separator(),
                &Standard::quit(None),
            ],
        )?,
        &Submenu::with_items("File", true, &[&open])?,
        &Submenu::with_items("Photo", true, &[&reset])?,
        &Submenu::with_items("View", true, &[&library, &develop])?,
    ])?;
    menu.init_for_nsapp();
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
        if let Some((_, command)) = commands.iter().find(|(id, _)| *id == event.id) {
            let _ = proxy.send_event(Wake::Menu(*command));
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
