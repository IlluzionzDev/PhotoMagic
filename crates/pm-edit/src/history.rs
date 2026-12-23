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
        let first = Step { label: label.into(), detail: String::new(), settings: settings.clone() };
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
        let step = Step { label: label.into(), detail: detail.into(), settings: self.now.clone() };
        if merge && is_last && self.at > 0 && self.steps[self.at].label == label {
            self.steps[self.at] = step;
        } else {
            self.steps.push(step);
        }
        if self.steps.len() > LIMIT {
            // The start stays, so it is always possible to go right back.
            self.steps.remove(1);
        }
        self.at = self.steps.len() - 1;
        true
    }

    /// Fills in something about the current step without making a new one, such
    /// as angles measured after a photo has loaded.
    pub fn amend(&mut self, change: impl Fn(&mut Settings)) {
        change(&mut self.now);
        change(&mut self.steps[self.at].settings);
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
        let mut before = Settings::default();
        let steps = self.steps.iter().map(|step| {
            let changes = step.settings.changes_from(&before);
            before = step.settings.clone();
            StepRecord { label: step.label.clone(), detail: step.detail.clone(), changes }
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
                settings = settings.with(&step.changes);
                let settings = settings.clone();
                Step { label: step.label.clone(), detail: step.detail.clone(), settings }
            })
            .collect();
        let shown = steps.get(record.at)?;
        (shown.settings == *now).then(|| Self { now: now.clone(), at: record.at, steps })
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
}
