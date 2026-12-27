//! Doing things to many photos: single actions, and workflows that do several of
//! them in a row.

use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use pm_ai::Skill;
use pm_catalog::{CollectionId, Flag, Label, PhotoId, Source};
use pm_edit::{Local, Mask, Patch, Settings, Shape, Slider, UprightMode, WhiteBalance};
use pm_engine::Photo;
use pm_export::{ExportOptions, ExportPreset};
use pm_preset::Preset;
use serde::{Deserialize, Serialize};

use super::ai::Then;
use super::exports::Planned;
use super::library::{Done, Since};
use super::{Action, Again, Change, Dialog, LeftTab, Model, Offer, Screen, Shot, keyword_paths};
use crate::commands::Command;
use crate::flow::count;

/// How much noise to take out of photos.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Noise {
    /// More of it where there is more.
    pub by_iso: bool,
    /// In percent. When it goes by the ISO, 50 is the usual strength.
    pub amount: f32,
    /// Photos below this ISO are left alone.
    pub from: u32,
}

impl Default for Noise {
    fn default() -> Self {
        Self { by_iso: true, amount: 50.0, from: 800 }
    }
}

impl Noise {
    /// What there is to choose from for `from`.
    pub const FROM: [(u32, &'static str); 6] = [
        (0, "All of them"),
        (400, "ISO 400 and up"),
        (800, "ISO 800 and up"),
        (1600, "ISO 1600 and up"),
        (3200, "ISO 3200 and up"),
        (6400, "ISO 6400 and up"),
    ];

    /// The amount for a photo, or nothing if it is to be left alone.
    pub fn amount_at(&self, iso: Option<u32>) -> Option<f32> {
        if iso.unwrap_or(0) < self.from {
            return None;
        }
        if !self.by_iso {
            return Some(self.amount.round());
        }
        // Noise grows with the square root of the ISO, and so do the steps.
        let stops = (iso.unwrap_or(800).max(50) as f32 / 800.0).log2();
        Some(((40.0 + 10.0 * stops) * self.amount / 50.0).clamp(5.0, 100.0).round())
    }
}

/// One thing that a workflow does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    AutoTone,
    /// As bright as the photo that is on screen when it starts.
    MatchLight,
    Straighten,
    FixLens,
    Denoise(Noise),
    /// How strongly, in percent.
    LiftSubject(f32),
    DeepenSky(f32),
    SoftenBackground(f32),
    /// Warmer in percent of the temperature, and more magenta.
    WhiteBalance {
        warmer: f32,
        tint: f32,
    },
    Preset {
        id: String,
        /// To say what is missing, should it be gone one day.
        name: String,
        amount: f32,
    },
    BlackAndWhite,
    /// Whatever settings were copied last.
    Paste,
    Stars(u8),
    Flag(Flag),
    Label(Label),
    Keywords(String),
    /// Puts them into a collection. The name says what is missing, should it be gone.
    Collect {
        id: CollectionId,
        name: String,
    },
    /// By the name of an export preset.
    Export(String),
}

/// What a step is about, for its picture and the list to choose from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    AutoTone,
    MatchLight,
    Straighten,
    FixLens,
    Denoise,
    LiftSubject,
    DeepenSky,
    SoftenBackground,
    WhiteBalance,
    Preset,
    BlackAndWhite,
    Paste,
    Stars,
    Flag,
    Label,
    Keywords,
    Collect,
    Export,
}

impl StepKind {
    pub const ALL: [Self; 18] = [
        Self::AutoTone,
        Self::MatchLight,
        Self::WhiteBalance,
        Self::Straighten,
        Self::FixLens,
        Self::Denoise,
        Self::LiftSubject,
        Self::DeepenSky,
        Self::SoftenBackground,
        Self::Preset,
        Self::BlackAndWhite,
        Self::Paste,
        Self::Stars,
        Self::Flag,
        Self::Label,
        Self::Keywords,
        Self::Collect,
        Self::Export,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::AutoTone => "Auto tone",
            Self::MatchLight => "Match light",
            Self::Straighten => "Straighten",
            Self::FixLens => "Fix lens",
            Self::Denoise => "Denoise",
            Self::LiftSubject => "Lift subject",
            Self::DeepenSky => "Deepen sky",
            Self::SoftenBackground => "Lens blur",
            Self::WhiteBalance => "White balance",
            Self::Preset => "Preset",
            Self::BlackAndWhite => "Black and white",
            Self::Paste => "Paste settings",
            Self::Stars => "Stars",
            Self::Flag => "Flag",
            Self::Label => "Colour label",
            Self::Keywords => "Keywords",
            Self::Collect => "Add to collection",
            Self::Export => "Export",
        }
    }
}

const FLAGS: [(Flag, &str); 3] =
    [(Flag::Picked, "Pick"), (Flag::None, "No flag"), (Flag::Rejected, "Reject")];
const AMOUNTS: [f32; 5] = [25.0, 50.0, 75.0, 100.0, 125.0];
/// How strongly to lift a subject and the like.
const LEVELS: [(&str, f32); 4] =
    [("Gently", 60.0), ("As usual", 100.0), ("Strongly", 140.0), ("Very strongly", 180.0)];
/// Warmer or cooler, in percent.
const WARMTHS: [(&str, f32); 4] =
    [("A little warmer", 4.0), ("Warmer", 10.0), ("A little cooler", -4.0), ("Cooler", -10.0)];
/// Ways to remove noise, for a step.
const STRENGTHS: [(&str, bool, f32); 6] = [
    ("Match the ISO", true, 50.0),
    ("ISO, gently", true, 35.0),
    ("ISO, strongly", true, 70.0),
    ("25", false, 25.0),
    ("50", false, 50.0),
    ("75", false, 75.0),
];

/// What can be set about a step.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub choices: Vec<String>,
    pub choice: Option<usize>,
    pub more: Vec<String>,
    pub more_choice: Option<usize>,
    pub text: Option<String>,
    /// Why it cannot be done as it is.
    pub problem: String,
}

impl Step {
    pub fn kind(&self) -> StepKind {
        match self {
            Self::AutoTone => StepKind::AutoTone,
            Self::MatchLight => StepKind::MatchLight,
            Self::Straighten => StepKind::Straighten,
            Self::FixLens => StepKind::FixLens,
            Self::Denoise(_) => StepKind::Denoise,
            Self::LiftSubject(_) => StepKind::LiftSubject,
            Self::DeepenSky(_) => StepKind::DeepenSky,
            Self::SoftenBackground(_) => StepKind::SoftenBackground,
            Self::WhiteBalance { .. } => StepKind::WhiteBalance,
            Self::Preset { .. } => StepKind::Preset,
            Self::BlackAndWhite => StepKind::BlackAndWhite,
            Self::Paste => StepKind::Paste,
            Self::Stars(_) => StepKind::Stars,
            Self::Flag(_) => StepKind::Flag,
            Self::Label(_) => StepKind::Label,
            Self::Keywords(_) => StepKind::Keywords,
            Self::Collect { .. } => StepKind::Collect,
            Self::Export(_) => StepKind::Export,
        }
    }

    /// Whether it goes into the notes about a photo, and not into its settings.
    fn marks(&self) -> bool {
        matches!(
            self,
            Self::Stars(_)
                | Self::Flag(_)
                | Self::Label(_)
                | Self::Keywords(_)
                | Self::Collect { .. }
        )
    }

    /// The step in a few words, such as "4 stars".
    pub fn text(&self) -> String {
        match self {
            Self::Preset { name, .. } if !name.is_empty() => name.clone(),
            Self::Stars(0) => "No stars".into(),
            Self::Stars(1) => "1 star".into(),
            Self::Stars(n) => format!("{n} stars"),
            Self::Flag(flag) => {
                FLAGS.iter().find(|(f, _)| f == flag).map_or("", |(_, name)| name).into()
            }
            Self::Collect { name, .. } if !name.is_empty() => format!("Add to “{name}”"),
            Self::Export(name) if !name.is_empty() => format!("Export “{name}”"),
            Self::Label(Label::None) => "No label".into(),
            Self::Label(label) => format!("{} label", label.name()),
            other => other.kind().label().into(),
        }
    }

    /// The models that have to be there for it.
    fn skills(&self) -> Vec<Skill> {
        let shape = match self {
            Self::Denoise(noise) if noise.amount > 0.0 => return vec![Skill::Denoise],
            Self::LiftSubject(_) => Shape::Subject,
            Self::DeepenSky(_) => Shape::Sky,
            Self::SoftenBackground(_) => return pm_ai::skills(&pm_edit::Find::Depth).to_vec(),
            _ => return Vec::new(),
        };
        shape.find().map(|find| pm_ai::skills(&find).to_vec()).unwrap_or_default()
    }
}

/// A step together with all that it needs, ready to be done to any photo.
#[derive(Clone, Debug, PartialEq)]
pub enum Deed {
    AutoTone,
    MatchLight,
    Straighten,
    FixLens,
    Denoise(Noise),
    Preset(Box<Preset>, f32),
    Paste(Patch),
    /// Black and white, or back to colour.
    Grey(bool),
    /// Added once, however often it is done.
    Mask(Box<Mask>),
    /// Takes it away again, unless somebody has worked on it since.
    Unmask(Box<Mask>),
    Blur(f32),
    /// Warmer in percent, and more magenta.
    WhiteBalance(f32, f32),
}

impl Deed {
    /// Whether it depends on what is in the picture.
    pub fn looks(&self) -> bool {
        // What the camera chose as white is in the RAW as well.
        matches!(
            self,
            Self::AutoTone | Self::MatchLight | Self::Straighten | Self::WhiteBalance(..)
        )
    }

    /// The settings with this done. Without the photo, what depends on it is
    /// left as it is. `light` is how bright the photo to match is.
    pub fn apply(
        &self,
        now: &Settings,
        shot: &Shot,
        photo: Option<&Photo>,
        light: Option<f32>,
    ) -> Settings {
        let mut new = now.clone();
        match (self, photo) {
            (Self::AutoTone, Some(photo)) => new = photo.auto_light(now),
            (Self::MatchLight, Some(photo)) => {
                if let Some(light) = light {
                    new = photo.match_light(now, light);
                }
            }
            (Self::Straighten, Some(photo)) => {
                (new.upright.mode, new.upright.angles) = (UprightMode::Level, None);
                photo.measure_upright(&mut new);
            }
            (Self::AutoTone | Self::MatchLight | Self::Straighten, None) => {}
            (Self::FixLens, _) => (new.lens_corrections, new.remove_fringes) = (true, true),
            (Self::Denoise(noise), _) => {
                if let Some(amount) = noise.amount_at(shot.iso).filter(|_| !shot.finished) {
                    new.denoise = amount;
                }
            }
            (Self::Preset(preset, amount), _) => {
                new = preset.apply(now, amount / 100.0, shot.iso);
            }
            (Self::Paste(patch), _) => new = patch.carry(now, None),
            (Self::Grey(on), _) => {
                new.monochrome = *on;
                if !on {
                    new.profile = None;
                }
            }
            (Self::Mask(mask), _) => {
                match new.masks.iter_mut().find(|m| m.name == mask.name) {
                    // One that somebody has worked on since is theirs, and stays.
                    Some(old) if old.adjust == mask.adjust => old.amount = mask.amount,
                    Some(_) => {}
                    None => new.masks.push((**mask).clone()),
                }
                new = new.sanitised();
            }
            (Self::Unmask(mask), _) => {
                new.masks.retain(|m| m.name != mask.name || m.adjust != mask.adjust);
            }
            (Self::Blur(amount), _) => new.blur_amount = *amount,
            (Self::WhiteBalance(warmer, tint), _) => {
                if let Some(light) = now.white_balance.or(photo.map(Photo::as_shot)) {
                    let (low, high) = Slider::Temperature.range();
                    let (least, most) = Slider::Tint.range();
                    let kelvin = (light.kelvin * (1.0 + warmer / 100.0)).clamp(low, high);
                    new.white_balance = Some(WhiteBalance {
                        kelvin: (kelvin / 10.0).round() * 10.0,
                        tint: (light.tint + tint).clamp(least, most).round(),
                    });
                }
            }
        }
        // A tilt that was not known yet, for example from a preset.
        if let Some(photo) = photo {
            photo.measure_upright(&mut new);
        }
        new
    }
}

fn mask(name: &str, shape: Shape, amount: f32, adjust: Local) -> Box<Mask> {
    let parts = vec![shape.into()];
    Box::new(Mask { name: name.into(), amount, parts, adjust, ..Mask::default() })
}

fn lifted_subject(amount: f32) -> Box<Mask> {
    let adjust = Local { exposure: 0.35, shadows: 12.0, clarity: 6.0, ..Local::default() };
    mask("Lifted subject", Shape::Subject, amount, adjust)
}

fn deeper_sky(amount: f32) -> Box<Mask> {
    let adjust = Local {
        exposure: -0.35,
        highlights: -30.0,
        dehaze: 12.0,
        saturation: 8.0,
        ..Local::default()
    };
    mask("Deeper sky", Shape::Sky, amount, adjust)
}

impl StepKind {
    /// The command that does the same, if there is one.
    pub fn command(self) -> Option<Command> {
        Some(match self {
            Self::AutoTone => Command::AutoTone,
            Self::MatchLight => Command::MatchLight,
            Self::Straighten => Command::Straighten,
            Self::FixLens => Command::LensFix,
            Self::Denoise => Command::RemoveNoise,
            Self::LiftSubject => Command::LiftSubject,
            Self::DeepenSky => Command::DeepenSky,
            Self::SoftenBackground => Command::SoftenBackground,
            Self::BlackAndWhite => Command::BlackAndWhite,
            _ => return None,
        })
    }

    /// How it is taken away again, in words and as something to do, where that can be
    /// told apart from what else was done to a photo.
    pub fn undoing(self) -> Option<(&'static str, Deed)> {
        Some(match self {
            Self::Denoise => {
                ("Remove denoise", Deed::Denoise(Noise { by_iso: false, amount: 0.0, from: 0 }))
            }
            Self::LiftSubject => ("Remove lifted subject", Deed::Unmask(lifted_subject(0.0))),
            Self::DeepenSky => ("Remove deeper sky", Deed::Unmask(deeper_sky(0.0))),
            Self::SoftenBackground => ("Remove lens blur", Deed::Blur(0.0)),
            _ => return None,
        })
    }
}

/// Several things in a row, on their way to some photos.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub name: String,
    pub kind: Option<StepKind>,
    pub deeds: Vec<Deed>,
    pub photos: Vec<PhotoId>,
    /// The photo whose light the others are to have.
    pub reference: Option<PhotoId>,
    /// Have the models do their part right away.
    pub prepare: bool,
    /// The number of its step in the list of what can be undone.
    pub batch: u64,
    /// The batch that this is the rest of.
    pub goes_on: Option<u64>,
    /// What to make of the photos once all else is done.
    pub exports: Vec<ExportOptions>,
    /// Stars, labels and so on, which a photo gets once it has been worked on.
    pub marks: Vec<Step>,
    /// The same, but only once all of its files are there.
    pub seals: Vec<Step>,
    /// The stars, flags and labels that the photos had at the start.
    pub found: Arc<HashMap<PhotoId, (u8, Flag, Label)>>,
    pub spared: Spared,
    /// What was asked for, to do it once more if it goes wrong.
    pub wish: Wish,
}

/// How many of the photos were left alone, and why.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spared {
    pub rejected: usize,
    pub edited: usize,
}

impl Spared {
    /// What to add about them to a message.
    pub fn text(self) -> String {
        match (self.rejected, self.edited) {
            (0, 0) => String::new(),
            (rejected, 0) => format!(", {rejected} rejected left out"),
            (0, edited) => format!(", {edited} left alone as they were edited already"),
            (rejected, edited) => {
                format!(", {rejected} rejected and {edited} already edited left out")
            }
        }
    }
}

impl Run {
    /// Whether this is not about one photo by itself, and then whether it is part of
    /// an import.
    pub fn together(&self) -> Option<bool> {
        (self.wish.arrives || self.photos.len() > 1).then_some(self.wish.arrives)
    }

    pub fn looks(&self) -> bool {
        self.deeds.iter().any(Deed::looks)
    }

    pub fn matches_light(&self) -> bool {
        self.deeds.contains(&Deed::MatchLight)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Workflow {
    pub name: String,
    pub steps: Vec<Step>,
    /// Leaves photos alone that somebody has worked on.
    pub only_unedited: bool,
    /// Leaves out rejected photos, unless there are no others.
    pub skip_rejected: bool,
}

impl Default for Workflow {
    fn default() -> Self {
        Self { name: String::new(), steps: Vec::new(), only_unedited: false, skip_rejected: true }
    }
}

impl Workflow {
    /// Its steps on one line.
    pub fn about(&self) -> String {
        let steps: Vec<String> = self.steps.iter().map(Step::text).collect();
        steps.join(", ")
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkflowList {
    pub workflows: Vec<Workflow>,
}

impl Default for WorkflowList {
    /// Something to start from, and to see what a workflow is.
    fn default() -> Self {
        let flow = |name: &str, only_unedited, steps: &[Step]| Workflow {
            name: name.into(),
            steps: steps.to_vec(),
            only_unedited,
            ..Workflow::default()
        };
        Self {
            workflows: vec![
                flow("First look", true, &[Step::AutoTone, Step::Straighten]),
                flow(
                    "Night and high ISO",
                    true,
                    &[Step::AutoTone, Step::Denoise(Noise::default())],
                ),
                // Comes after everything else, so it leaves the light as it is.
                flow(
                    "Portrait finish",
                    false,
                    &[Step::LiftSubject(100.0), Step::SoftenBackground(100.0)],
                ),
                flow(
                    "Ready to share",
                    false,
                    &[Step::Export("Web, 2048 pixels".into()), Step::Label(Label::Green)],
                ),
            ],
        }
    }
}

/// Some steps were only a name before their strength could be chosen.
fn with_levels(mut list: serde_json::Value) -> serde_json::Value {
    let flows = list.get_mut("workflows").and_then(|f| f.as_array_mut());
    let steps = flows.into_iter().flatten().filter_map(|f| f.get_mut("steps")?.as_array_mut());
    for step in steps.flatten() {
        if let Some(name @ ("LiftSubject" | "DeepenSky" | "SoftenBackground")) = step.as_str() {
            *step = serde_json::json!({ name: 100.0 });
        }
    }
    list
}

impl WorkflowList {
    fn path(data: &Path) -> PathBuf {
        data.join("workflows.json")
    }

    /// A file that cannot be read is put aside, as someone may want it back.
    pub fn load(data: &Path) -> Self {
        let path = Self::path(data);
        let Ok(text) = std::fs::read(&path) else { return Self::default() };
        let read = |text| serde_json::from_value(with_levels(serde_json::from_slice(text)?));
        read(&text).unwrap_or_else(|_: serde_json::Error| {
            let _ = std::fs::rename(&path, path.with_extension("damaged.json"));
            Self::default()
        })
    }

    pub fn save(&self, data: &Path) -> Result<()> {
        pm_catalog::write_whole(&Self::path(data), &serde_json::to_vec_pretty(self)?)
    }
}

/// A workflow that is being put together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkflowForm {
    /// The one that is being changed, or a new one.
    pub at: Option<usize>,
    pub workflow: Workflow,
    /// What it was like when the form was opened.
    pub was: Workflow,
    /// Goes up when the name has to be filled in.
    pub round: u64,
}

/// What was done last, to do again.
#[derive(Clone, Debug, PartialEq)]
pub enum Last {
    Steps(Wish),
    Change(String, Change),
    Preset(String),
}

/// What somebody wants to be done to photos.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Wish {
    pub name: String,
    pub steps: Vec<Step>,
    pub prepare: bool,
    pub only_unedited: bool,
    /// Leaves out rejected photos, unless there are no others.
    pub skip_rejected: bool,
    /// These photos, instead of those that are selected.
    pub photos: Option<Vec<PhotoId>>,
    /// The one whose light the others are to have, if it is not the one on screen.
    pub reference: Option<PhotoId>,
    /// The rest of an export. The steps are only for what comes after it.
    #[serde(default)]
    pub planned: Option<Box<Planned>>,
    /// Part of an import, so nobody has worked on the photos yet after it.
    #[serde(default)]
    pub arrives: bool,
    /// The batch that this is the rest of.
    #[serde(skip)]
    pub goes_on: Option<u64>,
}

impl Wish {
    fn of(step: Step) -> Self {
        Self {
            name: step.kind().label().into(),
            prepare: true,
            skip_rejected: !step.marks(),
            steps: vec![step],
            ..Self::default()
        }
    }

    /// Makes the files that are missing, then does the rest.
    pub fn of_rest(name: String, seals: Vec<Step>, planned: Planned) -> Self {
        Self { name, steps: seals, planned: Some(Box::new(planned)), ..Self::default() }
    }

    /// What there is to do of it another day, if it is known to which photos.
    pub fn for_later(&self) -> Option<Again> {
        let photos = self.photos.clone().filter(|photos| !photos.is_empty())?;
        Some(Again { wish: Self { photos: None, ..self.clone() }, photos, ..Again::default() })
    }

    /// The same without what has been done to the photos themselves.
    pub fn only_files(mut self) -> Self {
        let is_export = |s: &Step| s.kind() == StepKind::Export;
        let last = self.steps.iter().rposition(is_export).unwrap_or(0);
        let mut at = 0;
        self.steps.retain(|step| {
            at += 1;
            is_export(step) || (at > last && step.marks())
        });
        // By now all of them are edited.
        self.only_unedited = false;
        self
    }

    fn of_workflow(flow: Workflow, photos: Option<Vec<PhotoId>>) -> Self {
        Self {
            name: flow.name,
            steps: flow.steps,
            prepare: true,
            only_unedited: flow.only_unedited,
            skip_rejected: flow.skip_rejected,
            photos,
            ..Self::default()
        }
    }
}

/// How many photos the noise form is about, and what it would do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NoiseCount {
    pub all: usize,
    pub changed: usize,
    /// No RAW, so there is nothing that the model knows about.
    pub finished: usize,
    /// The lowest and the highest ISO of those that change.
    pub isos: Option<RangeInclusive<u32>>,
}

// Doing it.
impl Model {
    /// Does one thing to the photos that actions are for.
    pub(super) fn act_on_photos(&mut self, step: Step) {
        self.carry_out(Wish::of(step));
    }

    /// Finds out what is needed for some steps, and starts them.
    pub fn carry_out(&mut self, wish: Wish) {
        self.carry_on(wish, Spared::default());
    }

    /// The same when some photos have been left out already.
    fn carry_on(&mut self, wish: Wish, mut spared: Spared) {
        self.finish_drag();
        self.finish_draft();
        let mut photos = wish.photos.clone().unwrap_or_else(|| self.targets());
        if photos.is_empty() {
            return self.say("There is no photo to do this to");
        }
        if let Some(missing) = self.missing_of(&wish.steps).first().copied() {
            let (waits, then) = (wish.arrives, Then::Carry(Box::new(wish)));
            if waits && self.ai.is_coming(missing) {
                // Nobody is asked, as this goes on by itself.
                return self.wait_for(missing, then);
            }
            self.has_or_ask(missing, then);
            return;
        }
        // The one on screen gives the light, unless nothing else is selected.
        let matches = wish.steps.contains(&Step::MatchLight);
        let current = self.current().filter(|id| photos.contains(id));
        let reference = wish.reference.or(current).or(photos.first().copied());
        let reference = reference.filter(|_| matches);
        if matches && photos.len() < 2 && wish.reference.is_none() {
            return self.say(
                "Select several photos in the library. They become as bright as the current one.",
            );
        }
        let asked = photos.len();
        if wish.skip_rejected {
            photos = self.without_rejected(photos);
            spared.rejected += asked - photos.len();
        }
        if wish.only_unedited {
            let all = photos.clone();
            photos.retain(|id| !self.is_changed(*id));
            spared.edited = all.len() - photos.len();
            if photos.is_empty() {
                let name = &wish.name;
                let text = match all.len() {
                    1 => format!("“{name}” leaves this photo alone, as it is edited already"),
                    _ => format!("“{name}” leaves these photos alone, as all are edited already"),
                };
                let wish = Wish { only_unedited: false, photos: None, ..wish };
                let again = Again { wish, photos: all, ..Default::default() };
                let offer = Some(Offer::DoAnyway(Box::new(again)));
                return self.actions.push(Action::Say { text, offer });
            }
        }
        let (deeds, exports) = match &wish.planned {
            Some(planned) => (Vec::new(), planned.outputs.clone()),
            None => match self.prepared(&wish.steps, &photos) {
                Ok(ready) => ready,
                Err(problem) => return self.actions.push(Action::Warn(problem)),
            },
        };
        // What comes after the exports says that they are done.
        let last = wish.steps.iter().rposition(|s| s.kind() == StepKind::Export);
        let last = if wish.planned.is_some() { 0 } else { last.unwrap_or(wish.steps.len()) };
        let (before, after) = wish.steps.split_at(last);
        let marks = |steps: &[Step]| steps.iter().filter(|s| s.marks()).cloned().collect();
        let (marks, seals): (Vec<Step>, Vec<Step>) = (marks(before), marks(after));
        // Alone, matching has nothing to do to the photo that is matched.
        if let ([Deed::MatchLight], [], Some(id)) = (&deeds[..], &marks[..], reference) {
            photos.retain(|p| *p != id);
        }
        let again = Wish { photos: None, reference: None, goes_on: None, ..wish.clone() };
        if wish.planned.is_none() {
            self.last_action = Some(Last::Steps(Wish { arrives: false, ..again.clone() }));
        }
        // Whoever has selected nothing but rejected photos means those.
        let skip_rejected = again.skip_rejected && !photos.iter().any(|id| self.is_rejected(*id));
        let again = Wish { skip_rejected, ..again };
        let kind = match &wish.steps[..] {
            [only] => Some(only.kind()),
            _ => None,
        };
        let run = Run {
            name: wish.name,
            kind,
            deeds,
            photos,
            reference,
            prepare: wish.prepare,
            batch: 0,
            goes_on: wish.goes_on,
            exports,
            marks,
            seals,
            found: Arc::default(),
            spared,
            wish: again,
        };
        if !run.exports.is_empty() {
            // Where to is asked before anything is done.
            return self.actions.push(Action::Run(Box::new(run)));
        }
        let edits = !run.deeds.is_empty();
        let run = self.begin(run);
        if edits {
            self.actions.push(Action::Run(Box::new(run)));
        }
    }

    /// Does what takes no time at once. The rest is for the background.
    pub fn begin(&mut self, mut run: Run) -> Run {
        self.finish_pending();
        self.dirty = true;
        if run.looks() || !run.seals.is_empty() {
            let of =
                |id: &PhotoId| self.library.photo(*id).map(|p| (*id, (p.rating, p.flag, p.label)));
            run.found = Arc::new(run.photos.iter().filter_map(of).collect());
        }
        if run.deeds.is_empty() && run.seals.is_empty() {
            if let Some(step) = self.take_notes(&run.name, &run.marks, &run.photos) {
                self.log.add(Done::Library(step));
                if run.exports.is_empty() {
                    let text = done_text(&run.name, run.photos.len()) + &run.spared.text();
                    self.offer_undo(text);
                }
            }
            return run;
        }
        // The rest of something becomes one step to undo with what there was of it.
        let goes_on = run.goes_on.filter(|batch| !self.log.is_undone(*batch));
        run.batch = goes_on.unwrap_or_else(|| self.next_batch());
        // If all that is left are its files, something else may still go on with the edits.
        let since = if run.deeds.is_empty() { None } else { self.changed_since.remove(&run.batch) };
        let since = since.unwrap_or_default();
        self.log.go_on(run.batch, &run.name).arrives |= run.wish.arrives;
        if run.looks() {
            self.changed_since.insert(run.batch, Since { only: None, ..since });
        } else {
            let notes = self.take_notes(&run.name, &run.marks, &run.photos);
            add_notes(&mut self.log.batch(run.batch, &run.name).notes, notes);
            if !run.deeds.is_empty() {
                self.do_deeds(&run);
                run.deeds.clear();
            }
        }
        run
    }

    /// Gives a photo its stars, labels and so on, now that it has been worked on.
    pub fn mark_worked(&mut self, run: &Run, photo: PhotoId) {
        self.mark_later(run, &run.marks, photo);
    }

    /// The same once all files that were to be made of it are there.
    pub fn mark_exported(&mut self, run: &Run, photo: PhotoId) {
        self.mark_later(run, &run.seals, photo);
    }

    fn mark_later(&mut self, run: &Run, steps: &[Step], photo: PhotoId) {
        // What was given by hand in the meantime counts for more.
        let Some(now) = self.library.photo(photo) else { return };
        let was = run.found.get(&photo).copied().unwrap_or((now.rating, now.flag, now.label));
        let still = |step: &&Step| match step {
            Step::Stars(_) => now.rating == was.0,
            Step::Flag(_) => now.flag == was.1,
            Step::Label(_) => now.label == was.2,
            _ => true,
        };
        let steps: Vec<Step> = steps.iter().filter(still).cloned().collect();
        let Some(step) = self.take_notes(&run.name, &steps, &[photo]) else { return };
        add_notes(&mut self.log.batch(run.batch, &run.name).notes, Some(step));
        self.refresh();
        self.dirty = true;
    }

    /// Does what needs no look at the photos to all of them.
    fn do_deeds(&mut self, run: &Run) {
        let change = Change::Deeds { label: run.name.clone(), deeds: Arc::new(run.deeds.clone()) };
        self.pending.extend(run.photos.iter().map(|id| (*id, run.batch, change.clone())));
        self.work_through(40);
        // In Develop everyone can see it.
        if run.photos.len() > 1 || self.screen != Screen::Develop {
            let text = done_text(&run.name, run.photos.len()) + &run.spared.text();
            let offer = Some(Offer::UndoBatch(run.batch));
            self.actions.push(Action::Say { text, offer });
        }
    }

    /// Looks up everything that the steps refer to, to do them to these photos.
    fn prepared(
        &self,
        steps: &[Step],
        photos: &[PhotoId],
    ) -> Result<(Vec<Deed>, Vec<ExportOptions>), String> {
        let mut deeds = Vec::new();
        let mut exports: Vec<ExportPreset> = Vec::new();
        for step in steps {
            deeds.push(match step {
                Step::AutoTone => Deed::AutoTone,
                Step::MatchLight => Deed::MatchLight,
                Step::Straighten => Deed::Straighten,
                Step::FixLens => Deed::FixLens,
                Step::Denoise(noise) => Deed::Denoise(*noise),
                Step::LiftSubject(amount) => Deed::Mask(lifted_subject(*amount)),
                Step::DeepenSky(amount) => Deed::Mask(deeper_sky(*amount)),
                Step::SoftenBackground(amount) => Deed::Blur((0.4 * amount).round().min(100.0)),
                Step::WhiteBalance { warmer, tint } => Deed::WhiteBalance(*warmer, *tint),
                Step::Preset { id, name, amount } => match self.presets.find(id) {
                    Some(entry) => Deed::Preset(Box::new(entry.preset.clone()), *amount),
                    None => return Err(format!("The preset “{name}” is not there any more.")),
                },
                Step::BlackAndWhite => Deed::Grey(true),
                Step::Paste => match &self.copied {
                    Some(patch) => Deed::Paste(patch.clone()),
                    None => return Err("Copy the settings of a photo first".into()),
                },
                Step::Export(name) => {
                    match self.exports.presets.iter().find(|p| p.name == *name) {
                        Some(preset) => exports.push(preset.clone()),
                        None => {
                            return Err(format!(
                                "The export preset “{name}” is not there any more."
                            ));
                        }
                    }
                    continue;
                }
                Step::Collect { id, name } => {
                    if !self.takes_photos(&Source::Collection(*id)) {
                        return Err(format!("The collection “{name}” is not there any more."));
                    }
                    continue;
                }
                Step::Stars(_) | Step::Flag(_) | Step::Label(_) | Step::Keywords(_) => continue,
            });
        }
        self.keep_in_place(&mut exports, photos);
        Ok((deeds, exports.into_iter().map(|p| p.options).collect()))
    }

    /// Rates, flags and so on, all at once.
    fn take_notes(
        &mut self,
        name: &str,
        steps: &[Step],
        photos: &[PhotoId],
    ) -> Option<pm_catalog::Step> {
        self.library.step(name, |library| {
            for step in steps {
                match step {
                    Step::Stars(stars) => library.change_all(photos, |p| p.rating = *stars),
                    Step::Flag(flag) => library.change_all(photos, |p| p.flag = *flag),
                    Step::Label(label) => library.change_all(photos, |p| p.label = *label),
                    Step::Collect { id, .. } => library.collect(*id, photos, true),
                    Step::Keywords(typed) => {
                        for path in keyword_paths(typed) {
                            if let Some(keyword) = library.add_keyword(&path) {
                                library.tag(photos, keyword, true);
                            }
                        }
                    }
                    _ => {}
                }
            }
        })
    }

    /// A photo has changed. Batches that were asked for earlier do not get to
    /// overwrite that when they come to it.
    pub(super) fn keep_from_batches(&mut self, id: PhotoId, before: &Settings) {
        for since in self.changed_since.values_mut() {
            if since.only.as_ref().is_none_or(|only| only.contains(&id)) {
                since.before.entry(id).or_insert_with(|| before.clone());
            }
        }
    }

    fn next_batch(&mut self) -> u64 {
        self.batches += 1;
        self.batches
    }

    /// A batch has been stopped before it came to these photos. What is done to them by
    /// hand until it goes on still has to win.
    pub fn put_off(&mut self, batch: u64, photos: &[PhotoId]) {
        if let Some(since) = self.changed_since.get_mut(&batch) {
            since.only = Some(photos.iter().copied().collect());
        }
    }

    /// Nobody can go on with it any more.
    pub fn give_up(&mut self, again: &Again) {
        if let Some(batch) = again.wish.goes_on {
            self.changed_since.remove(&batch);
        }
    }

    /// Adds what has to be known about these photos if it goes on another day.
    pub fn with_before(&self, again: Again) -> Again {
        let since = again.wish.goes_on.and_then(|batch| self.changed_since.get(&batch));
        let of = |id: &PhotoId| Some((*id, since?.before.get(id)?.clone()));
        Again { before: again.photos.iter().filter_map(of).collect(), ..again }
    }

    /// The other way round, on that other day.
    pub fn take_up(&mut self, mut again: Again) -> Again {
        let batch = self.next_batch();
        let only = Some(again.photos.iter().copied().collect());
        let before = std::mem::take(&mut again.before).into_iter().collect();
        self.changed_since.insert(batch, Since { only, before });
        again.wish.goes_on = Some(batch);
        again
    }

    /// Settings that were worked out in the background, starting from `base`.
    /// Says no if somebody has changed the photo since, or is at it right now.
    pub fn worked_out(
        &mut self,
        batch: u64,
        label: &str,
        id: PhotoId,
        base: &Settings,
        new: Settings,
        together: Option<bool>,
    ) -> bool {
        if !self.load_document(id) {
            return true;
        }
        let by_hand = self.is_worked_on(id);
        let Some(document) = self.documents.get_mut(&id) else { return true };
        if document.history.now != *base || !document.history.is_committed() {
            return false;
        }
        let before = self.changed_since.get(&batch).and_then(|since| since.before.get(&id));
        document.history.now = match before {
            // Masks that were made meanwhile join those that this has added.
            Some(before) => Patch::difference(before, base).carry(&new, Some(before)),
            None => new,
        };
        if document.history.commit(label, "", false) {
            let at = document.history.position();
            self.log.batch(batch, label).photos.push((id, at));
            self.save(id);
            self.dirty = true;
            if let Some(arrives) = together.filter(|_| !by_hand) {
                self.library.note_look(id, arrives);
            }
        }
        true
    }

    /// How many photos a batch has changed. One that did nothing at all is not
    /// something to undo.
    pub fn close_batch(&mut self, batch: u64) -> usize {
        if self.changed_since.get(&batch).is_some_and(|since| since.only.is_none()) {
            self.changed_since.remove(&batch);
        }
        self.log.close(batch)
    }

    /// The same while there is more to come of it.
    pub fn count_batch(&mut self, batch: u64) -> usize {
        self.log.close(batch)
    }

    /// Takes a batch back, however long ago it was. Photos that were changed
    /// since stay as they are.
    pub fn undo_batch(&mut self, batch: u64) {
        self.finish_pending();
        match self.log.take(batch) {
            Some(done) => _ = self.retrace_done(done, false, false),
            None if self.log.is_undone(batch) => self.say("That was undone already"),
            None => self.say(
                "Too much has been done since to undo this in one go. \
                 Each photo still has it in its history.",
            ),
        }
        self.dirty = true;
    }

    pub(super) fn repeat_last(&mut self) {
        match self.last_action.clone() {
            None => self.say("Nothing was done to a photo yet that could be done again"),
            Some(Last::Steps(wish)) => self.carry_out(wish),
            Some(Last::Preset(id)) => self.apply_preset(&id),
            Some(Last::Change(_, change)) => {
                let targets = self.targets();
                self.change_many(&targets, &change);
            }
        }
    }

    /// The last action by name, if there was any.
    pub fn last_name(&self) -> String {
        match &self.last_action {
            None => String::new(),
            Some(Last::Steps(wish)) => wish.name.clone(),
            Some(Last::Change(name, _)) => name.clone(),
            Some(Last::Preset(id)) => {
                self.presets.find(id).map(|e| e.preset.name.clone()).unwrap_or_default()
            }
        }
    }

    /// Between colour and black and white. Several photos all become the same.
    pub(super) fn turn_grey(&mut self) {
        if let [only] = self.targets()[..] {
            if self.screen != Screen::Grid && self.can_edit() {
                return self.toggle_monochrome();
            }
            self.load_document(only);
        }
        if !self.settings().monochrome {
            return self.act_on_photos(Step::BlackAndWhite);
        }
        let change =
            Change::Deeds { label: "Colour".into(), deeds: Arc::new(vec![Deed::Grey(false)]) };
        self.edit_all(&change);
    }

    /// Whether some photos are still waiting for a change.
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Several photos are chosen, and all of them can be seen.
    pub fn shows_several(&self) -> bool {
        matches!(self.screen, Screen::Grid | Screen::Survey) && self.selection.len() > 1
    }

    /// The bar with things to do is over the photos. The list of actions has all of
    /// that too, so there is no need for both.
    pub fn has_selection_bar(&self) -> bool {
        let is_listed = self.left_panel && self.left_tab == LeftTab::Actions;
        self.shows_several() && !is_listed
    }

    /// What actions are for, in words.
    pub fn scope(&self) -> String {
        self.words_for(self.edit_targets())
    }

    /// The same without leaving anything out.
    pub fn whole_scope(&self) -> String {
        self.words_for((self.targets(), 0))
    }

    fn words_for(&self, (photos, left_out): (Vec<PhotoId>, usize)) -> String {
        match &photos[..] {
            [] => "No photo".into(),
            [only] if left_out == 0 => self.name_of(*only),
            some if left_out > 0 => {
                format!("{}, {left_out} rejected left out", count(some.len(), "photo"))
            }
            all => format!("{} selected photos", all.len()),
        }
    }
}

fn add_notes(notes: &mut Option<pm_catalog::Step>, more: Option<pm_catalog::Step>) {
    match (&mut *notes, more) {
        (Some(notes), Some(more)) => notes.append(more),
        (_, None) => {}
        (None, more) => *notes = more,
    }
}

/// Such as "Auto tone: 12 photos".
pub fn done_text(name: &str, count: usize) -> String {
    match count {
        1 => format!("{name}: 1 photo"),
        n => format!("{name}: {n} photos"),
    }
}

// Rejected photos, which hardly anyone wants to spend an hour on.
impl Model {
    /// How many of these are rejected. None if all of them are, as they are clearly
    /// meant then.
    pub fn rejected_among(&self, photos: &[PhotoId]) -> usize {
        let rejected = photos.iter().filter(|id| self.is_rejected(**id)).count();
        if rejected < photos.len() { rejected } else { 0 }
    }

    pub fn is_rejected(&self, id: PhotoId) -> bool {
        self.library.photo(id).is_some_and(|p| p.flag == Flag::Rejected)
    }

    pub(super) fn without_rejected(&self, mut photos: Vec<PhotoId>) -> Vec<PhotoId> {
        if self.rejected_among(&photos) > 0 {
            photos.retain(|id| !self.is_rejected(*id));
        }
        photos
    }

    /// How many photos the workflow in the form would be run on.
    pub fn form_photos(&self) -> usize {
        let photos = self.targets();
        if self.workflow_form.workflow.skip_rejected {
            self.without_rejected(photos).len()
        } else {
            photos.len()
        }
    }

    /// What is left of the photos that a dialog is about.
    pub(super) fn wanted(&self, photos: Vec<PhotoId>) -> Vec<PhotoId> {
        if self.skip_rejected { self.without_rejected(photos) } else { photos }
    }
}

// Removing noise.
impl Model {
    pub(super) fn open_noise(&mut self) {
        if self.targets().is_empty() {
            return;
        }
        if self.has_or_ask(Skill::Denoise, Then::Noise) {
            self.finish_drag();
            self.noise = self.usual_noise();
            self.noise_from = None;
            self.skip_rejected = true;
            // Whoever asks for this wants it done, but the next time the usual
            // choice counts again.
            if self.noise_count().changed == 0 {
                self.noise_from = Some(std::mem::take(&mut self.noise.from));
            }
            self.dialog = Some(Dialog::Noise);
        }
    }

    /// What was chosen by hand.
    pub fn usual_noise(&self) -> Noise {
        Noise { from: self.noise_from.unwrap_or(self.noise.from), ..self.noise }
    }

    pub fn choose_noise_from(&mut self, iso: u32) {
        (self.noise.from, self.noise_from) = (iso, None);
    }

    pub fn noise_count(&self) -> NoiseCount {
        let targets = self.wanted(self.targets());
        let mut count = NoiseCount { all: targets.len(), ..NoiseCount::default() };
        for id in targets {
            let shot = self.shot_of(id);
            if shot.finished {
                count.finished += 1;
            } else if self.noise.amount_at(shot.iso).is_some() {
                count.changed += 1;
                let Some(iso) = shot.iso else { continue };
                count.isos = Some(match count.isos.take() {
                    None => iso..=iso,
                    Some(range) => iso.min(*range.start())..=iso.max(*range.end()),
                });
            }
        }
        count
    }

    /// Learns how long this computer needs for one photo.
    pub fn noise_took(&mut self, seconds: f32) {
        self.noise_seconds = self.noise_seconds * 0.6 + seconds * 0.4;
        self.library.set_setting("noise_seconds", format!("{:.1}", self.noise_seconds));
    }

    pub fn remember_noise(&mut self) {
        let known = self.library.setting("noise_seconds").and_then(|s| s.parse::<f32>().ok());
        if let Some(seconds) = known.filter(|s| (0.5..600.0).contains(s)) {
            self.noise_seconds = seconds;
        }
    }

    pub fn start_noise(&mut self) {
        self.close_dialog();
        self.carry_out(Wish {
            prepare: self.noise_now,
            skip_rejected: self.skip_rejected,
            ..Wish::of(Step::Denoise(self.noise))
        });
    }

    /// Brings the noise back.
    pub fn clear_noise(&mut self) {
        self.close_dialog();
        let none = Noise { by_iso: false, amount: 0.0, from: 0 };
        self.carry_out(Wish {
            name: "Denoise removed".into(),
            prepare: false,
            // The button says that it is for all of them.
            skip_rejected: false,
            ..Wish::of(Step::Denoise(none))
        });
    }
}

// Workflows.
impl Model {
    /// Takes away what an action did to the selected photos.
    pub fn take_away(&mut self, kind: StepKind) {
        let Some((words, deed)) = kind.undoing() else { return };
        self.finish_drag();
        let change = Change::Deeds { label: words.into(), deeds: Arc::new(vec![deed]) };
        self.edit_all(&change);
    }

    pub fn run_workflow(&mut self, at: usize) {
        let Some(flow) = self.workflows.workflows.get(at).cloned() else {
            return self.say(format!(
                "There is no workflow {} yet. Make one in the Actions panel.",
                at + 1
            ));
        };
        if self.targets().is_empty() {
            return self.say("There is no photo to do this to");
        }
        self.dialog = None;
        self.carry_out(Wish::of_workflow(flow, None));
    }

    /// Goes on with all parts of something.
    pub fn try_all_again(&mut self, all: Vec<Again>) {
        // What went wrong and what was never begun are one job from here on.
        let mut parts: Vec<Again> = Vec::new();
        for again in all {
            match parts.iter_mut().find(|part| part.wish == again.wish) {
                Some(part) => {
                    part.photos.extend(again.photos);
                    part.unready.extend(again.unready);
                    part.before.extend(again.before);
                }
                None => parts.push(again),
            }
        }
        // It is one step to undo with what was there before, unless its photos were changed
        // since: these steps can only be taken back one after the other.
        let mut moved: HashMap<u64, u64> = HashMap::new();
        for again in parts.iter_mut().filter(|again| !again.photos.is_empty()) {
            let Some(batch) = again.wish.goes_on.filter(|batch| self.log.is_covered(*batch)) else {
                continue;
            };
            let new = *moved.entry(batch).or_insert_with(|| self.next_batch());
            again.wish.goes_on = Some(new);
        }
        for (old, new) in moved {
            if let Some(since) = self.changed_since.remove(&old) {
                self.changed_since.insert(new, since);
            }
        }
        parts.into_iter().for_each(|again| self.try_again(again));
    }

    /// Does something to the photos that it went wrong for, or that it has not come to.
    /// Those that were rejected in the meantime are left out, as they are at the start.
    pub fn try_again(&mut self, mut again: Again) {
        let is_live = |id: &PhotoId| self.library.photo(*id).is_some_and(|p| !p.removed);
        again.photos.retain(is_live);
        again.unready.retain(is_live);
        let all = again.count();
        if all == 0 {
            return self.say("These photos are not in the library any more");
        }
        let mut spared = Spared::default();
        if again.wish.skip_rejected {
            let is_wanted = |id: &PhotoId| !self.is_rejected(*id);
            let kept = again.photos.iter().chain(&again.unready).filter(|id| is_wanted(id)).count();
            if kept == 0 {
                let text = format!("{}: all of the rest have been rejected since", again.wish.name);
                again.wish.skip_rejected = false;
                let offer = Some(Offer::DoAnyway(Box::new(again)));
                return self.actions.push(Action::Say { text, offer });
            }
            again.photos.retain(is_wanted);
            again.unready.retain(is_wanted);
            spared.rejected = all - kept;
        }
        let Again { wish, photos, unready, .. } = again;
        if !unready.is_empty() {
            // Their settings are as they should be.
            let kind = Some(wish.steps.iter().map(Step::kind).next().unwrap_or(StepKind::Denoise));
            let run = Run {
                name: wish.name.clone(),
                kind: kind.filter(|_| wish.steps.len() == 1),
                deeds: Vec::new(),
                photos: unready,
                reference: None,
                prepare: true,
                batch: wish.goes_on.filter(|batch| self.log.has(*batch)).unwrap_or_default(),
                goes_on: None,
                exports: Vec::new(),
                marks: Vec::new(),
                seals: Vec::new(),
                found: Arc::default(),
                spared: std::mem::take(&mut spared),
                wish: Wish { goes_on: None, ..wish.clone() },
            };
            self.actions.push(Action::Run(Box::new(run)));
        }
        if !photos.is_empty() {
            self.carry_on(Wish { photos: Some(photos), ..wish }, spared);
        }
    }

    /// Whether a workflow makes files that nobody has said a folder for yet.
    pub fn wants_folder(&self, name: &str) -> bool {
        let flow = self.workflows.workflows.iter().find(|w| w.name == name);
        let mut steps = flow.into_iter().flat_map(|f| &f.steps);
        let is_open = |step: &Step| match step {
            Step::Export(name) => {
                let preset = self.exports.presets.iter().find(|p| p.name == *name);
                preset.is_some_and(|p| p.options.folder.is_none())
            }
            _ => false,
        };
        self.export.folder.is_none() && steps.any(is_open)
    }

    fn flow_named(&self, name: &str) -> Option<&Workflow> {
        self.workflows.workflows.iter().find(|w| w.name == name)
    }

    /// The first model that a workflow needs and that is not here, or what else keeps it
    /// from being run.
    pub(super) fn missing_for(&self, name: &str) -> Result<Option<Skill>, String> {
        let flow = self.flow_named(name).ok_or("It is not there any more.")?;
        self.prepared(&flow.steps, &[])?;
        Ok(self.missing_of(&flow.steps).first().copied())
    }

    /// All the models that these steps need and that are not here.
    fn missing_of(&self, steps: &[Step]) -> Vec<Skill> {
        let mut missing: Vec<Skill> = Vec::new();
        for skill in steps.iter().flat_map(Step::skills) {
            if !self.ai.has(skill) && !missing.contains(&skill) {
                missing.push(skill);
            }
        }
        missing
    }

    /// What has to be fetched besides `skill` before `then` can be done.
    pub(super) fn missing_besides(&self, skill: Skill, then: &Then) -> Vec<Skill> {
        let mut missing = match then {
            Then::Carry(wish) => self.missing_of(&wish.steps),
            Then::Import => {
                let name = self.import.plan.workflow.as_deref().unwrap_or_default();
                self.flow_named(name).map_or(Vec::new(), |flow| self.missing_of(&flow.steps))
            }
            _ => Vec::new(),
        };
        missing.retain(|s| *s != skill);
        missing
    }

    fn after_import(&self, name: &str, photos: Vec<PhotoId>) -> Option<Wish> {
        let flow = self.flow_named(name).filter(|_| !photos.is_empty())?.clone();
        Some(Wish { arrives: true, ..Wish::of_workflow(flow, Some(photos)) })
    }

    /// Runs the workflow that was chosen for an import, if it is still there. Whoever is
    /// at something else by now is not torn from it.
    pub fn run_after_import(&mut self, name: &str, photos: Vec<PhotoId>) {
        let Some(wish) = self.after_import(name, photos) else { return };
        let Ok(Some(skill)) = self.missing_for(name) else { return self.carry_out(wish) };
        let then = Then::Carry(Box::new(wish));
        if self.ai.is_coming(skill) {
            return self.wait_for(skill, then);
        }
        let Then::Carry(wish) = then else { return };
        let model = skill.model().title;
        let why = format!("has not been run on the new photos, as it needs “{model}”");
        self.actions.push(Action::PutOff(wish, why));
    }

    /// The same for an import that was stopped, which nobody may want it for.
    pub fn offer_after_import(&mut self, name: &str, photos: Vec<PhotoId>) {
        let arrived = count(photos.len(), "photo");
        let Some(wish) = self.after_import(name, photos) else { return };
        let why = format!("has not been run on the {arrived} that arrived before it was stopped");
        self.actions.push(Action::PutOff(Box::new(wish), why));
    }

    /// Opens the form for a new workflow, or for changing one.
    pub fn edit_workflow(&mut self, at: Option<usize>) {
        self.finish_drag();
        let known = at.and_then(|at| self.workflows.workflows.get(at)).cloned();
        let workflow = known.clone().unwrap_or_default();
        self.open_form(WorkflowForm {
            at: at.filter(|_| known.is_some()),
            was: workflow.clone(),
            workflow,
            round: 0,
        });
    }

    /// Opens the form with something in it.
    pub fn open_form(&mut self, form: WorkflowForm) {
        self.workflow_form = WorkflowForm { round: self.workflow_form.round + 1, ..form };
        self.dialog = Some(Dialog::Workflow);
        self.dirty = true;
    }

    pub(super) fn copy_workflow(&mut self, at: usize) {
        let list = &mut self.workflows.workflows;
        let Some(flow) = list.get(at).cloned() else { return };
        let name = (2..)
            .map(|n| format!("{} {n}", flow.name))
            .find(|name| list.iter().all(|f| f.name != *name))
            .unwrap_or_default();
        list.insert(at + 1, Workflow { name, ..flow });
        self.actions.push(Action::WorkflowsChanged);
    }

    pub(super) fn move_workflow(&mut self, at: usize, up: bool) {
        let list = &mut self.workflows.workflows;
        let to = if up { at.checked_sub(1) } else { Some(at + 1) };
        if let Some(to) = to.filter(|to| at.max(*to) < list.len()) {
            list.swap(at, to);
            self.actions.push(Action::WorkflowsChanged);
        }
    }

    pub(super) fn remove_workflow(&mut self, at: usize) {
        let list = &mut self.workflows.workflows;
        if at >= list.len() {
            return;
        }
        let flow = list.remove(at);
        self.actions.push(Action::Say {
            text: format!("“{}” deleted", flow.name),
            offer: Some(Offer::PutBackWorkflow(at, Box::new(flow))),
        });
        self.actions.push(Action::WorkflowsChanged);
    }

    pub fn put_back_workflow(&mut self, at: usize, flow: Workflow) {
        let list = &mut self.workflows.workflows;
        list.insert(at.min(list.len()), flow);
        self.actions.push(Action::WorkflowsChanged);
    }

    /// Collections that photos can be put into, by name.
    fn manual_collections(&self) -> Vec<(CollectionId, String)> {
        let manual = self.library.collections().filter(|c| c.items().is_some());
        let mut found: Vec<_> = manual.map(|c| (c.id, c.name.clone())).collect();
        found.sort_by_key(|(_, name)| name.to_lowercase());
        found
    }

    pub fn add_step(&mut self, kind: usize) {
        let Some(kind) = StepKind::ALL.get(kind) else { return };
        let step = match kind {
            StepKind::AutoTone => Step::AutoTone,
            StepKind::MatchLight => Step::MatchLight,
            StepKind::Straighten => Step::Straighten,
            StepKind::FixLens => Step::FixLens,
            StepKind::Denoise => Step::Denoise(Noise::default()),
            StepKind::LiftSubject => Step::LiftSubject(100.0),
            StepKind::DeepenSky => Step::DeepenSky(100.0),
            StepKind::SoftenBackground => Step::SoftenBackground(100.0),
            StepKind::WhiteBalance => Step::WhiteBalance { warmer: 4.0, tint: 0.0 },
            StepKind::Preset => {
                Step::Preset { id: String::new(), name: String::new(), amount: 100.0 }
            }
            StepKind::BlackAndWhite => Step::BlackAndWhite,
            StepKind::Paste => Step::Paste,
            StepKind::Stars => Step::Stars(3),
            StepKind::Flag => Step::Flag(Flag::Picked),
            StepKind::Label => Step::Label(Label::Green),
            StepKind::Keywords => Step::Keywords(String::new()),
            StepKind::Collect => {
                let id = self.target_collection();
                let name = self.library.collection(id).map(|c| c.name.clone());
                Step::Collect { id, name: name.unwrap_or_default() }
            }
            StepKind::Export => {
                let first = self.exports.presets.first();
                Step::Export(first.map(|p| p.name.clone()).unwrap_or_default())
            }
        };
        self.workflow_form.workflow.steps.push(step);
    }

    pub fn remove_step(&mut self, at: usize) {
        let steps = &mut self.workflow_form.workflow.steps;
        if at < steps.len() {
            steps.remove(at);
        }
    }

    pub fn move_step(&mut self, at: usize, by: isize) {
        let steps = &mut self.workflow_form.workflow.steps;
        if let Some(to) =
            at.checked_add_signed(by).filter(|to| *to < steps.len() && at < steps.len())
        {
            steps.swap(at, to);
        }
    }

    /// What can be set about a step, and how it is set.
    pub fn step_options(&self, step: &Step) -> Options {
        let words = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        match step {
            Step::Denoise(noise) => Options {
                choices: STRENGTHS.iter().map(|s| s.0.to_owned()).collect(),
                choice: STRENGTHS.iter().position(|s| (s.1, s.2) == (noise.by_iso, noise.amount)),
                more: words(&Noise::FROM.map(|f| f.1)),
                more_choice: Noise::FROM.iter().position(|f| f.0 == noise.from),
                ..Options::default()
            },
            Step::Preset { id, name, amount } => {
                let entries = self.presets.entries();
                let choice = entries.iter().position(|e| e.id() == *id);
                Options {
                    choices: entries
                        .iter()
                        .map(|e| format!("{}: {}", e.group, e.preset.name))
                        .collect(),
                    choice,
                    more: AMOUNTS.iter().map(|a| format!("{a}%")).collect(),
                    more_choice: AMOUNTS.iter().position(|a| a == amount),
                    problem: match (choice, name.is_empty()) {
                        (Some(_), _) => String::new(),
                        (None, true) => "Choose a preset".into(),
                        (None, false) => format!("The preset “{name}” is not there any more."),
                    },
                    ..Options::default()
                }
            }
            Step::LiftSubject(level) | Step::DeepenSky(level) | Step::SoftenBackground(level) => {
                Options {
                    choices: words(&LEVELS.map(|l| l.0)),
                    choice: LEVELS.iter().position(|l| l.1 == *level),
                    ..Options::default()
                }
            }
            Step::WhiteBalance { warmer, .. } => Options {
                choices: words(&WARMTHS.map(|w| w.0)),
                choice: WARMTHS.iter().position(|w| w.1 == *warmer),
                ..Options::default()
            },
            Step::Collect { id, name } => {
                let choices = self.manual_collections();
                let choice = choices.iter().position(|c| c.0 == *id);
                Options {
                    choice,
                    problem: match choice {
                        Some(_) => String::new(),
                        None => format!("The collection “{name}” is not there any more."),
                    },
                    choices: choices.into_iter().map(|c| c.1).collect(),
                    ..Options::default()
                }
            }
            Step::Stars(stars) => Options {
                choices: (0..=5).map(|n| Step::Stars(n).text()).collect(),
                choice: Some(usize::from(*stars)),
                ..Options::default()
            },
            Step::Flag(flag) => Options {
                choices: words(&FLAGS.map(|f| f.1)),
                choice: FLAGS.iter().position(|f| f.0 == *flag),
                ..Options::default()
            },
            Step::Label(label) => Options {
                choices: Label::ALL.iter().map(|l| l.name().to_owned()).collect(),
                choice: Label::ALL.iter().position(|l| l == label),
                ..Options::default()
            },
            Step::Keywords(typed) => Options {
                text: Some(typed.clone()),
                problem: match keyword_paths(typed).is_empty() {
                    true => "Type the keywords to add".into(),
                    false => String::new(),
                },
                ..Options::default()
            },
            Step::Export(name) => {
                let presets = &self.exports.presets;
                let choice = presets.iter().position(|p| p.name == *name);
                Options {
                    choices: presets.iter().map(|p| p.name.clone()).collect(),
                    choice,
                    problem: match choice {
                        Some(_) => String::new(),
                        None => "Choose an export preset".into(),
                    },
                    ..Options::default()
                }
            }
            _ => Options::default(),
        }
    }

    pub fn choose_option(&mut self, at: usize, choice: usize) {
        let preset = self.presets.entries().get(choice).map(|e| (e.id(), e.preset.name.clone()));
        let export = self.exports.presets.get(choice).map(|p| p.name.clone());
        let collection = self.manual_collections().into_iter().nth(choice);
        let Some(step) = self.workflow_form.workflow.steps.get_mut(at) else { return };
        match step {
            Step::Denoise(noise) => {
                if let Some((_, by_iso, amount)) = STRENGTHS.get(choice) {
                    (noise.by_iso, noise.amount) = (*by_iso, *amount);
                }
            }
            Step::Preset { id, name, .. } => {
                if let Some(preset) = preset {
                    (*id, *name) = preset;
                }
            }
            Step::Stars(stars) => *stars = choice.min(5) as u8,
            Step::Flag(flag) => *flag = FLAGS[choice.min(2)].0,
            Step::Label(label) => *label = Label::ALL[choice.min(5)],
            Step::Export(name) => *name = export.unwrap_or_default(),
            Step::LiftSubject(level) | Step::DeepenSky(level) | Step::SoftenBackground(level) => {
                *level = LEVELS[choice.min(3)].1;
            }
            Step::WhiteBalance { warmer, .. } => *warmer = WARMTHS[choice.min(3)].1,
            Step::Collect { id, name } => {
                if let Some(collection) = collection {
                    (*id, *name) = collection;
                }
            }
            _ => {}
        }
    }

    pub fn choose_more(&mut self, at: usize, choice: usize) {
        match self.workflow_form.workflow.steps.get_mut(at) {
            Some(Step::Denoise(noise)) => noise.from = Noise::FROM[choice.min(5)].0,
            Some(Step::Preset { amount, .. }) => *amount = AMOUNTS[choice.min(4)],
            _ => {}
        }
    }

    pub fn type_option(&mut self, at: usize, text: &str) {
        if let Some(Step::Keywords(typed)) = self.workflow_form.workflow.steps.get_mut(at) {
            *typed = text.to_owned();
        }
    }

    /// Why the workflow cannot be saved yet, or nothing.
    pub fn form_problem(&self) -> String {
        let form = &self.workflow_form;
        let (name, steps) = (form.workflow.name.trim(), &form.workflow.steps);
        let others = self.workflows.workflows.iter().enumerate();
        let taken = others.filter(|(i, _)| Some(*i) != form.at).any(|(_, f)| f.name == name);
        let mut wrong = steps.iter().map(|s| self.step_options(s).problem).enumerate();
        match wrong.find(|(_, problem)| !problem.is_empty()) {
            _ if steps.is_empty() => "Add at least one step".into(),
            Some((at, problem)) => format!("Step {}: {problem}", at + 1),
            None if name.is_empty() => "Give the workflow a name".into(),
            None if taken => "Another workflow has this name".into(),
            None => String::new(),
        }
    }

    /// Keeps the workflow in the form, and runs it if that was asked for.
    pub fn save_workflow(&mut self, run: bool) {
        if !self.form_problem().is_empty() {
            return;
        }
        let form = &self.workflow_form;
        let flow = Workflow { name: form.workflow.name.trim().into(), ..form.workflow.clone() };
        let at = form.at;
        let list = &mut self.workflows.workflows;
        let at = match at.filter(|at| *at < list.len()) {
            Some(at) => {
                list[at] = flow;
                at
            }
            None => {
                list.push(flow);
                list.len() - 1
            }
        };
        self.dialog = None;
        self.actions.push(Action::WorkflowsChanged);
        if run {
            self.run_workflow(at);
        }
    }

    /// The keys that run a workflow, for the first few.
    pub fn workflow_keys(&self, at: usize) -> String {
        Command::for_workflow(at).map(|c| self.keymap.first(c)).unwrap_or_default()
    }
}
