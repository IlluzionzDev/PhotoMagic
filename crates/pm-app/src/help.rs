//! The help inside the app, from `help.md`. It names shortcuts as they are set. Also
//! the welcome for new users, and what PhotoMagic is made of.

use std::cell::RefCell;
use std::rc::Rc;

use slint::ComponentHandle;

use crate::commands::{Command, Keymap};
use crate::model::{Action, Dialog, Model};
use crate::panels::{model_of, names};
use crate::updates::HOME;
use crate::{folders, ui};

const TEXT: &str = include_str!("../help.md");

#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Text(String),
    Point(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Topic {
    pub title: String,
    pub lines: Vec<Line>,
}

pub fn topics(keymap: &Keymap) -> Vec<Topic> {
    let topic = |text: &str| {
        let (title, rest) = text.split_once('\n').unwrap_or((text, ""));
        let lines = rest.lines().map(str::trim).filter(|l| !l.is_empty());
        let lines = lines.map(|line| match line.strip_prefix("- ") {
            Some(point) => Line::Point(filled(point, keymap)),
            None => Line::Text(filled(line, keymap)),
        });
        Topic { title: title.trim().into(), lines: lines.collect() }
    };
    TEXT.split("\n## ").skip(1).map(topic).collect()
}

/// Puts shortcuts in the place of names in braces.
fn filled(text: &str, keymap: &Keymap) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('{') {
        let Some((name, after)) = after.split_once('}') else { break };
        out.push_str(before);
        out.push_str(&named(name, keymap));
        rest = after;
    }
    out + rest
}

fn named(name: &str, keymap: &Keymap) -> String {
    if name == "alt" {
        return if cfg!(target_os = "macos") { "Option" } else { "Alt" }.into();
    }
    let Some(command) = Command::named(name) else { return name.into() };
    match keymap.keys(command).first() {
        Some(keys) => keys.to_string(),
        // Someone has taken its shortcut away.
        None => format!("“{}”", command.label().trim_end_matches('…')),
    }
}

/// What others have made, as their licences ask for.
const PARTS: [&str; 3] = [
    "Photos are read with rawler by Daniel Vogelbacher, under the LGPL 2.1, and Canon's with \
     a quicker decoder that is worked out from it, under the same licence.",
    "Lens corrections come from the Lensfun database, under CC BY-SA 3.0.",
    "AI tools run on ONNX Runtime by Microsoft, under the MIT licence. The models have \
     licences of their own: see AI models in the … menu.",
];

/// Shows one of the dialogs. `opened` is whether it was not there a moment ago.
pub fn show(ui: &ui::App, model: &Model, dialog: &Dialog, opened: bool) -> ui::Dialog {
    let helping = ui.global::<ui::Helping>();
    if opened {
        helping.set_has_page(!HOME.is_empty());
        helping.set_has_licences(folders::licences().is_some());
        helping.set_version(env!("CARGO_PKG_VERSION").into());
        helping.set_parts(names(PARTS));
    }
    helping.set_updates(model.library.setting("updates") == Some("on"));
    match dialog {
        Dialog::Help(at) => {
            let topics = topics(&model.keymap);
            if opened {
                helping.set_topics(names(topics.iter().map(|t| t.title.as_str())));
            }
            if opened || helping.get_topic() != *at as i32 {
                let lines = topics.get(*at).map(|t| t.lines.as_slice()).unwrap_or_default();
                helping.set_lines(model_of(lines.iter().map(|line| match line {
                    Line::Text(text) => ui::HelpLine { text: text.into(), point: false },
                    Line::Point(text) => ui::HelpLine { text: text.into(), point: true },
                })));
                helping.set_topic(*at as i32);
            }
            ui::Dialog::Help
        }
        Dialog::Welcome => ui::Dialog::Welcome,
        _ => ui::Dialog::About,
    }
}

pub fn connect(ui: &ui::App, model: &Rc<RefCell<Model>>) {
    macro_rules! on {
        ($name:ident, |$m:ident $(, $arg:ident)*| $body:expr) => {{
            let model = model.clone();
            ui.global::<ui::Helping>().$name(move |$($arg),*| {
                let mut $m = model.borrow_mut();
                $body;
                $m.dirty = true;
            });
        }};
    }
    on!(on_choose, |m, at| m.dialog = Some(Dialog::Help(at as usize)));
    on!(on_close, |m| m.close_dialog());
    on!(on_open_folder, |m| m.choose_command(Command::OpenFolder));
    on!(on_import, |m| m.choose_command(Command::Import));
    on!(on_import_lightroom, |m| m.choose_command(Command::ImportLightroom));
    on!(on_read_help, |m| m.dialog = Some(Dialog::Help(0)));
    on!(on_open_home, |m| m.actions.push(Action::OpenPage(HOME.into())));
    on!(on_toggle_updates, |m| m.toggle_updates());
    on!(on_open_licences, |m| {
        let file = folders::licences().map(|f| f.display().to_string());
        m.actions.extend(file.map(Action::OpenPage));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_in_the_help_is_a_command() {
        for part in TEXT.split('{').skip(1) {
            let name = part.split('}').next().unwrap();
            assert!(name == "alt" || Command::named(name).is_some(), "{name}");
        }
    }

    #[test]
    fn topics_have_a_title_and_something_to_say() {
        let topics = topics(&Keymap::default());
        assert!(topics.len() >= 8);
        for topic in &topics {
            assert!(!topic.title.is_empty() && !topic.lines.is_empty(), "{topic:?}");
        }
        let all = format!("{topics:?}");
        assert!(!all.contains('{') || !all.contains("{Develop}"));
    }

    #[test]
    fn help_follows_the_shortcuts() {
        let mut keymap = Keymap::default();
        assert_eq!(filled("Press {Develop} now", &keymap), "Press D now");
        keymap.clear(Command::Develop);
        assert_eq!(filled("Press {Develop} now", &keymap), "Press “Develop” now");
        assert_eq!(filled("no {end", &keymap), "no {end");
    }
}
