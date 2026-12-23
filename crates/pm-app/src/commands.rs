//! Everything the app can be told to do, by keyboard, menu or command palette.
//! They all go through the same list, so they always agree.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use anyhow::Result;
use slint::platform::Key;

macro_rules! commands {
    ($($name:ident $menu:literal $label:literal [$($keys:literal),*];)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Command { $($name),+ }

        impl Command {
            pub const ALL: &'static [Self] = &[$(Self::$name),+];

            /// Where it belongs in the menus and the list of shortcuts.
            pub fn menu(self) -> &'static str {
                match self { $(Self::$name => $menu),+ }
            }

            pub fn label(self) -> &'static str {
                match self { $(Self::$name => $label),+ }
            }

            /// The name used in the shortcuts file and by the buttons.
            pub fn id(self) -> &'static str {
                match self { $(Self::$name => stringify!($name)),+ }
            }

            fn usual_keys(self) -> &'static [&'static str] {
                match self { $(Self::$name => &[$($keys),*]),+ }
            }
        }
    };
}

commands! {
    OpenFolder "File" "Open Folder…" ["Cmd+O"];
    ImportPresets "File" "Import Presets and Profiles…" [];
    Export "File" "Export…" ["Cmd+Shift+E"];
    ExportAgain "File" "Export with Last Settings" ["Cmd+Alt+Shift+E"];

    Undo "Edit" "Undo" ["Cmd+Z"];
    Redo "Edit" "Redo" ["Cmd+Shift+Z"];
    CopySettings "Edit" "Copy Settings…" ["Cmd+Shift+C"];
    PasteSettings "Edit" "Paste Settings" ["Cmd+Shift+V"];
    PastePrevious "Edit" "Paste Settings from Previous Photo" ["Cmd+Alt+V"];
    Sync "Edit" "Sync Settings to Selected Photos…" ["Cmd+Shift+S"];
    AutoSync "Edit" "Auto Sync" ["Cmd+Alt+Shift+A"];
    SelectAll "Edit" "Select All Photos" ["Cmd+A"];
    SelectNone "Edit" "Select Only This Photo" ["Cmd+D"];
    Palette "Edit" "Find a Command…" ["Cmd+Shift+P"];
    Shortcuts "Edit" "Keyboard Shortcuts…" ["Cmd+/"];

    PreviousPhoto "Photo" "Previous Photo" ["Left"];
    NextPhoto "Photo" "Next Photo" ["Right"];
    Crop "Photo" "Crop and Straighten" ["R"];
    PickWhite "Photo" "Pick White Balance" ["W"];
    AutoTone "Photo" "Auto Tone" ["Cmd+U"];
    BlackAndWhite "Photo" "Black and White" ["V"];
    PickColour "Photo" "Pick a Colour to Change" [];
    GuidedUpright "Photo" "Draw Upright Lines" ["Shift+T"];
    RotateLeft "Photo" "Rotate Left" ["Cmd+["];
    RotateRight "Photo" "Rotate Right" ["Cmd+]"];
    Reset "Photo" "Reset All Edits" ["Cmd+Shift+R"];

    NewPreset "Presets" "New Preset…" ["Cmd+Shift+N"];
    NewSnapshot "Presets" "New Snapshot" ["Cmd+N"];
    BrowsePresets "Presets" "Browse Presets" ["Cmd+Shift+B"];
    BrowseProfiles "Presets" "Browse Profiles" [];
    Favourite1 "Presets" "Favourite Preset 1" ["Alt+1"];
    Favourite2 "Presets" "Favourite Preset 2" ["Alt+2"];
    Favourite3 "Presets" "Favourite Preset 3" ["Alt+3"];
    Favourite4 "Presets" "Favourite Preset 4" ["Alt+4"];
    Favourite5 "Presets" "Favourite Preset 5" ["Alt+5"];
    Favourite6 "Presets" "Favourite Preset 6" ["Alt+6"];
    Favourite7 "Presets" "Favourite Preset 7" ["Alt+7"];
    Favourite8 "Presets" "Favourite Preset 8" ["Alt+8"];
    Favourite9 "Presets" "Favourite Preset 9" ["Alt+9"];

    Library "View" "Library" ["G"];
    Develop "View" "Develop" ["D", "E"];
    Before "View" "Show Before" ["\\"];
    SideBySide "View" "Before and After Side by Side" ["Y"];
    Reference "View" "Compare with a Reference Photo" ["Shift+R"];
    Clipping "View" "Show Clipping" ["J"];
    Zoom "View" "Zoom to 100% and Back" ["Z", "Space"];
    ZoomIn "View" "Zoom In" ["Cmd+=", "Cmd+Shift+="];
    ZoomOut "View" "Zoom Out" ["Cmd+-"];
    ZoomFit "View" "Fit in Window" ["Cmd+0"];
    FullScreen "View" "Full Screen" ["F"];
    SidePanels "View" "Hide or Show Side Panels" ["Tab"];
    AllPanels "View" "Hide or Show All Panels" ["Shift+Tab"];
    FolderPanel "View" "Folders Panel" ["Cmd+Alt+1"];
    PresetPanel "View" "Presets Panel" ["Cmd+Alt+2"];
    HistoryPanel "View" "History Panel" ["Cmd+Alt+3"];
    Theme "View" "Lighter or Darker Surroundings" [];

    NextSlider "Sliders" "Next Slider" ["."];
    PreviousSlider "Sliders" "Previous Slider" [","];
    Increase "Sliders" "Increase Slider" ["Up"];
    Decrease "Sliders" "Decrease Slider" ["Down"];
    IncreaseMore "Sliders" "Increase Slider a Lot" ["Shift+Up"];
    DecreaseMore "Sliders" "Decrease Slider a Lot" ["Shift+Down"];
    ResetSlider "Sliders" "Reset Slider" [";"];
}

impl Command {
    pub fn named(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.id() == id)
    }

    /// Whether holding its key down should keep doing it.
    pub fn repeats(self) -> bool {
        matches!(
            self,
            Self::Undo
                | Self::Redo
                | Self::PreviousPhoto
                | Self::NextPhoto
                | Self::NextSlider
                | Self::PreviousSlider
                | Self::Increase
                | Self::IncreaseMore
                | Self::Decrease
                | Self::DecreaseMore
        )
    }

    /// Counting from 0.
    pub fn for_favourite(number: usize) -> Self {
        Self::ALL[Self::Favourite1 as usize + number.min(8)]
    }

    /// Which favourite preset this stands for, counting from 0.
    pub fn favourite(self) -> Option<usize> {
        (self as usize).checked_sub(Self::Favourite1 as usize).filter(|n| *n < 9)
    }
}

/// A key press. `key` is a lower-case letter or sign, or a name like "left".
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Shortcut {
    pub key: String,
    /// Command on a Mac, Control elsewhere.
    pub command: bool,
    pub alt: bool,
    pub shift: bool,
}

const NAMED: [(&str, Key); 9] = [
    ("left", Key::LeftArrow),
    ("right", Key::RightArrow),
    ("up", Key::UpArrow),
    ("down", Key::DownArrow),
    ("tab", Key::Tab),
    ("enter", Key::Return),
    ("escape", Key::Escape),
    ("backspace", Key::Backspace),
    ("delete", Key::Delete),
];

impl Shortcut {
    /// Understands "Cmd+Shift+E", with the modifiers in any order.
    pub fn parse(text: &str) -> Option<Self> {
        let mut shortcut = Self::default();
        let mut rest = text.trim();
        while let Some((word, after)) = rest.split_once('+').filter(|(word, _)| !word.is_empty()) {
            match word.trim().to_lowercase().as_str() {
                "cmd" | "ctrl" => shortcut.command = true,
                "alt" | "option" => shortcut.alt = true,
                "shift" => shortcut.shift = true,
                _ => return None,
            }
            rest = after;
        }
        shortcut.key = rest.trim().to_lowercase();
        let one = shortcut.key.chars().count() == 1;
        let named = shortcut.key == "space" || NAMED.iter().any(|(name, _)| *name == shortcut.key);
        (one || named).then_some(shortcut)
    }

    /// From what the interface toolkit reports. `None` for modifiers alone and
    /// for keys that cannot be shortcuts.
    pub fn pressed(text: &str, command: bool, shift: bool, alt: bool) -> Option<Self> {
        let mut letters = text.chars();
        let (Some(letter), None) = (letters.next(), letters.next()) else { return None };
        let key = match NAMED.iter().find(|(_, key)| char::from(*key) == letter) {
            Some((name, _)) => (*name).to_owned(),
            // What Tab turns into while Shift is held.
            None if letter == char::from(Key::Backtab) => "tab".into(),
            None if letter == ' ' => "space".into(),
            None if letter.is_control() || ('\u{e000}'..='\u{f8ff}').contains(&letter) => {
                return None;
            }
            None => letter.to_lowercase().collect(),
        };
        Some(Self { key, command, alt, shift })
    }

    /// The key as the interface toolkit names it.
    pub fn typed(&self) -> slint::SharedString {
        match NAMED.iter().find(|(name, _)| *name == self.key) {
            Some((_, key)) => (*key).into(),
            None if self.key == "space" => " ".into(),
            None => self.key.as_str().into(),
        }
    }

    /// The form in files and menus, which is the same on every system.
    pub fn written(&self) -> String {
        let mut text = String::new();
        for (on, name) in [(self.command, "Cmd+"), (self.alt, "Alt+"), (self.shift, "Shift+")] {
            if on {
                text += name;
            }
        }
        text + &self.key
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mac = cfg!(target_os = "macos");
        for (on, name) in [
            (self.command, if mac { "Cmd" } else { "Ctrl" }),
            (self.alt, if mac { "Option" } else { "Alt" }),
            (self.shift, "Shift"),
        ] {
            if on {
                write!(f, "{name}+")?;
            }
        }
        match self.key.as_str() {
            "left" => f.write_str("←"),
            "right" => f.write_str("→"),
            "up" => f.write_str("↑"),
            "down" => f.write_str("↓"),
            key => {
                let mut letters = key.chars();
                let first = letters.next().map(|c| c.to_uppercase().to_string());
                write!(f, "{}{}", first.unwrap_or_default(), letters.as_str())
            }
        }
    }
}

/// Which keys do what. Only changes from the usual ones are stored.
#[derive(Clone, Debug, PartialEq)]
pub struct Keymap {
    keys: Vec<Vec<Shortcut>>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self { keys: Command::ALL.iter().map(|c| usual(*c)).collect() }
    }
}

fn usual(command: Command) -> Vec<Shortcut> {
    command.usual_keys().iter().filter_map(|text| Shortcut::parse(text)).collect()
}

impl Keymap {
    /// A missing or damaged file means the usual shortcuts.
    pub fn load(path: &Path) -> Self {
        let mut map = Self::default();
        let text = std::fs::read(path).unwrap_or_default();
        let saved: BTreeMap<String, Vec<String>> =
            serde_json::from_slice(&text).unwrap_or_default();
        for command in Command::ALL {
            if let Some(keys) = saved.get(command.id()) {
                map.keys[*command as usize] =
                    keys.iter().filter_map(|text| Shortcut::parse(text)).collect();
            }
        }
        map
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let changed: BTreeMap<&str, Vec<String>> = Command::ALL
            .iter()
            .filter(|c| self.keys(**c) != usual(**c))
            .map(|c| (c.id(), self.keys(*c).iter().map(Shortcut::written).collect()))
            .collect();
        pm_catalog::write_whole(path, &serde_json::to_vec_pretty(&changed)?)
    }

    pub fn keys(&self, command: Command) -> &[Shortcut] {
        &self.keys[command as usize]
    }

    pub fn find(&self, shortcut: &Shortcut) -> Option<Command> {
        Command::ALL.iter().copied().find(|c| self.keys(*c).contains(shortcut))
    }

    /// The keys of a command as people would read them, or nothing.
    pub fn text(&self, command: Command) -> String {
        let keys: Vec<String> = self.keys(command).iter().map(Shortcut::to_string).collect();
        keys.join(" or ")
    }

    /// Gives a command one new shortcut, taking it away from any other.
    pub fn assign(&mut self, command: Command, shortcut: Shortcut) {
        for keys in &mut self.keys {
            keys.retain(|k| *k != shortcut);
        }
        self.keys[command as usize] = vec![shortcut];
    }

    /// What a command does and how to reach it from the keyboard.
    pub fn hint(&self, command: Command) -> String {
        let label = command.label().trim_end_matches('…');
        match self.text(command) {
            keys if keys.is_empty() => label.into(),
            keys => format!("{label} ({keys})"),
        }
    }

    pub fn clear(&mut self, command: Command) {
        self.keys[command as usize].clear();
    }

    pub fn is_usual(&self, command: Command) -> bool {
        self.keys(command) == usual(command)
    }

    /// Goes back to the usual keys, taking them from whatever has them now.
    pub fn restore(&mut self, command: Command) {
        let keys = usual(command);
        for others in &mut self.keys {
            others.retain(|k| !keys.contains(k));
        }
        self.keys[command as usize] = keys;
    }
}

/// How well some typed words match a name: lower is better, `None` is not at
/// all. Every word has to be found, in any order.
pub fn match_words(name: &str, typed: &str) -> Option<usize> {
    let name = name.to_lowercase();
    let mut score = 0;
    for word in typed.to_lowercase().split_whitespace() {
        let at = name.find(word)?;
        let starts_word = at == 0 || !name[..at].ends_with(char::is_alphanumeric);
        score += at + if starts_word { 0 } else { 100 };
    }
    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_usual_shortcut_is_valid_and_used_once() {
        let mut seen: Vec<(Shortcut, Command)> = Vec::new();
        for command in Command::ALL {
            assert_eq!(usual(*command).len(), command.usual_keys().len(), "{command:?}");
            for key in usual(*command) {
                let twice = seen.iter().find(|(k, _)| *k == key);
                assert!(twice.is_none(), "{key} is used by {command:?} and {twice:?}");
                seen.push((key, *command));
            }
        }
        let map = Keymap::default();
        let undo = Shortcut::pressed("z", true, false, false).unwrap();
        assert_eq!(map.find(&undo), Some(Command::Undo));
        assert_eq!(Command::Favourite9.favourite(), Some(8));
        assert_eq!(Command::Library.favourite(), None);
    }

    #[test]
    fn shortcuts_can_be_written_and_read() {
        for text in ["Cmd+Alt+Shift+e", "+", "Cmd++", "shift+LEFT", "space", ","] {
            let shortcut = Shortcut::parse(text).unwrap();
            assert_eq!(Shortcut::parse(&shortcut.written()), Some(shortcut), "{text}");
        }
        for text in ["", "Cmd+", "Hyper+e", "word"] {
            assert_eq!(Shortcut::parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_changed_shortcut_moves_and_survives_a_restart() {
        let path = std::env::temp_dir().join(format!("pm-keys-{}.json", std::process::id()));
        let mut map = Keymap::default();
        let key = Shortcut::parse("R").unwrap();
        map.assign(Command::AutoTone, key.clone());
        assert_eq!(map.find(&key), Some(Command::AutoTone));
        assert!(map.keys(Command::Crop).is_empty());
        map.save(&path).unwrap();
        assert_eq!(Keymap::load(&path), map);
        map.restore(Command::Crop);
        assert_eq!(map.find(&key), Some(Command::Crop));
        std::fs::write(&path, "{ half").unwrap();
        assert_eq!(Keymap::load(&path), Keymap::default());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn searching_prefers_the_start_of_words() {
        let best = |typed: &str| {
            let found =
                Command::ALL.iter().filter_map(|c| Some((match_words(c.label(), typed)?, c)));
            found.min_by_key(|(score, _)| *score).map(|(_, c)| *c)
        };
        assert_eq!(best("exp"), Some(Command::Export));
        assert_eq!(best("white pick"), Some(Command::PickWhite));
        assert_eq!(best("nothing like it"), None);
    }
}
