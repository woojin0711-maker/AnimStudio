#[derive(Debug, Clone)]
pub struct EditHistory<T> {
    undo_stack: Vec<(String, T)>,
    redo_stack: Vec<(String, T)>,
    // A GUI drag can start before we know whether it will move anything.
    pending: Option<Box<(String, T)>>,
    max_depth: usize,
    revision: u64,
}

impl<T> EditHistory<T> {
    pub fn new(max_depth: usize) -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            max_depth: max_depth.max(1),
            pending: None,
            revision: 0,
        }
    }

    /// Bumps on every record/undo/redo/clear, so callers can tell "something changed" cheaply.
    pub fn revision(&self) -> u64 {
        self.revision + u64::from(self.pending.is_some())
    }

    /// Expose a prospective revision to live drag grouping, but keep both stacks intact.
    pub fn stage(&mut self, label: impl Into<String>, before: T) {
        self.confirm();
        self.pending = Some(Box::new((label.into(), before)));
    }

    pub fn cancel_pending(&mut self) -> bool {
        self.pending.take().is_some()
    }

    pub fn confirm(&mut self) {
        if let Some(pending) = self.pending.take() {
            let (label, before) = *pending;
            self.push(label, before);
        }
    }

    /// Isolate one command's before-image. Neither redo nor the oldest undo entry
    /// may be evicted until the caller confirms that the command changed state.
    pub(crate) fn begin_edit(&mut self) -> Self {
        std::mem::replace(self, Self::new(1))
    }

    pub(crate) fn end_edit(&mut self, original: Self) -> Option<(String, T)> {
        let mut tentative = std::mem::replace(self, original);
        debug_assert!(tentative.revision <= 1, "one before-image per edit");
        tentative.take(true)
    }

    pub fn record(&mut self, label: impl Into<String>, before_state: T) {
        self.confirm();
        self.push(label.into(), before_state);
    }

    fn push(&mut self, label: String, before_state: T) {
        self.revision += 1;
        self.redo_stack.clear();
        self.undo_stack.push((label, before_state));
        if self.undo_stack.len() > self.max_depth {
            let excess = self.undo_stack.len() - self.max_depth;
            self.undo_stack.drain(0..excess);
        }
    }

    /// Takes out the step to undo (or to redo). Its reverse goes back in with `put_back`.
    pub fn take(&mut self, undo: bool) -> Option<(String, T)> {
        self.confirm();
        if undo {
            self.undo_stack.pop()
        } else {
            self.redo_stack.pop()
        }
    }

    pub fn put_back(&mut self, undo: bool, label: String, reverse: T) {
        self.revision += 1;
        if undo {
            self.redo_stack.push((label, reverse));
        } else {
            self.undo_stack.push((label, reverse));
        }
    }

    pub fn undo(&mut self, current: T) -> Option<(String, T)> {
        let (label, prev) = self.take(true)?;
        self.put_back(true, label.clone(), current);
        Some((label, prev))
    }

    pub fn redo(&mut self, current: T) -> Option<(String, T)> {
        let (label, next) = self.take(false)?;
        self.put_back(false, label.clone(), current);
        Some((label, next))
    }

    /// The names of the steps Undo and Redo would take next.
    pub fn next_labels(&self) -> (Option<&str>, Option<&str>) {
        if let Some((label, _)) = self.pending.as_deref() {
            return (Some(label), None);
        }
        (self.undo_stack.last().map(|(l, _)| l.as_str()), self.redo_stack.last().map(|(l, _)| l.as_str()))
    }

    /// The recorded steps, oldest first.
    pub fn into_steps(mut self) -> Vec<(String, T)> {
        self.confirm();
        self.undo_stack
    }

    /// The step Undo would take next.
    pub fn last(&self) -> Option<&T> {
        self.pending.as_deref().or_else(|| self.undo_stack.last()).map(|(_, step)| step)
    }

    pub fn can_undo(&self) -> bool {
        self.pending.is_some() || !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        self.pending.is_none() && !self.redo_stack.is_empty()
    }

    pub fn clear(&mut self) {
        self.revision += 1;
        self.pending = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_edit_keeps_both_ends_and_revision() {
        let mut h = EditHistory::new(2);
        h.record("first", 1);
        h.record("second", 2);
        h.undo(3).unwrap();
        let original = h.begin_edit();
        h.record("unchanged", 2);
        assert_eq!(h.end_edit(original), Some(("unchanged".into(), 2)));
        assert_eq!(h.revision(), 3);
        assert_eq!(h.next_labels(), (Some("first"), Some("second")));
        assert_eq!(h.redo(2).unwrap().1, 3);
        let original = h.begin_edit();
        h.record("refused", 3);
        h.end_edit(original);
        assert_eq!(h.undo(3).unwrap().1, 2);
        assert_eq!(h.undo(2).unwrap().1, 1);
    }

    #[test]
    fn history_undo_redo_lifecycle() {
        let mut h = EditHistory::new(2);
        let mut state = 10;
        h.record("add 5", state);
        state = 15;
        h.record("add 10", state);
        state = 25;
        h.record("add 1", state);
        state = 26;

        // Max depth 2 kept the latest two entries
        let (lbl, s) = h.undo(state).expect("undo 1");
        assert_eq!(lbl, "add 1");
        assert_eq!(s, 25);
        state = s;

        let (lbl2, s2) = h.undo(state).expect("undo 2");
        assert_eq!(lbl2, "add 10");
        assert_eq!(s2, 15);
        state = s2;

        assert!(!h.can_undo());
        assert!(h.can_redo());

        let (_, r1) = h.redo(state).expect("redo 1");
        assert_eq!(r1, 25);

        // 3 records + 2 undos + 1 redo, each bumps the revision
        assert_eq!(h.revision(), 6);
        h.clear();
        assert_eq!(h.revision(), 7);
    }
}
