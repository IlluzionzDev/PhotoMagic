//! Healing, cloning, removing and red eyes: making and moving spots on the photo.

use pm_ai::Skill;
use pm_edit::{Dab, MOST_SPOTS, Path, SPOT_SIZES, Spot, SpotKind};
use serde::{Deserialize, Serialize};

use super::ai::Then;
use super::masks::{SLACK, along_axis, apart};
use super::rows::Row;
use super::{Action, Model, Tool};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HealTool {
    /// After an undo it may be gone.
    pub selected: Option<usize>,
    /// How many sources were turned down for the selected spot.
    skipped: usize,
    pub(super) drag: Option<Drag>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Drag {
    /// Marking what to repair, with where on screen it started and last went.
    Draw {
        dabs: Vec<Dab>,
        from: [f32; 2],
        last: [f32; 2],
    },
    /// The spot and its source as they were, and the place it was taken hold of.
    Spot {
        path: Path,
        offset: [f32; 2],
        from: [f32; 2],
    },
    Source {
        offset: [f32; 2],
        from: [f32; 2],
    },
}

/// What is under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Spot(usize),
    /// The source of the selected spot.
    Source,
}

/// How the next spot is made. Sizes are what the slider shows.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Healing {
    pub kind: SpotKind,
    pub size: f32,
    pub feather: f32,
    pub opacity: f32,
    pub darken: f32,
    /// Show small spots in white on black, and how faint ones to include.
    #[serde(skip)]
    pub dust: bool,
    pub dust_level: f32,
}

impl Default for Healing {
    fn default() -> Self {
        Self {
            kind: SpotKind::Heal,
            size: 5.0,
            feather: 30.0,
            opacity: 100.0,
            darken: 50.0,
            dust: false,
            dust_level: 50.0,
        }
    }
}

/// The radius for what the size slider shows, and back.
pub(super) fn spot_radius(size: f32) -> f32 {
    (size / 100.0 * SPOT_SIZES[1]).clamp(SPOT_SIZES[0], SPOT_SIZES[1])
}

pub(super) fn spot_size(radius: f32) -> f32 {
    radius / SPOT_SIZES[1] * 100.0
}

/// What a step in the history is called.
fn name(kind: SpotKind) -> &'static str {
    match kind {
        SpotKind::Heal => "Heal",
        SpotKind::Clone => "Clone",
        SpotKind::RedEye => "Red eye",
        SpotKind::Remove => "Remove",
    }
}

/// From a point to the nearest part of a line through some others.
fn from_line(at: [f32; 2], line: &[[f32; 2]]) -> f32 {
    let single = line.first().map_or(f32::MAX, |p| apart(*p, at));
    let pieces = line.windows(2).map(|ends| {
        let along = [ends[1][0] - ends[0][0], ends[1][1] - ends[0][1]];
        let off = [at[0] - ends[0][0], at[1] - ends[0][1]];
        let length = (along[0] * along[0] + along[1] * along[1]).max(1e-9);
        let t = ((off[0] * along[0] + off[1] * along[1]) / length).clamp(0.0, 1.0);
        (off[0] - along[0] * t).hypot(off[1] - along[1] * t)
    });
    pieces.fold(single, f32::min)
}

impl Model {
    pub fn spots(&self) -> &[Spot] {
        self.now().map_or(&[], |s| &s.spots)
    }

    pub fn heal_tool(&self) -> Option<&HealTool> {
        if let Tool::Heal(tool) = &self.tool { Some(tool) } else { None }
    }

    /// The selected spot and its number.
    pub fn selected_spot(&self) -> Option<(usize, &Spot)> {
        let at = self.heal_tool()?.selected?;
        Some((at, self.spots().get(at)?))
    }

    pub fn toggle_heal(&mut self) {
        if self.heal_tool().is_some() {
            self.finish_drag();
            self.tool = Tool::None;
            self.dirty = true;
        } else {
            self.open_tool(Tool::Heal(HealTool::default()));
        }
    }

    pub fn toggle_dust(&mut self) {
        if self.heal_tool().is_none() {
            self.healing.dust = self.open_tool(Tool::Heal(HealTool::default()));
        } else {
            self.healing.dust = !self.healing.dust;
        }
        self.dirty = true;
    }

    pub fn heal_kind(&self) -> SpotKind {
        self.selected_spot().map_or(self.healing.kind, |(_, s)| s.kind)
    }

    /// For the next spot, and for the selected one if it can become that.
    pub fn set_heal_kind(&mut self, kind: SpotKind) {
        self.finish_drag();
        if kind == SpotKind::Remove && !self.has_or_ask(Skill::Remove, Then::Remove) {
            return;
        }
        self.healing.kind = kind;
        self.dirty = true;
        let Some((at, was)) = self.selected_spot().map(|(at, s)| (at, s.kind)) else { return };
        if was == kind {
            return;
        }
        if [was, kind].contains(&SpotKind::RedEye) {
            return self.select_spot(None);
        }
        self.edit(name(kind), "", |s| s.spots[at].kind = kind);
        if was == SpotKind::Remove {
            self.actions.push(Action::FindSource { spot: at, skip: 0 });
        }
    }

    pub fn heal_rows(&self) -> Vec<Row> {
        let mut rows = match self.heal_kind() {
            SpotKind::RedEye => vec![Row::SpotSize, Row::SpotDarken],
            SpotKind::Remove => vec![Row::SpotSize, Row::SpotOpacity],
            _ => vec![Row::SpotSize, Row::SpotFeather, Row::SpotOpacity],
        };
        if self.healing.dust {
            rows.push(Row::DustLevel);
        }
        rows
    }

    /// What to do next, in a sentence.
    pub fn heal_hint(&self) -> &'static str {
        match self.heal_kind() {
            SpotKind::Heal => "Click a spot, or paint over something larger.",
            SpotKind::Clone => "Click or paint to cover something with a copy of another place.",
            SpotKind::RedEye => "Click a red pupil. The circle should be a little larger.",
            SpotKind::Remove => {
                "Paint over all of a thing, with its shadow, to fill the place without it."
            }
        }
    }

    /// Selecting a spot also makes the next one like it.
    fn select_spot(&mut self, at: Option<usize>) {
        if let Tool::Heal(tool) = &mut self.tool {
            (tool.selected, tool.skipped) = (at, 0);
        }
        if let Some(spot) = self.selected_spot().map(|(_, s)| s.clone()) {
            let healing = &mut self.healing;
            (healing.kind, healing.size) = (spot.kind, spot_size(spot.size));
            match spot.kind {
                SpotKind::RedEye => healing.darken = spot.darken,
                SpotKind::Remove => healing.opacity = spot.opacity,
                _ => (healing.feather, healing.opacity) = (spot.feather, spot.opacity),
            }
        }
    }

    pub fn delete_spot(&mut self) {
        if let Some((at, _)) = self.selected_spot() {
            self.edit("Delete spot", "", |s| _ = s.spots.remove(at));
            self.select_spot(None);
        }
    }

    pub fn delete_spots(&mut self) {
        self.edit("Delete all spots", "", |s| s.spots.clear());
        self.select_spot(None);
    }

    /// Takes the next best source for the selected spot.
    pub fn next_source(&mut self) {
        self.finish_drag();
        let Some((at, true)) = self.selected_spot().map(|(at, s)| (at, s.has_source())) else {
            return;
        };
        if let Tool::Heal(tool) = &mut self.tool {
            tool.skipped += 1;
            self.actions.push(Action::FindSource { spot: at, skip: tool.skipped });
        }
    }

    pub fn set_source(&mut self, at: usize, offset: [f32; 2]) {
        self.edit("Another source", "", |s| {
            if let Some(spot) = s.spots.get_mut(at) {
                spot.offset = offset;
            }
        });
    }

    /// Adds a spot whose source has been found.
    pub fn add_spot(&mut self, spot: Spot) {
        self.edit(name(spot.kind), "", |s| s.spots.push(spot));
        self.select_spot(self.spots().len().checked_sub(1));
    }

    pub(super) fn heal_escape(&mut self) -> bool {
        let selected = self.selected_spot().is_some();
        self.select_spot(None);
        selected
    }
}

// On the photo.
impl Model {
    /// The spot at a point in output pixels, the newest on top.
    pub(super) fn spot_under(&self, at: [f32; 2]) -> Option<Target> {
        let lay = self.lay()?;
        let least = 7.0 * self.scale;
        let over = |spot: &Spot, offset: [f32; 2]| {
            let dabs = spot.path.dabs().iter().map(|d| d.at());
            let line: Vec<_> =
                dabs.filter_map(|p| lay.on_screen([p[0] + offset[0], p[1] + offset[1]])).collect();
            let first = spot.path.dabs().first().map(|d| d.at());
            let radius = first.and_then(|p| lay.pixels(p, spot.size)).unwrap_or(0.0);
            from_line(at, &line) <= radius.max(least)
        };
        if let Some((i, spot)) = self.selected_spot() {
            if over(spot, [0.0; 2]) {
                return Some(Target::Spot(i));
            }
            if spot.has_source() && over(spot, spot.offset) {
                return Some(Target::Source);
            }
        }
        let found = self.spots().iter().rposition(|spot| over(spot, [0.0; 2]));
        found.map(Target::Spot)
    }

    pub(super) fn heal_press(&mut self, at: [f32; 2]) {
        let Some(place) = self.lay().map(|l| l.place(at)) else { return };
        let target = if self.hide_marks { None } else { self.spot_under(at) };
        if let Some(Target::Spot(i)) = target
            && self.selected_spot().is_none_or(|(now, _)| now != i)
        {
            self.select_spot(Some(i));
        }
        let drag = match (target, self.selected_spot()) {
            (Some(Target::Spot(_)), Some((_, spot))) => {
                Drag::Spot { path: spot.path.clone(), offset: spot.offset, from: place }
            }
            (Some(Target::Source), Some((_, spot))) => {
                Drag::Source { offset: spot.offset, from: place }
            }
            _ if self.spots().len() >= MOST_SPOTS => {
                return self.say(format!("One photo can have up to {MOST_SPOTS} spots."));
            }
            _ => Drag::Draw { dabs: vec![Dab::new(place, 1.0)], from: at, last: at },
        };
        if let Tool::Heal(tool) = &mut self.tool {
            tool.drag = Some(drag);
        }
    }

    pub(super) fn heal_drag(&mut self, at: [f32; 2]) {
        let Tool::Heal(tool) = &mut self.tool else { return };
        let Some(mut drag) = tool.drag.take() else { return };
        let Some(place) = self.lay().map(|l| l.place(at)) else { return };
        let selected = self.selected_spot().map(|(i, _)| i);
        match &mut drag {
            Drag::Draw { dabs, from, last } => {
                let at = if self.held.shift { along_axis(*from, at) } else { at };
                let moves = apart(at, *last) >= 1.5
                    && (dabs.len() > 1 || apart(at, *from) > SLACK * self.scale);
                // Eyes are round.
                if moves && self.healing.kind != SpotKind::RedEye {
                    if let Some(place) = self.lay().map(|l| l.place(at)) {
                        dabs.push(Dab::new(place, 1.0));
                    }
                    *last = at;
                }
            }
            Drag::Spot { path, offset, from } => {
                // The source stays where it is.
                let by = [place[0] - from[0], place[1] - from[1]];
                let (path, offset) = (path.moved(by), [offset[0] - by[0], offset[1] - by[1]]);
                self.change(|s| {
                    if let Some(spot) = selected.and_then(|i| s.spots.get_mut(i)) {
                        (spot.path, spot.offset) = (path, offset);
                    }
                });
            }
            Drag::Source { offset, from } => {
                let offset = [0, 1].map(|i| offset[i] + place[i] - from[i]);
                self.change(|s| {
                    if let Some(spot) = selected.and_then(|i| s.spots.get_mut(i)) {
                        spot.offset = offset;
                    }
                });
            }
        }
        if let Tool::Heal(tool) = &mut self.tool {
            tool.drag = Some(drag);
        }
    }

    pub(super) fn heal_release(&mut self) {
        let Tool::Heal(tool) = &mut self.tool else { return };
        match tool.drag.take() {
            Some(Drag::Draw { dabs, .. }) => {
                let size = spot_radius(self.healing.size);
                let path: Path = dabs.into_iter().collect();
                let unit = self.lay().map(|l| l.unit());
                let path = unit.map_or(path.clone(), |unit| path.simplified(unit, size * 0.08));
                let Healing { kind, feather, opacity, darken, .. } = self.healing;
                let id = pm_edit::new_id();
                let offset = Spot::default().offset;
                let spot = Spot { id, kind, path, size, feather, opacity, offset, darken };
                if spot.has_source() {
                    self.actions.push(Action::AddSpot(Box::new(spot)));
                } else {
                    self.add_spot(spot);
                }
            }
            Some(Drag::Spot { .. }) => self.commit("Move spot", "", false),
            Some(Drag::Source { .. }) => self.commit("Move source", "", false),
            None => {}
        }
    }
}
