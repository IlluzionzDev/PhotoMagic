use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::Settings;

/// One finished change.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub label: String,
    /// The new value, where there is one to show.
    pub detail: String,
    pub settings: Settings,
    /// What is different from the step before, ready to be saved. Working this
    /// out for hundreds of steps would take too long each time.
    changes: Map<String, Value>,
}

impl Step {
    fn new(label: &str, detail: &str, settings: Settings, before: &Settings) -> Self {
        let changes = changes(before, &settings);
        Self { label: label.into(), detail: detail.into(), settings, changes }
    }
}

/// One photo's settings and every step that led to them. A drag changes `now`
/// many times but becomes a single step when it is committed.
#[derive(Clone, Debug, PartialEq)]
pub struct History {
    pub now: Settings,
    /// Never empty. The first is where the photo started.
    steps: Vec<Step>,
    /// The step being shown. Later ones can be redone.
    at: usize,
}

/// Enough to undo a long session without growing for ever.
const LIMIT: usize = 500;

impl Default for History {
    fn default() -> Self {
        Self::new("Original", Settings::default())
    }
}

impl History {
    pub fn new(label: &str, settings: Settings) -> Self {
        let first = Step::new(label, "", settings.clone(), &Settings::default());
        Self { now: settings, steps: vec![first], at: 0 }
    }

    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    pub fn position(&self) -> usize {
        self.at
    }

    fn committed(&self) -> &Settings {
        &self.steps[self.at].settings
    }

    pub fn is_committed(&self) -> bool {
        self.now == *self.committed()
    }

    /// Records the change since the last step. Returns whether there was one.
    /// With `merge`, it joins the previous step if that has the same label, so
    /// a run of small nudges undoes in one go.
    pub fn commit(&mut self, label: &str, detail: &str, merge: bool) -> bool {
        if self.is_committed() {
            return false;
        }
        let is_last = self.at + 1 == self.steps.len();
        self.steps.truncate(self.at + 1);
        if merge && is_last && self.at > 0 && self.steps[self.at].label == label {
            self.steps.pop();
        }
        let step =
            Step::new(label, detail, self.now.clone(), &self.steps[self.steps.len() - 1].settings);
        self.steps.push(step);
        if self.steps.len() > LIMIT {
            // The start stays, so it is always possible to go right back.
            self.steps.remove(1);
            self.compare(1);
        }
        self.at = self.steps.len() - 1;
        true
    }

    /// Works out again what a step changed, after the one before it did.
    fn compare(&mut self, at: usize) {
        if at < self.steps.len() {
            let start = Settings::default();
            let before = at.checked_sub(1).map_or(&start, |i| &self.steps[i].settings);
            self.steps[at].changes = changes(before, &self.steps[at].settings);
        }
    }

    /// Fills in something about the current step without making a new one, such
    /// as angles measured after a photo has loaded.
    pub fn amend(&mut self, change: impl Fn(&mut Settings)) {
        change(&mut self.now);
        change(&mut self.steps[self.at].settings);
        self.compare(self.at);
        self.compare(self.at + 1);
    }

    /// Drops changes that were never committed.
    pub fn cancel(&mut self) {
        self.now = self.committed().clone();
    }

    /// Jumps to any step, keeping the later ones. Returns whether it moved.
    pub fn go_to(&mut self, step: usize) -> bool {
        let moves = step < self.steps.len() && (step != self.at || !self.is_committed());
        if moves {
            self.at = step;
        }
        self.cancel();
        moves
    }

    pub fn undo(&mut self) -> bool {
        self.at.checked_sub(1).is_some_and(|step| self.go_to(step))
    }

    pub fn redo(&mut self) -> bool {
        self.go_to(self.at + 1)
    }

    /// A compact form for a file: each step holds only what it changed.
    pub fn to_record(&self) -> HistoryRecord {
        let steps = self.steps.iter().map(|step| StepRecord {
            label: step.label.clone(),
            detail: step.detail.clone(),
            changes: step.changes.clone(),
        });
        HistoryRecord { at: self.at, steps: steps.collect() }
    }

    /// Rebuilds a saved history. `None` if it does not lead to `now`, which
    /// happens when the edit was changed by something else in between.
    pub fn from_record(record: &HistoryRecord, now: &Settings) -> Option<Self> {
        let mut settings = Settings::default();
        let steps: Vec<Step> = record
            .steps
            .iter()
            .map(|step| {
                let before = settings.to_map();
                let whole = |(key, value): (&String, &Value)| {
                    let mut value = value.clone();
                    if let Some(before) = before.get(key).filter(|_| REPEATS.contains(&&**key)) {
                        write_out(&mut value, before);
                    }
                    (key.clone(), value)
                };
                settings = settings.with(&step.changes.iter().map(whole).collect());
                Step {
                    label: step.label.clone(),
                    detail: step.detail.clone(),
                    settings: settings.clone(),
                    changes: step.changes.clone(),
                }
            })
            .collect();
        let shown = steps.get(record.at)?;
        (shown.settings == *now).then(|| Self { now: now.clone(), at: record.at, steps })
    }
}

/// Settings that are long lists, of which a step usually changes one item.
const REPEATS: [&str; 2] = ["masks", "spots"];

fn changes(before: &Settings, after: &Settings) -> Map<String, Value> {
    let mut changes = after.changes_from(before);
    if REPEATS.iter().any(|key| changes.contains_key(*key)) {
        let before = before.to_map();
        for key in REPEATS {
            if let (Some(new), Some(old)) = (changes.get_mut(key), before.get(key)) {
                shorten(new, old);
            }
        }
    }
    changes
}

/// Replaces every item of a list that was there before by its place in the old
/// list. Only lists of objects are treated this way, so a number in one can
/// mean nothing else.
fn shorten(new: &mut Value, old: &Value) {
    match (new, old) {
        (Value::Array(new), Value::Array(old)) if new.iter().all(Value::is_object) => {
            for (i, item) in new.iter_mut().enumerate() {
                let same = Some(i).filter(|i| old.get(*i) == Some(item));
                match same.or_else(|| old.iter().position(|o| o == item)) {
                    Some(at) => *item = Value::from(at),
                    None => {
                        if let Some(old) = old.get(i) {
                            shorten(item, old);
                        }
                    }
                }
            }
        }
        (Value::Object(new), Value::Object(old)) => {
            for (key, value) in new {
                if let Some(old) = old.get(key) {
                    shorten(value, old);
                }
            }
        }
        _ => {}
    }
}

/// The opposite of [`shorten`].
fn write_out(new: &mut Value, old: &Value) {
    match (new, old) {
        (Value::Array(new), Value::Array(old)) if old.iter().all(Value::is_object) => {
            for (i, item) in new.iter_mut().enumerate() {
                if let Some(same) = item.as_u64().and_then(|at| old.get(at as usize)) {
                    *item = same.clone();
                } else if let Some(old) = old.get(i) {
                    write_out(item, old);
                }
            }
        }
        (Value::Object(new), Value::Object(old)) => {
            for (key, value) in new {
                if let Some(old) = old.get(key) {
                    write_out(value, old);
                }
            }
        }
        _ => {}
    }
}

/// A history as it is stored.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HistoryRecord {
    pub at: usize,
    pub steps: Vec<StepRecord>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepRecord {
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    pub changes: Map<String, Value>,
}

/// A named state to come back to.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub name: String,
    pub settings: Settings,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Dab, Mask, Path, Shape, Spot, Stroke};

    fn change(history: &mut History, exposure: f32, label: &str, merge: bool) {
        history.now.exposure = exposure;
        assert!(history.commit(label, "", merge));
    }

    #[test]
    fn undo_and_redo_retrace_the_same_steps() {
        let mut h = History::default();
        change(&mut h, 1.0, "Exposure", false);
        change(&mut h, 2.0, "Exposure", false);
        assert!(h.undo());
        assert_eq!(h.now.exposure, 1.0);
        h.undo();
        assert_eq!(h.now, Settings::default());
        assert!(!h.undo());
        h.redo();
        h.redo();
        assert_eq!(h.now.exposure, 2.0);
        assert!(!h.redo());
        assert!(h.go_to(0) && h.now == Settings::default() && h.steps().len() == 3);
    }

    #[test]
    fn a_new_change_after_undo_discards_the_old_future() {
        let mut h = History::default();
        change(&mut h, 1.0, "Exposure", false);
        h.undo();
        change(&mut h, -1.0, "Exposure", true);
        assert!(!h.redo());
        h.undo();
        assert_eq!(h.now.exposure, 0.0);
    }

    #[test]
    fn nudges_merge_but_different_sliders_do_not() {
        let mut h = History::default();
        change(&mut h, 0.1, "Exposure", true);
        change(&mut h, 0.2, "Exposure", true);
        h.now.contrast = 5.0;
        h.commit("Contrast", "+5", true);
        h.undo();
        assert_eq!(h.now.exposure, 0.2);
        h.undo();
        assert_eq!(h.now.exposure, 0.0);
    }

    #[test]
    fn an_unfinished_drag_can_be_cancelled() {
        let mut h = History::default();
        change(&mut h, 1.0, "Exposure", false);
        h.now.exposure = 3.0;
        assert!(!h.is_committed());
        h.cancel();
        assert_eq!(h.now.exposure, 1.0);
        assert!(!h.commit("Exposure", "", false));
    }

    #[test]
    fn a_long_history_keeps_its_start_and_its_end() {
        let mut h = History::default();
        for i in 1..=2 * LIMIT {
            change(&mut h, i as f32 / 1000.0, "Exposure", false);
        }
        assert_eq!(h.steps().len(), LIMIT);
        assert_eq!(h.now.exposure, 1.0);
        h.go_to(0);
        assert_eq!(h.now, Settings::default());
    }

    #[test]
    fn history_survives_a_file_and_notices_other_changes() {
        let mut h = History::new("Imported", Settings::untouched());
        change(&mut h, 0.35, "Exposure", false);
        h.now.mixer_hue[3] = -12.0;
        h.commit("Green", "-12", false);
        change(&mut h, 0.0, "Exposure", false);
        h.undo();
        let text = serde_json::to_string(&h.to_record()).unwrap();
        let record = serde_json::from_str(&text).unwrap();
        assert_eq!(History::from_record(&record, &h.now), Some(h.clone()));
        assert_eq!(History::from_record(&record, &Settings::default()), None);
        assert_eq!(History::from_record(&HistoryRecord::default(), &h.now), None);
    }

    /// Painting is hundreds of steps that each add a little to a long list.
    #[test]
    fn a_long_session_of_painting_is_saved_without_repeating_itself() {
        let mut h = History::default();
        let stroke = |i: u32| {
            let dab = |j: u32| Dab::new([j as f32 / 60.0, i as f32 / 200.0], 1.0 - 0.01 * j as f32);
            Stroke { path: (0..50).map(dab).collect(), ..Stroke::default() }
        };
        let brush = Shape::Brush { strokes: Vec::new() };
        let gradient = Shape::Linear { from: [0.5, 0.2], to: [0.5, 0.6] };
        h.now.masks = vec![
            Mask { name: "Sky".into(), parts: vec![gradient.into()], ..Mask::default() },
            Mask { name: "Face".into(), parts: vec![brush.into()], ..Mask::default() },
        ];
        h.commit("Mask", "", false);
        for i in 0..200 {
            let Shape::Brush { strokes } = &mut h.now.masks[1].parts[0].shape else { panic!() };
            strokes.push(stroke(i));
            assert!(h.commit("Brush", "", false));
        }
        h.now.masks[0].adjust.exposure = -1.0;
        h.commit("Exposure", "-1", false);
        // Taking one out moves the rest up.
        h.now.masks.remove(0);
        h.commit("Delete mask", "", false);
        h.now.spots = (0..3)
            .map(|i| Spot { path: Path::point([0.1 * i as f32, 0.5]), ..Spot::default() })
            .collect();
        h.commit("Heal", "", false);
        h.now.spots.remove(1);
        h.commit("Delete spot", "", false);

        let text = serde_json::to_string(&h.to_record()).unwrap();
        let strokes = serde_json::to_string(&h.now.masks).unwrap().len();
        assert!(text.len() < 5 * strokes, "{} for {strokes}", text.len());
        let record = serde_json::from_str(&text).unwrap();
        assert_eq!(History::from_record(&record, &h.now), Some(h.clone()));
        h.undo();
        h.amend(|s| s.exposure = 1.0);
        assert_eq!(History::from_record(&h.to_record(), &h.now), Some(h));
    }
}
