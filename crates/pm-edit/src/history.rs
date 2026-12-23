use crate::Settings;

struct Step {
    label: String,
    settings: Settings,
}

/// One photo's settings and the way back. A drag changes `now` many times but
/// becomes a single step when it is committed.
#[derive(Default)]
pub struct History {
    pub now: Settings,
    committed: Settings,
    undo: Vec<Step>,
    redo: Vec<Step>,
}

/// Enough to undo a long session without growing for ever.
const LIMIT: usize = 500;

impl History {
    pub fn new(settings: Settings) -> Self {
        Self { committed: settings.clone(), now: settings, ..Default::default() }
    }

    pub fn is_committed(&self) -> bool {
        self.now == self.committed
    }

    /// Records the change since the last step. Returns whether there was one.
    /// With `merge`, it joins the previous step if that has the same label, so
    /// a run of small nudges undoes in one go.
    pub fn commit(&mut self, label: &str, merge: bool) -> bool {
        if self.is_committed() {
            return false;
        }
        let before = std::mem::replace(&mut self.committed, self.now.clone());
        let joins = merge && self.redo.is_empty();
        if !joins || self.undo.last().is_none_or(|step| step.label != label) {
            self.undo.push(Step { label: label.to_owned(), settings: before });
        }
        self.redo.clear();
        if self.undo.len() > LIMIT {
            self.undo.remove(0);
        }
        true
    }

    /// Drops changes that were never committed.
    pub fn cancel(&mut self) {
        self.now = self.committed.clone();
    }

    /// Steps back and returns the name of what was undone.
    pub fn undo(&mut self) -> Option<String> {
        self.cancel();
        let (undo, redo) = (&mut self.undo, &mut self.redo);
        Self::step(undo, redo, &mut self.committed, &mut self.now)
    }

    pub fn redo(&mut self) -> Option<String> {
        self.cancel();
        let (undo, redo) = (&mut self.undo, &mut self.redo);
        Self::step(redo, undo, &mut self.committed, &mut self.now)
    }

    fn step(
        from: &mut Vec<Step>,
        to: &mut Vec<Step>,
        committed: &mut Settings,
        now: &mut Settings,
    ) -> Option<String> {
        let Step { label, settings } = from.pop()?;
        to.push(Step { label: label.clone(), settings: std::mem::replace(committed, settings) });
        *now = committed.clone();
        Some(label)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(history: &mut History, exposure: f32, label: &str, merge: bool) {
        history.now.exposure = exposure;
        assert!(history.commit(label, merge));
    }

    #[test]
    fn undo_and_redo_retrace_the_same_steps() {
        let mut h = History::default();
        change(&mut h, 1.0, "Exposure", false);
        change(&mut h, 2.0, "Exposure", false);
        assert_eq!(h.undo().as_deref(), Some("Exposure"));
        assert_eq!(h.now.exposure, 1.0);
        h.undo();
        assert_eq!(h.now, Settings::default());
        assert_eq!(h.undo(), None);
        h.redo();
        h.redo();
        assert_eq!(h.now.exposure, 2.0);
        assert_eq!(h.redo(), None);
    }

    #[test]
    fn a_new_change_after_undo_discards_the_old_future() {
        let mut h = History::default();
        change(&mut h, 1.0, "Exposure", false);
        h.undo();
        change(&mut h, -1.0, "Exposure", true);
        assert_eq!(h.redo(), None);
        h.undo();
        assert_eq!(h.now.exposure, 0.0);
    }

    #[test]
    fn nudges_merge_but_different_sliders_do_not() {
        let mut h = History::default();
        change(&mut h, 0.1, "Exposure", true);
        change(&mut h, 0.2, "Exposure", true);
        h.now.contrast = 5.0;
        h.commit("Contrast", true);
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
        assert!(!h.commit("Exposure", false));
    }
}
