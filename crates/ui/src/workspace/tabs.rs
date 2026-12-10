//! The ordered set of open tabs and which one is active.
//!
//! Plain data, so the rules for opening, closing and cycling tabs are tested without a window.

/// An ordered list of tabs, at most one of them active.
///
/// The active tab is always valid: it is `None` exactly when the set is empty.
#[derive(Clone, Debug)]
pub struct TabSet<T> {
    tabs: Vec<T>,
    active: Option<usize>,
}

impl<T> Default for TabSet<T> {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            active: None,
        }
    }
}

impl<T> TabSet<T> {
    /// An empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of open tabs.
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    /// Whether no tab is open.
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// The tabs, in the order they are shown.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.tabs.iter()
    }

    /// The tab at `index`.
    pub fn get(&self, index: usize) -> Option<&T> {
        self.tabs.get(index)
    }

    /// The index of the active tab, or `None` when the set is empty.
    pub fn active_index(&self) -> Option<usize> {
        self.active
    }

    /// The active tab, or `None` when the set is empty.
    pub fn active(&self) -> Option<&T> {
        self.active.and_then(|index| self.tabs.get(index))
    }

    /// The index of the first tab that matches `predicate`.
    pub fn position(&self, predicate: impl FnMut(&T) -> bool) -> Option<usize> {
        self.tabs.iter().position(predicate)
    }

    /// Opens `tab` right after the active tab (or as the first tab of an empty set), makes it
    /// active, and returns its index.
    ///
    /// New tabs open next to the one being worked on, as in editors, so related tabs stay
    /// together.
    pub fn open(&mut self, tab: T) -> usize {
        let index = self.active.map_or(self.tabs.len(), |active| active + 1);
        self.tabs.insert(index, tab);
        self.active = Some(index);
        index
    }

    /// Opens `tab` at the end without changing which tab is active, and returns its index. In an
    /// empty set it becomes the active tab, as the active tab is `None` only when the set is
    /// empty.
    ///
    /// For tabs that arrive while the user works elsewhere, such as a script from an AI
    /// assistant: they must not take the user's place.
    pub fn open_background(&mut self, tab: T) -> usize {
        self.tabs.push(tab);
        if self.active.is_none() {
            self.active = Some(0);
        }
        self.tabs.len() - 1
    }

    /// Makes the tab at `index` active. Returns `false`, and changes nothing, when there is no
    /// such tab.
    pub fn activate(&mut self, index: usize) -> bool {
        if index < self.tabs.len() {
            self.active = Some(index);
            true
        } else {
            false
        }
    }

    /// Activates the next tab, wrapping from the last to the first. Returns the new active index.
    pub fn activate_next(&mut self) -> Option<usize> {
        let active = self.active?;
        self.active = Some((active + 1) % self.tabs.len());
        self.active
    }

    /// Activates the previous tab, wrapping from the first to the last. Returns the new active
    /// index.
    pub fn activate_previous(&mut self) -> Option<usize> {
        let active = self.active?;
        let len = self.tabs.len();
        self.active = Some((active + len - 1) % len);
        self.active
    }

    /// Closes the tab at `index` and returns it, or `None` when there is no such tab.
    ///
    /// Closing the active tab activates its right neighbour, or its left one when it was the
    /// last tab, as browsers do. Closing another tab keeps the active tab active.
    pub fn close(&mut self, index: usize) -> Option<T> {
        if index >= self.tabs.len() {
            return None;
        }
        let tab = self.tabs.remove(index);
        self.active = match self.active {
            _ if self.tabs.is_empty() => None,
            Some(active) if active > index => Some(active - 1),
            Some(active) if active == index => Some(active.min(self.tabs.len() - 1)),
            other => other,
        };
        Some(tab)
    }

    /// Closes the active tab and returns it, or `None` when the set is empty.
    pub fn close_active(&mut self) -> Option<T> {
        self.close(self.active?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn set(tabs: &[&'static str], active: usize) -> TabSet<&'static str> {
        let mut set = TabSet::new();
        for tab in tabs {
            set.open(*tab);
        }
        assert!(set.activate(active));
        set
    }

    fn names(set: &TabSet<&'static str>) -> Vec<&'static str> {
        set.iter().copied().collect()
    }

    #[test]
    fn a_background_tab_opens_at_the_end_and_leaves_the_active_tab() {
        let mut set = set(&["a", "b", "c"], 0);
        assert_eq!(set.open_background("d"), 3);
        assert_eq!(names(&set), ["a", "b", "c", "d"]);
        assert_eq!(set.active(), Some(&"a"));

        let mut empty = TabSet::new();
        assert_eq!(empty.open_background("x"), 0);
        assert_eq!(empty.active(), Some(&"x"));
    }

    #[test]
    fn an_empty_set_has_no_active_tab() {
        let mut set = TabSet::<&str>::new();
        assert!(set.is_empty());
        assert_eq!(set.active(), None);
        assert_eq!(set.activate_next(), None);
        assert_eq!(set.activate_previous(), None);
        assert_eq!(set.close_active(), None);
        assert!(!set.activate(0));
    }

    #[test]
    fn opening_inserts_after_the_active_tab_and_activates_it() {
        let mut set = set(&["a", "b", "c"], 0);
        assert_eq!(set.open("new"), 1);
        assert_eq!(names(&set), ["a", "new", "b", "c"]);
        assert_eq!(set.active(), Some(&"new"));
    }

    #[test]
    fn cycling_wraps_around_both_ends() {
        let mut set = set(&["a", "b", "c"], 2);
        assert_eq!(set.activate_next(), Some(0));
        assert_eq!(set.activate_previous(), Some(2));
        assert_eq!(set.activate_previous(), Some(1));
        assert_eq!(set.active(), Some(&"b"));
    }

    #[test]
    fn closing_the_active_tab_activates_its_right_neighbour() {
        let mut set = set(&["a", "b", "c"], 1);
        assert_eq!(set.close_active(), Some("b"));
        assert_eq!(set.active(), Some(&"c"));
    }

    #[test]
    fn closing_the_last_active_tab_activates_its_left_neighbour() {
        let mut set = set(&["a", "b", "c"], 2);
        assert_eq!(set.close_active(), Some("c"));
        assert_eq!(set.active(), Some(&"b"));
    }

    #[test]
    fn closing_another_tab_keeps_the_active_tab() {
        let mut set = set(&["a", "b", "c"], 2);
        assert_eq!(set.close(0), Some("a"));
        assert_eq!(set.active(), Some(&"c"));
        assert_eq!(set.close(1), Some("c"));
        assert_eq!(set.active(), Some(&"b"));
        assert_eq!(set.close(5), None);
    }

    #[test]
    fn closing_the_only_tab_empties_the_set() {
        let mut set = set(&["a"], 0);
        assert_eq!(set.close_active(), Some("a"));
        assert!(set.is_empty());
        assert_eq!(set.active_index(), None);
    }

    #[derive(Clone, Debug)]
    enum Op {
        Open,
        Activate(usize),
        Next,
        Previous,
        Close(usize),
        CloseActive,
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            Just(Op::Open),
            (0..8usize).prop_map(Op::Activate),
            Just(Op::Next),
            Just(Op::Previous),
            (0..8usize).prop_map(Op::Close),
            Just(Op::CloseActive),
        ]
    }

    proptest! {
        /// Whatever happens, the active tab is valid, tabs keep their relative order, and a tab
        /// that stays open and was active stays active when another tab closes.
        #[test]
        fn any_sequence_keeps_the_set_consistent(ops in prop::collection::vec(op(), 0..64)) {
            let mut set = TabSet::new();
            let mut next_id = 0u32;
            for op in ops {
                let before: Vec<u32> = set.iter().copied().collect();
                let active_before = set.active().copied();
                match op {
                    Op::Open => {
                        set.open(next_id);
                        next_id += 1;
                        prop_assert_eq!(set.len(), before.len() + 1);
                        prop_assert_eq!(set.active().copied(), Some(next_id - 1));
                    }
                    Op::Activate(index) => {
                        prop_assert_eq!(set.activate(index), index < before.len());
                    }
                    Op::Next | Op::Previous => {
                        if matches!(op, Op::Next) { set.activate_next(); } else { set.activate_previous(); }
                        prop_assert_eq!(set.iter().copied().collect::<Vec<_>>(), before.clone());
                        if before.len() > 1 {
                            prop_assert_ne!(set.active().copied(), active_before);
                        }
                    }
                    Op::Close(index) => {
                        let closed = set.close(index);
                        prop_assert_eq!(closed, before.get(index).copied());
                        if closed.is_some() && closed != active_before {
                            prop_assert_eq!(set.active().copied(), active_before);
                        }
                    }
                    Op::CloseActive => {
                        prop_assert_eq!(set.close_active(), active_before);
                    }
                }
                let after: Vec<u32> = set.iter().copied().collect();
                let kept: Vec<u32> = before.iter().copied().filter(|id| after.contains(id)).collect();
                let old: Vec<u32> = after.iter().copied().filter(|id| before.contains(id)).collect();
                prop_assert_eq!(kept, old, "tabs keep their relative order");
                prop_assert_eq!(set.active_index().is_none(), set.is_empty());
                prop_assert!(set.active_index().is_none_or(|index| index < set.len()));
            }
        }
    }
}
