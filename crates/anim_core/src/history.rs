#[derive(Debug, Clone)]
pub struct EditHistory<T> {
    undo_stack: Vec<(String, T)>,
    redo_stack: Vec<(String, T)>,
    max_depth: usize,
    revision: u64,
}

impl<T> EditHistory<T> {
    pub fn new(max_depth: usize) -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            max_depth: max_depth.max(1),
            revision: 0,
        }
    }

    /// Bumps on every record/undo/redo/clear, so callers can tell "something changed" cheaply.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn record(&mut self, label: impl Into<String>, before_state: T) {
        self.revision += 1;
        self.redo_stack.clear();
        self.undo_stack.push((label.into(), before_state));
        if self.undo_stack.len() > self.max_depth {
            let excess = self.undo_stack.len() - self.max_depth;
            self.undo_stack.drain(0..excess);
        }
    }

    pub fn undo(&mut self, current: T) -> Option<(String, T)> {
        let (label, prev) = self.undo_stack.pop()?;
        self.revision += 1;
        self.redo_stack.push((label.clone(), current));
        Some((label, prev))
    }

    pub fn redo(&mut self, current: T) -> Option<(String, T)> {
        let (label, next) = self.redo_stack.pop()?;
        self.revision += 1;
        self.undo_stack.push((label.clone(), current));
        Some((label, next))
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn clear(&mut self) {
        self.revision += 1;
        self.undo_stack.clear();
        self.redo_stack.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
