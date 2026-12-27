//! What needs a trained model: asking for the model before anything else, and
//! what is known about the work that models do in the background.

use pm_ai::Skill;
use pm_edit::{Combine, SpotKind};

use super::Again;
use super::masks::ShapeKind;
use super::workflows::Wish;
use super::{Action, Dialog, Model, Offer, Tool};
use crate::flow::count;

/// What to do once a model is there.
#[derive(Clone, Debug, PartialEq)]
pub enum Then {
    Nothing,
    Shape(ShapeKind, Option<Combine>),
    /// Removing things with the healing tool.
    Remove,
    PickFocus,
    Cull,
    /// The form for removing noise.
    Noise,
    Carry(Box<Wish>),
    /// Start the import whose workflow needs it.
    Import,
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
    /// What nobody is waiting for in front of the screen.
    waits: Vec<(Skill, Then)>,
    /// What is being worked out for the photo on screen, and how far it is.
    pub busy: Option<(String, f32)>,
    /// Models that the photo on screen needs and that are not there.
    pub missing: Vec<Skill>,
    /// What results take up on the disk.
    pub saved: pm_ai::Room,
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

    /// Fetches a model, and whatever else is needed for what it was asked for.
    pub fn get_model(&mut self, skill: Skill) {
        for skill in std::iter::once(skill).chain(self.needed_with(skill)) {
            if !self.ai.is_coming(skill) && !self.ai.has(skill) {
                self.ai.set(skill, Coming { share: Some(0.0), problem: String::new() });
                self.actions.push(Action::GetModel(skill));
            }
        }
    }

    /// The other models that are needed along with the one that is asked for.
    pub fn needed_with(&self, skill: Skill) -> Vec<Skill> {
        let then = self.ai.then.as_ref().filter(|(s, _)| *s == skill);
        then.map_or(Vec::new(), |(_, then)| self.missing_besides(skill, then))
    }

    pub fn model_progress(&mut self, skill: Skill, share: f32) {
        if self.ai.is_coming(skill) {
            self.ai.set(skill, Coming { share: Some(share), problem: String::new() });
        }
    }

    /// A download has ended: well, because the user stopped it, or for a reason.
    pub fn model_arrived(&mut self, skill: Skill, problem: Option<String>) {
        let failed = problem.is_some() || !self.ai.has(skill);
        let problem = problem.unwrap_or_default();
        self.ai.set(skill, Coming { share: None, problem: problem.clone() });
        if failed {
            return self.model_stays_away(skill, &problem);
        }
        let then = self.ai.then.take_if(|(s, _)| *s == skill).map(|(_, then)| then);
        let mut waits = self.ai.waits.extract_if(.., |(s, _)| *s == skill).collect::<Vec<_>>();
        let mut is_told = self.dialog == Some(Dialog::GetModel(skill));
        if is_told {
            self.close_dialog();
            self.continue_with(then.unwrap_or(Then::Nothing));
        } else {
            waits.extend(then.map(|then| (skill, then)));
        }
        let title = skill.model().title;
        for (_, then) in waits {
            match then {
                // Whoever imported photos was waiting for nothing else.
                Then::Carry(wish) if wish.arrives && self.dialog.is_none() => {
                    self.continue_with(Then::Carry(wish));
                }
                Then::Carry(wish) => {
                    let photos = count(wish.photos.as_ref().map_or(0, Vec::len), "photo");
                    let why = format!("can be done to {photos} now, as “{title}” is here");
                    self.actions.push(Action::PutOff(wish, why));
                }
                Then::Cull | Then::Noise => {
                    let text = format!("“{title}” is ready for what you wanted to do");
                    let offer = Some(Offer::Continue(then));
                    self.actions.push(Action::Say { text, offer });
                }
                _ => continue,
            }
            is_told = true;
        }
        if !is_told {
            self.say(format!("“{title}” is ready"));
        }
    }

    /// Whatever has waited for a model is listed, along with why it is not here. The user
    /// has stopped the download if there is no `problem`.
    fn model_stays_away(&mut self, skill: Skill, problem: &str) {
        let title = skill.model().title;
        let mut reason = problem.trim_end_matches('.').to_owned();
        if let Some(first) = reason.get(..1) {
            reason.replace_range(..1, &first.to_lowercase());
        }
        let why = match problem {
            "" => format!("“{title}” was not downloaded"),
            _ => format!("“{title}” could not be downloaded: {reason}"),
        };
        let waits = self.ai.waits.extract_if(.., |(s, _)| *s == skill).collect::<Vec<_>>();
        let mut is_told = self.dialog == Some(Dialog::GetModel(skill))
            || self.dialog == Some(Dialog::Models)
            || problem.is_empty();
        for (_, then) in waits {
            let Then::Carry(wish) = then else { continue };
            let photos = count(wish.photos.as_ref().map_or(0, Vec::len), "photo");
            let text = format!("has not been done to {photos}, as {why}");
            self.actions.push(Action::PutOff(wish, text));
            is_told = true;
        }
        if !is_told {
            self.actions.push(Action::Warn(why));
        }
    }

    /// Does it once the model is here, whatever else needs one by then.
    pub(super) fn wait_for(&mut self, skill: Skill, then: Then) {
        let wait = (skill, then);
        if !self.ai.waits.contains(&wait) {
            self.ai.waits.push(wait);
        }
    }

    /// What is still to be done to photos once a model is here.
    pub fn waits_for_models(&self) -> impl Iterator<Item = Again> {
        self.ai.waits.iter().filter_map(|(_, then)| match then {
            Then::Carry(wish) => Some(Again { stopped: true, ..wish.for_later()? }),
            _ => None,
        })
    }

    /// Does what a model was needed for.
    pub fn continue_with(&mut self, then: Then) {
        match then {
            Then::Shape(kind, how) => self.start_shape(kind, how),
            Then::Remove => self.set_heal_kind(SpotKind::Remove),
            Then::PickFocus => self.pick_focus(),
            Then::Cull => self.open_culling(),
            Then::Noise => self.open_noise(),
            Then::Carry(wish) => self.carry_out(*wish),
            Then::Import => self.confirm_import(),
            Then::Nothing => {}
        }
    }

    /// The dialog that asks for a model is closed. What it was for is still to be done
    /// if the model is on its way, to the photos that were meant.
    pub(super) fn put_off_wish(&mut self) {
        let Some((skill, mut then)) = self.ai.then.take() else { return };
        if let Then::Carry(wish) = &mut then {
            wish.photos.get_or_insert_with(|| self.targets());
        }
        if self.ai.is_coming(skill) && matches!(then, Then::Carry(_) | Then::Cull | Then::Noise) {
            self.wait_for(skill, then);
        }
    }

    /// The import begins right away, and its workflow waits for the model.
    pub fn import_meanwhile(&mut self) {
        self.dialog = None;
        self.ai.then = None;
        self.start_import();
    }

    /// Whether the dialog that asks for a model came up when an import was to begin.
    pub fn holds_import(&self) -> bool {
        matches!(self.ai.then, Some((_, Then::Import)))
    }
}
