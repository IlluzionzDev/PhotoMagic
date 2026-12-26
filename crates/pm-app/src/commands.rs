//! Everything the app can be told to do, by keyboard, menu or command palette.
//! They all go through the same list, so they always agree.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use anyhow::Result;
use slint::platform::Key;

/// Where a shortcut works. The same key can do one thing in the library and
/// another in Develop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Anywhere,
    Library,
    Develop,
}

impl Place {
    fn overlaps(self, other: Self) -> bool {
        self == other || self == Self::Anywhere || other == Self::Anywhere
    }
}

macro_rules! commands {
    ($($name:ident $menu:literal $label:literal [$($keys:literal),*] $($place:ident)?;)+) => {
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

            pub fn place(self) -> Place {
                match self { $(Self::$name => commands!(@ $($place)?)),+ }
            }

            fn usual_keys(self) -> &'static [&'static str] {
                match self { $(Self::$name => &[$($keys),*]),+ }
            }
        }
    };
    (@) => { Place::Anywhere };
    (@ $place:ident) => { Place::$place };
}

commands! {
    OpenFolder "File" "Open Folder…" ["Cmd+O"];
    Import "File" "Import Photos…" ["Cmd+Shift+I"];
    NewCollection "File" "New Collection…" ["Cmd+N"] Library;
    NewSmartCollection "File" "New Smart Collection…" [];
    NewCollectionSet "File" "New Collection Set…" [];
    ShowInFolder "File" "Show File in Its Folder" ["Cmd+R"];
    SaveMetadata "File" "Save Notes and Edits to XMP Files" ["Cmd+S"];
    ImportLightroom "File" "Import from Lightroom…" [];
    ImportPresets "File" "Import Presets and Profiles…" [];
    SmartPreviews "File" "Make Smart Previews" [];
    Settings "File" "Settings…" ["Cmd+,"];
    Models "File" "AI Models…" [];
    EditIn "File" "Edit in Another App" ["Cmd+E"];
    ChooseEditor "File" "Choose the App to Edit In…" [];
    Export "File" "Export…" ["Cmd+Shift+E"];
    ExportAgain "File" "Export with Last Settings" ["Cmd+Alt+Shift+E"];

    Undo "Edit" "Undo" ["Cmd+Z"];
    Redo "Edit" "Redo" ["Cmd+Shift+Z"];
    CopyNow "Edit" "Copy Settings" ["Cmd+C"];
    CopySettings "Edit" "Choose What to Copy…" ["Cmd+Shift+C"];
    PasteSettings "Edit" "Paste Settings" ["Cmd+V", "Cmd+Shift+V"];
    PastePrevious "Edit" "Paste Settings from Previous Photo" ["Cmd+Alt+V"];
    Sync "Edit" "Sync Settings to Selected Photos…" ["Cmd+Shift+S"];
    AutoSync "Edit" "Edit All Selected (Auto Sync)" ["Cmd+Alt+Shift+A"];
    SelectAll "Edit" "Select All Photos" ["Cmd+A"];
    SelectNone "Edit" "Select Only This Photo" ["Cmd+D"];
    SelectPrevious "Edit" "Select the Same Photos Again" ["Cmd+Shift+A"];
    Find "Edit" "Find Photos…" ["Cmd+F"];
    Filters "Edit" "Filters On or Off" ["Cmd+L"];
    Palette "Edit" "Find a Command…" ["Cmd+Shift+P"];
    Shortcuts "Edit" "Keyboard Shortcuts…" ["Cmd+/"];

    PreviousPhoto "Photo" "Previous Photo" ["Left"];
    NextPhoto "Photo" "Next Photo" ["Right"];
    FirstPhoto "Photo" "First Photo" ["Home"];
    LastPhoto "Photo" "Last Photo" ["End"];
    PageUp "Photo" "Up One Screen" ["PageUp"] Library;
    PageDown "Photo" "Down One Screen" ["PageDown"] Library;
    Stars0 "Rate" "No Stars" ["0"];
    Stars1 "Rate" "1 Star" ["1"];
    Stars2 "Rate" "2 Stars" ["2"];
    Stars3 "Rate" "3 Stars" ["3"];
    Stars4 "Rate" "4 Stars" ["4"];
    Stars5 "Rate" "5 Stars" ["5"];
    Pick "Rate" "Pick" ["P"];
    Unflag "Rate" "Remove Flag" ["U"];
    Reject "Rate" "Reject" ["X"];
    Red "Rate" "Red Label" ["6"];
    Yellow "Rate" "Yellow Label" ["7"];
    Green "Rate" "Green Label" ["8"];
    Blue "Rate" "Blue Label" ["9"];
    Purple "Rate" "Purple Label" [];
    AutoAdvance "Rate" "Move On After Rating" ["Alt+A"];
    Keywords "Photo" "Add Keywords…" ["Cmd+K"];
    Collect "Photo" "Add to or Remove from Target Collection" ["B"];
    TakeOut "Photo" "Take Out of the Survey" ["/"] Library;
    VirtualCopy "Photo" "Make Virtual Copy" ["Cmd+'"];
    Stack "Photo" "Stack Selected Photos" ["Cmd+G"];
    MergeHdr "Photo" "Merge to HDR…" ["Cmd+Shift+H"];
    MergePanorama "Photo" "Merge to Panorama…" ["Cmd+Shift+M"];
    Unstack "Photo" "Unstack" ["Cmd+Shift+G"];
    ToggleStack "Photo" "Open or Close Stack" ["S"] Library;
    TopOfStack "Photo" "Move to Top of Stack" ["Shift+S"] Library;
    StackByTime "Photo" "Stack by Capture Time…" [];
    RemovePhotos "Photo" "Remove from Library or Collection" ["Backspace", "Delete"] Library;
    RemoveRejected "Photo" "Remove Rejected Photos…" ["Cmd+Backspace"];
    Crop "Photo" "Crop and Straighten" ["R"];
    PickWhite "Photo" "Pick White Balance" ["W"];
    PickFocus "Photo" "Pick Focus for Lens Blur" [];
    PickColour "Photo" "Pick a Colour to Change" [];

    AutoTone "Actions" "Auto Tone" ["Cmd+U"];
    MatchLight "Actions" "Match Light to This Photo" ["Cmd+Alt+Shift+M"];
    Straighten "Actions" "Straighten" ["Alt+R"];
    LensFix "Actions" "Fix Lens Distortion and Fringes" ["Alt+L"];
    BlackAndWhite "Actions" "Black and White" ["V"];
    RemoveNoise "Actions" "Denoise…" ["Alt+N"];
    LiftSubject "Actions" "Lift Subject" ["Alt+S"];
    DeepenSky "Actions" "Deepen Sky" ["Alt+K"];
    SoftenBackground "Actions" "Lens Blur" ["Alt+B"];
    AssistCulling "Actions" "Cull…" ["Cmd+Shift+U"];
    RepeatLast "Actions" "Do the Last Action Again" ["Cmd+Shift+D"];
    NewWorkflow "Actions" "New Workflow…" ["Alt+W"];
    Workflow1 "Actions" "Run Workflow 1" ["Cmd+1"];
    Workflow2 "Actions" "Run Workflow 2" ["Cmd+2"];
    Workflow3 "Actions" "Run Workflow 3" ["Cmd+3"];
    Workflow4 "Actions" "Run Workflow 4" ["Cmd+4"];
    Workflow5 "Actions" "Run Workflow 5" ["Cmd+5"];

    Heal "Retouch" "Heal, Clone and Red Eye" ["Q"];
    OtherSource "Retouch" "Another Source for This Spot" ["/"] Develop;
    ShowDust "Retouch" "Show Dust" ["A"] Develop;
    Masks "Retouch" "Masks" ["Shift+W"];
    BrushMask "Retouch" "New Brush Mask" ["K"] Develop;
    LinearMask "Retouch" "New Linear Gradient" ["M"] Develop;
    RadialMask "Retouch" "New Radial Gradient" ["Shift+M"] Develop;
    LuminanceMask "Retouch" "New Light Range" ["Shift+Q"] Develop;
    ColourMask "Retouch" "New Colour Range" ["Shift+J"] Develop;
    SubjectMask "Retouch" "Mask the Subject" ["Shift+S"] Develop;
    BackgroundMask "Retouch" "Mask the Background" ["Shift+B"] Develop;
    SkyMask "Retouch" "Mask the Sky" ["Shift+K"] Develop;
    PeopleMask "Retouch" "Mask People" ["Alt+Shift+P"] Develop;
    ObjectMask "Retouch" "Mask an Object" ["Shift+C"] Develop;
    DepthMask "Retouch" "New Depth Range" ["Shift+D"] Develop;
    InvertMask "Retouch" "Invert Mask" ["'"] Develop;
    ShowMask "Retouch" "Show What the Mask Covers" ["O"] Develop;
    MaskColour "Retouch" "Next Way to Show the Mask" ["Shift+O"] Develop;
    Handles "Retouch" "Hide or Show Handles" ["H"] Develop;
    LargerBrush "Retouch" "Larger Brush" ["]"] Develop;
    SmallerBrush "Retouch" "Smaller Brush" ["["] Develop;
    SofterBrush "Retouch" "Softer Brush" ["Shift+]"] Develop;
    HarderBrush "Retouch" "Harder Brush" ["Shift+["] Develop;
    DeleteSelected "Retouch" "Delete Spot or Shape" ["Backspace", "Delete"] Develop;
    GuidedUpright "Photo" "Draw Upright Lines" ["Shift+T"];
    RotateLeft "Photo" "Rotate Left" ["Cmd+["];
    RotateRight "Photo" "Rotate Right" ["Cmd+]"];
    Reset "Photo" "Reset All Edits" ["Cmd+Shift+R"];

    NewPreset "Presets" "New Preset…" ["Cmd+Shift+N"];
    NewSnapshot "Presets" "New Snapshot" ["Cmd+N"] Develop;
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

    Library "View" "Grid" ["G"];
    Loupe "View" "One Photo" ["E"];
    CompareTwo "View" "Compare Two Photos" ["C"];
    Survey "View" "Survey Selected Photos" ["N"];
    Develop "View" "Develop" ["D"];
    FilterBar "View" "Filter Bar" ["\\"] Library;
    ThumbnailMarks "View" "Stars and Flags on Thumbnails" ["J"] Library;
    LargerThumbnails "View" "Larger Thumbnails" ["="] Library;
    SmallerThumbnails "View" "Smaller Thumbnails" ["-"] Library;
    Filmstrip "View" "Filmstrip" ["F6"];
    PhotoInfo "View" "Photo Information" ["I"];
    Before "View" "Show Before" ["\\"] Develop;
    SideBySide "View" "Before and After Side by Side" ["Y"];
    Reference "View" "Compare with a Reference Photo" ["Shift+R"];
    Clipping "View" "Show Clipping" ["J"] Develop;
    SoftProof "View" "Soft Proof" ["S"] Develop;
    WithoutHdr "View" "Show HDR Photos as on Ordinary Screens" [];
    Zoom "View" "Zoom to 100% and Back" ["Z", "Space"];
    ZoomIn "View" "Zoom In" ["Cmd+=", "Cmd+Shift+="];
    ZoomOut "View" "Zoom Out" ["Cmd+-"];
    ZoomFit "View" "Fit in Window" ["Cmd+0"];
    FullScreen "View" "Full Screen" ["F"];
    SecondWindow "View" "Second Window" ["F11"];
    SidePanels "View" "Hide or Show Side Panels" ["Tab"];
    LeftPanel "View" "Hide or Show Left Panel" ["F8"];
    RightPanel "View" "Hide or Show Right Panel" ["F9"];
    AllPanels "View" "Hide or Show All Panels" ["Shift+Tab"];
    WalkControls "View" "Use Controls with Tab" ["F7"];
    LargerInterface "View" "Larger Interface" ["Cmd+Alt+="];
    SmallerInterface "View" "Smaller Interface" ["Cmd+Alt+-"];
    FolderPanel "View" "Library Panel" ["Cmd+Alt+1"];
    PresetPanel "View" "Presets Panel" ["Cmd+Alt+2"];
    ActionPanel "View" "Actions Panel" ["Cmd+Alt+3"];
    HistoryPanel "View" "History Panel" ["Cmd+Alt+4"];
    Activity "View" "Activity" ["Cmd+J"];
    Theme "View" "Switch Between Light and Dark" [];
    Timings "View" "Show How Long Things Take" [];

    NextSlider "Sliders" "Next Slider" ["."];
    PreviousSlider "Sliders" "Previous Slider" [","];
    Increase "Sliders" "Increase Slider" ["Up"];
    Decrease "Sliders" "Decrease Slider" ["Down"];
    IncreaseMore "Sliders" "Increase Slider a Lot" ["Shift+Up"];
    DecreaseMore "Sliders" "Decrease Slider a Lot" ["Shift+Down"];
    ResetSlider "Sliders" "Reset Slider" [";"];

    Help "Help" "PhotoMagic Help" ["F1"];
    Welcome "Help" "Welcome…" [];
    LookForUpdate "Help" "Look for a New Version" [];
    ReportProblem "Help" "Report a Problem…" [];
    About "Help" "About PhotoMagic" [];
}

impl Command {
    /// Everything that can be chosen in this copy of PhotoMagic.
    pub fn offered() -> impl Iterator<Item = Self> {
        let has_home = !crate::updates::HOME.is_empty();
        Self::ALL.iter().copied().filter(move |c| has_home || *c != Self::LookForUpdate)
    }

    /// Whether it only makes sense in Develop, and goes there by itself.
    pub fn needs_develop(self) -> bool {
        use Command as C;
        matches!(
            self,
            C::PickWhite
                | C::PickFocus
                | C::PickColour
                | C::GuidedUpright
                | C::SideBySide
                | C::Before
                | C::Reference
                | C::Clipping
                | C::SoftProof
        )
    }

    /// Its name inside the window, where only the first word has a capital.
    pub fn words(self) -> String {
        const NAMES: [&str; 3] = ["Lightroom", "PhotoMagic", "Tab"];
        let mut words = self.label().split(' ');
        let first = words.next().unwrap_or_default().to_owned();
        words.fold(first, |text, word| {
            let capitals = word.chars().filter(|c| c.is_uppercase()).count();
            let is_name = capitals > 1 || NAMES.iter().any(|name| word.starts_with(name));
            text + " " + &if is_name { word.to_owned() } else { word.to_lowercase() }
        })
    }

    /// What it is good for, in a sentence, for those that have a button. Nothing where
    /// the name says it all.
    pub fn about(self) -> &'static str {
        use Command as C;
        match self {
            C::Library => "All photos of a folder or collection.",
            C::Loupe => "One photo, as large as there is room for.",
            C::CompareTwo => "Two photos next to each other, to keep the better one.",
            C::Survey => "All selected photos at once, to leave out the weaker ones.",
            C::Develop => "Light, colour, crop, healing and masks.",
            C::Palette => "Finds any action, preset or slider by a few letters of its name.",
            C::Activity => "Exports, imports and bulk edits, while they go on and after.",
            C::Import => "Brings in photos from a card or a folder.",
            C::Export => "Makes JPEG, TIFF or other files of the selected photos.",
            C::OpenFolder => "Shows the photos in it. The files stay where they are.",
            C::FilterBar => "Shows only photos with certain stars, dates or cameras.",
            C::FolderPanel => "Folders and collections.",
            C::PresetPanel => "Looks to put on photos with one click.",
            C::ActionPanel => "Things to do to one photo or to many.",
            C::HistoryPanel => "Every step of this photo, and a way back to each.",
            C::AutoTone => "Sets light, contrast and colour strength to suit each photo.",
            C::MatchLight => "Makes the selected photos as bright as the current one.",
            C::Straighten => "Finds the horizon or upright lines and turns the photo level.",
            C::BlackAndWhite => "Each colour can then be made lighter or darker.",
            C::CopySettings => "Takes only some of the settings of this photo along.",
            C::PasteSettings => "Gives the copied settings to the selected photos.",
            C::Sync => "Gives settings of the current photo to the others.",
            C::AutoSync => "While this is on, each change goes to all selected photos.",
            C::Reset => "Back to how the photo came in. This can be undone.",
            C::RemoveNoise => "Takes away grain from photos with a high ISO.",
            C::AssistCulling => "Finds blurred photos, closed eyes and repeats. You decide.",
            C::LiftSubject => "Finds the main subject and makes it stand out.",
            C::DeepenSky => "Finds the sky and makes it darker and richer.",
            C::SoftenBackground => "Blurs what is far behind the subject.",
            C::RepeatLast => "Does to these photos what was done last.",
            C::NewWorkflow => "Puts several actions together, to run them with one click.",
            C::NewPreset => "Keeps settings of this photo to use them on others.",
            C::BrowsePresets => "Shows this photo with each of them, side by side.",
            C::ImportPresets => "Lightroom presets, profiles and LUTs.",
            C::NewSnapshot => "Keeps this version of the photo to come back to.",
            C::Before => "The photo without its edits.",
            C::SideBySide => "The photo without its edits next to it.",
            C::Filmstrip => "All photos in a row below this one.",
            C::AutoAdvance => "Goes on after each star, flag or label.",
            C::Crop => "Cuts off what is not needed, and turns the photo.",
            C::Heal => "Takes away spots, dust and red eyes.",
            C::Masks => "Changes only a part of the photo, such as the sky.",
            C::SubjectMask => "Finds the main subject by itself.",
            C::SkyMask => "Finds the sky by itself.",
            C::PeopleMask => "Finds people, or only faces, skin, hair or clothes.",
            C::BackgroundMask => "All but the main subject.",
            C::ObjectMask => "Draw around something, and its edges are found.",
            C::DepthMask => "By how far away something is.",
            C::BrushMask => "Paint over what should change.",
            C::LinearMask => "Fades from one side to the other, such as for a horizon.",
            C::RadialMask => "Inside or outside an oval.",
            C::LuminanceMask => "Only what is about as bright.",
            C::ColourMask => "Only what has about the same colour.",
            C::PickWhite => "Click something that should be grey or white.",
            C::PickColour => "Click a colour in the photo to change only that.",
            C::PickFocus => "Click what should be sharp.",
            _ => "",
        }
    }

    pub fn named(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.id() == id)
    }

    /// Rating, flagging and labelling.
    pub fn is_culling(self) -> bool {
        self.menu() == "Rate" && self != Self::AutoAdvance
    }

    /// Beside those that move about among the photos to import. The other screens
    /// are a way out, and what was ticked stays.
    pub fn works_while_importing(self) -> bool {
        matches!(
            self,
            Self::Palette
                | Self::Shortcuts
                | Self::FullScreen
                | Self::Activity
                | Self::Theme
                | Self::Library
                | Self::CompareTwo
                | Self::Survey
                | Self::Develop
                | Self::OpenFolder
                | Self::Import
                | Self::Help
                | Self::About
                | Self::ReportProblem
                | Self::LookForUpdate
        )
    }

    /// Whether holding its key down should keep doing it.
    pub fn repeats(self) -> bool {
        matches!(
            self,
            Self::Undo
                | Self::Redo
                | Self::PreviousPhoto
                | Self::NextPhoto
                | Self::FirstPhoto
                | Self::LastPhoto
                | Self::PageUp
                | Self::PageDown
                | Self::NextSlider
                | Self::PreviousSlider
                | Self::Increase
                | Self::IncreaseMore
                | Self::Decrease
                | Self::DecreaseMore
                | Self::LargerThumbnails
                | Self::SmallerThumbnails
                | Self::OtherSource
                | Self::LargerBrush
                | Self::SmallerBrush
                | Self::SofterBrush
                | Self::HarderBrush
        )
    }

    /// Counting from 0.
    pub fn for_favourite(number: usize) -> Self {
        Self::ALL[Self::Favourite1 as usize + number.min(8)]
    }

    /// The command for one of the first few workflows, counting from 0.
    pub fn for_workflow(number: usize) -> Option<Self> {
        (number < 5).then(|| Self::ALL[Self::Workflow1 as usize + number])
    }

    /// Which workflow this runs, counting from 0.
    pub fn workflow(self) -> Option<usize> {
        (self as usize).checked_sub(Self::Workflow1 as usize).filter(|n| *n < 5)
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

const NAMED: [(&str, Key); 25] = [
    ("left", Key::LeftArrow),
    ("right", Key::RightArrow),
    ("up", Key::UpArrow),
    ("down", Key::DownArrow),
    ("tab", Key::Tab),
    ("enter", Key::Return),
    ("escape", Key::Escape),
    ("backspace", Key::Backspace),
    ("delete", Key::Delete),
    ("home", Key::Home),
    ("end", Key::End),
    ("pageup", Key::PageUp),
    ("pagedown", Key::PageDown),
    ("f1", Key::F1),
    ("f2", Key::F2),
    ("f3", Key::F3),
    ("f4", Key::F4),
    ("f5", Key::F5),
    ("f6", Key::F6),
    ("f7", Key::F7),
    ("f8", Key::F8),
    ("f9", Key::F9),
    ("f10", Key::F10),
    ("f11", Key::F11),
    ("f12", Key::F12),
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
        // Macs have signs for these, always in this order.
        let mac = cfg!(target_os = "macos");
        let held = if mac {
            [(self.alt, "⌥"), (self.shift, "⇧"), (self.command, "⌘")]
        } else {
            [(self.command, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+")]
        };
        for (_, name) in held.into_iter().filter(|(on, _)| *on) {
            f.write_str(name)?;
        }
        match self.key.as_str() {
            "backspace" if mac => f.write_str("⌫"),
            "delete" if mac => f.write_str("⌦"),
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

    pub fn find(&self, shortcut: &Shortcut, place: Place) -> Option<Command> {
        let suits = |c: &Command| c.place().overlaps(place) && self.keys(*c).contains(shortcut);
        Command::ALL.iter().copied().find(suits)
    }

    /// The keys of a command as people would read them, or nothing.
    pub fn text(&self, command: Command) -> String {
        let keys: Vec<String> = self.keys(command).iter().map(Shortcut::to_string).collect();
        keys.join(" or ")
    }

    /// Only the first of them, where there is little room.
    pub fn first(&self, command: Command) -> String {
        self.keys(command).first().map(Shortcut::to_string).unwrap_or_default()
    }

    /// Gives a command one new shortcut, taking it away from any other.
    pub fn assign(&mut self, command: Command, shortcut: Shortcut) {
        for (other, keys) in Command::ALL.iter().zip(&mut self.keys) {
            if other.place().overlaps(command.place()) {
                keys.retain(|k| *k != shortcut);
            }
        }
        self.keys[command as usize] = vec![shortcut];
    }

    /// What a command does and how to reach it from the keyboard.
    pub fn hint(&self, command: Command) -> String {
        let words = command.words();
        let label = words.trim_end_matches('…');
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
        for (other, others) in Command::ALL.iter().zip(&mut self.keys) {
            if other.place().overlaps(command.place()) {
                others.retain(|k| !keys.contains(k));
            }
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
        let starts = |at: &usize| *at == 0 || !name[..*at].ends_with(char::is_alphanumeric);
        let mut places = name.match_indices(word).map(|(at, _)| at);
        score += match places.clone().find(starts) {
            Some(at) => at,
            None => places.next()? + 100,
        };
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
                let overlaps = |c: &Command| c.place().overlaps(command.place());
                let twice = seen.iter().find(|(k, c)| *k == key && overlaps(c));
                assert!(twice.is_none(), "{key} is used by {command:?} and {twice:?}");
                seen.push((key, *command));
            }
        }
        let map = Keymap::default();
        let undo = Shortcut::pressed("z", true, false, false).unwrap();
        assert_eq!(map.find(&undo, Place::Library), Some(Command::Undo));
        let slash = Shortcut::parse("\\").unwrap();
        assert_eq!(map.find(&slash, Place::Library), Some(Command::FilterBar));
        assert_eq!(map.find(&slash, Place::Develop), Some(Command::Before));
        assert_eq!(Command::Favourite9.favourite(), Some(8));
        assert_eq!(Command::Library.favourite(), None);
        assert_eq!(Command::for_workflow(4), Some(Command::Workflow5));
        assert_eq!(Command::Workflow5.workflow(), Some(4));
        assert_eq!((Command::for_workflow(5), Command::NewWorkflow.workflow()), (None, None));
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
        assert_eq!(map.find(&key, Place::Develop), Some(Command::AutoTone));
        assert!(map.keys(Command::Crop).is_empty());
        map.save(&path).unwrap();
        assert_eq!(Keymap::load(&path), map);
        map.restore(Command::Crop);
        assert_eq!(map.find(&key, Place::Develop), Some(Command::Crop));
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

    #[test]
    fn shift_with_a_key_that_marks_photos_means_nothing_else() {
        // Together they go on to the next photo.
        let keymap = Keymap::default();
        for command in Command::ALL.iter().filter(|c| c.is_culling()) {
            for keys in keymap.keys(*command) {
                let shifted = Shortcut { shift: true, ..keys.clone() };
                assert_eq!(keymap.find(&shifted, Place::Anywhere), None, "{shifted} is taken");
            }
        }
    }
}
