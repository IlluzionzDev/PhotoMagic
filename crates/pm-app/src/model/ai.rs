//! What needs a trained model: asking for the model before anything else, and
//! what is known about the work that models do in the background.

use pm_ai::Skill;
use pm_edit::{Combine, SpotKind};

use super::masks::ShapeKind;
use super::workflows::Wish;
use super::{Action, Dialog, Model, Tool};

/// What to do once a model is there.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Then {
    Nothing,
    Shape(ShapeKind, Option<Combine>),
    /// Removing things with the healing tool.
    Remove,
    PickFocus,
    Cull,
    /// The form for removing noise.
    Noise,
    Carry(Box<Wish>),
}

/// A model on its way to this computer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Coming {
    /// From 0 to 1, or nothing while it is not being downloaded.
    pub share: Option<f32>,
    /// Why it did not work the last time.
    pub problem: String,
}

#[derive(Debug, Default)]
pub struct Ai {
    /// The models that are there.
    pub ready: Vec<Skill>,
    coming: Vec<(Skill, Coming)>,
    /// What a dialog is waiting to do.
    then: Option<(Skill, Then)>,
    /// What is being worked out for the photo on screen, and how far it is.
    pub busy: Option<(String, f32)>,
    /// Models that the photo on screen needs and that are not there.
    pub missing: Vec<Skill>,
    /// Bytes that results take up on the disk.
    pub saved: u64,
}

impl Ai {
    pub fn has(&self, skill: Skill) -> bool {
        self.ready.contains(&skill)
    }

    pub fn coming(&self, skill: Skill) -> Coming {
        let found = self.coming.iter().find(|(s, _)| *s == skill);
        found.map(|(_, coming)| coming.clone()).unwrap_or_default()
    }

    pub fn is_coming(&self, skill: Skill) -> bool {
        self.coming(skill).share.is_some()
    }

    fn set(&mut self, skill: Skill, coming: Coming) {
        self.coming.retain(|(s, _)| *s != skill);
        self.coming.push((skill, coming));
    }
}

impl Model {
    /// The model that the tool in hand is about to need, if it is here. There is
    /// time to get it ready while somebody is still pointing at the photo.
    pub fn skill_at_hand(&self) -> Option<Skill> {
        let skill = match &self.tool {
            Tool::Heal(_) if self.heal_kind() == SpotKind::Remove => Skill::Remove,
            Tool::Mask(tool) if tool.making.is_some_and(|m| m.kind == ShapeKind::Object) => {
                Skill::Objects
            }
            // More clicks add to the object or take away from it.
            Tool::Mask(_) if self.is_object() => Skill::Objects,
            _ => return None,
        };
        self.ai.has(skill).then_some(skill)
    }

    /// Whether a model is there. If not, the user is asked for it, and `then` is
    /// done as soon as it has arrived.
    pub(super) fn has_or_ask(&mut self, skill: Skill, then: Then) -> bool {
        if self.ai.has(skill) {
            return true;
        }
        self.finish_drag();
        self.ai.then = Some((skill, then));
        self.dialog = Some(Dialog::GetModel(skill));
        false
    }

    /// Starts or stops choosing what lens blur leaves sharp. Without any blur
    /// nobody would see the difference, so there is some from here on.
    pub(super) fn pick_focus(&mut self) {
        if self.tool == Tool::PickFocus {
            return self.toggle_tool(Tool::PickFocus);
        }
        if !self.has_or_ask(Skill::Depth, Then::PickFocus) {
            return;
        }
        self.toggle_tool(Tool::PickFocus);
        if self.tool == Tool::PickFocus && self.settings().blur_amount == 0.0 {
            self.edit("Lens blur", "50", |s| s.blur_amount = 50.0);
        }
    }

    /// Asks for a model that the photo on screen needs.
    pub fn ask_for_missing(&mut self) {
        if let Some(skill) = self.ai.missing.first() {
            self.has_or_ask(*skill, Then::Nothing);
        }
    }

    pub fn get_model(&mut self, skill: Skill) {
        if !self.ai.is_coming(skill) && !self.ai.has(skill) {
            self.ai.set(skill, Coming { share: Some(0.0), problem: String::new() });
            self.actions.push(Action::GetModel(skill));
        }
    }

    pub fn model_progress(&mut self, skill: Skill, share: f32) {
        if self.ai.is_coming(skill) {
            self.ai.set(skill, Coming { share: Some(share), problem: String::new() });
        }
    }

    /// A download has ended: well, because the user stopped it, or for a reason.
    pub fn model_arrived(&mut self, skill: Skill, problem: Option<String>) {
        let failed = problem.is_some() || !self.ai.has(skill);
        self.ai.set(skill, Coming { share: None, problem: problem.unwrap_or_default() });
        if failed {
            return;
        }
        let waiting = self.dialog == Some(Dialog::GetModel(skill));
        if !waiting {
            return self.say(format!("“{}” is ready", skill.model().title));
        }
        let then = self.ai.then.take().filter(|(s, _)| *s == skill);
        self.close_dialog();
        match then {
            Some((_, Then::Shape(kind, how))) => self.start_shape(kind, how),
            Some((_, Then::Remove)) => self.set_heal_kind(SpotKind::Remove),
            Some((_, Then::PickFocus)) => self.pick_focus(),
            Some((_, Then::Cull)) => self.open_culling(),
            Some((_, Then::Noise)) => self.open_noise(),
            Some((_, Then::Carry(wish))) => self.carry_out(*wish),
            _ => {}
        }
    }

    pub(super) fn forget_wish(&mut self) {
        self.ai.then = None;
    }
}
