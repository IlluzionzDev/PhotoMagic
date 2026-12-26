//! The native menu bar, on systems where winit windows can have one. It holds
//! the same commands as the command palette.

use anyhow::Result;
use winit::event_loop::EventLoopProxy;

use crate::Wake;
#[cfg(target_os = "macos")]
use crate::commands::Command;
use crate::commands::Keymap;

/// What a menu is made of.
#[cfg(target_os = "macos")]
enum Part {
    One(&'static [Command]),
    /// A menu inside of it.
    More(&'static str, &'static [Command]),
    Line,
}

/// In the order they appear. The first goes into the menu with the name of the app.
#[cfg(target_os = "macos")]
const MENUS: [(&str, &[Part]); 10] = {
    use Command as C;
    use Part::{Line, More, One};
    [
        ("", &[One(&[C::Settings, C::Shortcuts, C::Models])]),
        (
            "File",
            &[
                One(&[C::OpenFolder, C::Import, C::ImportLightroom, C::ImportPresets]),
                Line,
                One(&[C::NewCollection, C::NewSmartCollection, C::NewCollectionSet]),
                Line,
                One(&[C::Export, C::ExportAgain]),
                Line,
                One(&[C::EditIn, C::ChooseEditor]),
                Line,
                One(&[C::ShowInFolder, C::SaveMetadata, C::SmartPreviews]),
            ],
        ),
        (
            "Edit",
            &[
                One(&[C::Undo, C::Redo]),
                Line,
                One(&[C::CopyNow, C::CopySettings, C::PasteSettings, C::PastePrevious]),
                Line,
                One(&[C::Sync, C::AutoSync]),
                Line,
                One(&[C::SelectAll, C::SelectNone, C::SelectPrevious]),
                Line,
                One(&[C::Find, C::Filters, C::Palette]),
            ],
        ),
        (
            "Photo",
            &[
                More(
                    "Go To",
                    &[
                        C::PreviousPhoto,
                        C::NextPhoto,
                        C::FirstPhoto,
                        C::LastPhoto,
                        C::PageUp,
                        C::PageDown,
                    ],
                ),
                Line,
                More("Stars", &[C::Stars0, C::Stars1, C::Stars2, C::Stars3, C::Stars4, C::Stars5]),
                More("Flag", &[C::Pick, C::Unflag, C::Reject]),
                More("Label", &[C::Red, C::Yellow, C::Green, C::Blue, C::Purple]),
                One(&[C::AutoAdvance]),
                Line,
                One(&[C::Keywords, C::Collect]),
                Line,
                One(&[C::VirtualCopy]),
                More(
                    "Stack",
                    &[C::Stack, C::Unstack, C::ToggleStack, C::TopOfStack, C::StackByTime],
                ),
                More("Merge", &[C::MergeHdr, C::MergePanorama]),
                Line,
                One(&[C::RotateLeft, C::RotateRight]),
                Line,
                One(&[C::TakeOut, C::RemovePhotos, C::RemoveRejected]),
            ],
        ),
        (
            "Develop",
            &[
                One(&[C::Crop, C::GuidedUpright, C::PickWhite, C::PickColour, C::PickFocus]),
                Line,
                One(&[C::Heal, C::OtherSource, C::ShowDust]),
                Line,
                One(&[C::Masks]),
                More(
                    "New Mask",
                    &[
                        C::SubjectMask,
                        C::BackgroundMask,
                        C::SkyMask,
                        C::PeopleMask,
                        C::ObjectMask,
                        C::DepthMask,
                        C::BrushMask,
                        C::LinearMask,
                        C::RadialMask,
                        C::LuminanceMask,
                        C::ColourMask,
                    ],
                ),
                More("Brush", &[C::LargerBrush, C::SmallerBrush, C::SofterBrush, C::HarderBrush]),
                One(&[C::InvertMask, C::ShowMask, C::MaskColour, C::Handles, C::DeleteSelected]),
                Line,
                More(
                    "Slider",
                    &[
                        C::NextSlider,
                        C::PreviousSlider,
                        C::Increase,
                        C::Decrease,
                        C::IncreaseMore,
                        C::DecreaseMore,
                        C::ResetSlider,
                    ],
                ),
                Line,
                One(&[C::NewSnapshot, C::Reset]),
            ],
        ),
        (
            "Actions",
            &[
                One(&[C::AutoTone, C::MatchLight, C::Straighten, C::LensFix, C::BlackAndWhite]),
                Line,
                One(&[
                    C::RemoveNoise,
                    C::LiftSubject,
                    C::DeepenSky,
                    C::SoftenBackground,
                    C::AssistCulling,
                ]),
                Line,
                One(&[C::RepeatLast]),
                Line,
                One(&[C::NewWorkflow]),
                More(
                    "Run Workflow",
                    &[C::Workflow1, C::Workflow2, C::Workflow3, C::Workflow4, C::Workflow5],
                ),
            ],
        ),
        (
            "Presets",
            &[
                One(&[C::NewPreset, C::BrowsePresets, C::BrowseProfiles]),
                Line,
                More(
                    "Favourite Preset",
                    &[
                        C::Favourite1,
                        C::Favourite2,
                        C::Favourite3,
                        C::Favourite4,
                        C::Favourite5,
                        C::Favourite6,
                        C::Favourite7,
                        C::Favourite8,
                        C::Favourite9,
                    ],
                ),
            ],
        ),
        (
            "View",
            &[
                One(&[C::Library, C::Loupe, C::CompareTwo, C::Survey, C::Develop]),
                Line,
                One(&[C::Zoom, C::ZoomIn, C::ZoomOut, C::ZoomFit]),
                Line,
                One(&[C::Before, C::SideBySide, C::Reference]),
                Line,
                One(&[C::Clipping, C::SoftProof, C::WithoutHdr, C::PhotoInfo]),
                Line,
                One(&[
                    C::FilterBar,
                    C::Filmstrip,
                    C::ThumbnailMarks,
                    C::LargerThumbnails,
                    C::SmallerThumbnails,
                ]),
                Line,
                More(
                    "Panels",
                    &[
                        C::FolderPanel,
                        C::PresetPanel,
                        C::ActionPanel,
                        C::HistoryPanel,
                        C::Activity,
                        C::LeftPanel,
                        C::RightPanel,
                        C::SidePanels,
                        C::AllPanels,
                    ],
                ),
                More(
                    "Interface",
                    &[
                        C::LargerInterface,
                        C::SmallerInterface,
                        C::Theme,
                        C::WalkControls,
                        C::Timings,
                    ],
                ),
            ],
        ),
        ("Window", &[One(&[C::FullScreen, C::SecondWindow])]),
        (
            "Help",
            &[
                One(&[C::Help, C::Welcome, C::LookForUpdate]),
                Line,
                One(&[C::ReportProblem, C::About]),
            ],
        ),
    ]
};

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
        let about = MenuItem::new(Command::About.label(), true, None);
        let mut items = vec![(Command::About, about.clone())];
        let menu = Menu::new();
        for (title, parts) in MENUS {
            let is_first = title.is_empty();
            let submenu = Submenu::new(if is_first { "PhotoMagic" } else { title }, true);
            if is_first {
                submenu.append_items(&[&about, &Standard::separator()])?;
            }
            for part in parts {
                match part {
                    Part::Line => submenu.append(&Standard::separator())?,
                    Part::One(commands) => fill(&submenu, commands, &mut items)?,
                    Part::More(name, commands) => {
                        let inner = Submenu::new(name, true);
                        fill(&inner, commands, &mut items)?;
                        submenu.append(&inner)?;
                    }
                }
            }
            if is_first {
                submenu.append_items(&[
                    &Standard::separator(),
                    &Standard::hide(None),
                    &Standard::hide_others(None),
                    &Standard::show_all(None),
                    &Standard::separator(),
                    &quit,
                ])?;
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
            // A plain letter as a menu shortcut would swallow it while typing. Those
            // are in the hints and in the list of shortcuts.
            let real = keys.iter().find(|k| k.command).and_then(|k| k.written().parse().ok());
            let _ = item.set_key_accelerator(real);
        }
    }
}

#[cfg(target_os = "macos")]
fn fill(
    menu: &muda::Submenu,
    commands: &[Command],
    items: &mut Vec<(Command, muda::MenuItem)>,
) -> Result<()> {
    for command in Command::offered().filter(|c| commands.contains(c)) {
        let item = muda::MenuItem::new(command.label(), true, None);
        items.push((command, item));
    }
    // In the order of the menu rather than of the list.
    for command in commands {
        if let Some((_, item)) = items.iter().find(|(c, _)| c == command) {
            menu.append(item)?;
        }
    }
    Ok(())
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

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn every_command_is_in_the_menus_once() {
        let parts = MENUS.iter().flat_map(|(_, parts)| parts.iter());
        let commands = parts.flat_map(|part| match part {
            Part::One(commands) | Part::More(_, commands) => commands.iter(),
            Part::Line => [].iter(),
        });
        let mut commands: Vec<Command> = commands.copied().collect();
        commands.sort_by_key(|c| *c as usize);
        assert_eq!(commands, Command::ALL);
    }
}
