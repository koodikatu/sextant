//! The areas of the workspace that keyboard focus moves between.

/// One of the three areas of the main window. Focus is always in exactly one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Area {
    /// The sidebar on the left: connections and the schema.
    Sidebar,
    /// The tabs in the middle: SQL editors and table views.
    Editor,
    /// The results panel at the bottom.
    Results,
}

impl Area {
    /// Every area, in the order focus cycles through them: left to right, top to bottom.
    pub const ALL: [Area; 3] = [Area::Sidebar, Area::Editor, Area::Results];

    /// The next area after `from` that `is_visible` accepts, wrapping around. From no area,
    /// the first visible one. The editor and the results are never both hidden, so there always
    /// is one; should none be visible, the editor.
    pub fn next(from: Option<Area>, is_visible: impl Fn(Area) -> bool) -> Area {
        Self::step(from, 1, is_visible)
    }

    /// The previous area before `from` that `is_visible` accepts, wrapping around. From no
    /// area, the last visible one.
    pub fn previous(from: Option<Area>, is_visible: impl Fn(Area) -> bool) -> Area {
        Self::step(from, Self::ALL.len() - 1, is_visible)
    }

    fn step(from: Option<Area>, by: usize, is_visible: impl Fn(Area) -> bool) -> Area {
        let len = Self::ALL.len();
        // From no area, start one step "before" the first (or "after" the last) area.
        let start = match from {
            Some(area) => area.index(),
            None if by == 1 => len - 1,
            None => 0,
        };
        (1..=len)
            .map(|offset| Self::ALL[(start + offset * by) % len])
            .find(|area| is_visible(*area))
            .unwrap_or(Area::Editor)
    }

    fn index(self) -> usize {
        match self {
            Area::Sidebar => 0,
            Area::Editor => 1,
            Area::Results => 2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(_: Area) -> bool {
        true
    }

    #[test]
    fn next_cycles_through_every_area() {
        assert_eq!(Area::next(None, all), Area::Sidebar);
        assert_eq!(Area::next(Some(Area::Sidebar), all), Area::Editor);
        assert_eq!(Area::next(Some(Area::Editor), all), Area::Results);
        assert_eq!(Area::next(Some(Area::Results), all), Area::Sidebar);
    }

    #[test]
    fn previous_cycles_backwards() {
        assert_eq!(Area::previous(None, all), Area::Results);
        assert_eq!(Area::previous(Some(Area::Results), all), Area::Editor);
        assert_eq!(Area::previous(Some(Area::Editor), all), Area::Sidebar);
        assert_eq!(Area::previous(Some(Area::Sidebar), all), Area::Results);
    }

    #[test]
    fn hidden_areas_are_skipped() {
        let only_editor = |area| area == Area::Editor;
        for from in [
            None,
            Some(Area::Sidebar),
            Some(Area::Editor),
            Some(Area::Results),
        ] {
            assert_eq!(Area::next(from, only_editor), Area::Editor);
            assert_eq!(Area::previous(from, only_editor), Area::Editor);
        }
        let no_sidebar = |area| area != Area::Sidebar;
        assert_eq!(Area::next(Some(Area::Results), no_sidebar), Area::Editor);
        assert_eq!(
            Area::previous(Some(Area::Editor), no_sidebar),
            Area::Results
        );
        let no_editor = |area| area != Area::Editor;
        assert_eq!(Area::next(Some(Area::Sidebar), no_editor), Area::Results);
        assert_eq!(
            Area::previous(Some(Area::Results), no_editor),
            Area::Sidebar
        );
        assert_eq!(Area::next(None, no_editor), Area::Sidebar);
        let only_results = |area| area == Area::Results;
        assert_eq!(Area::next(Some(Area::Results), only_results), Area::Results);
        assert_eq!(
            Area::previous(Some(Area::Editor), only_results),
            Area::Results
        );
    }

    #[test]
    fn with_nothing_visible_focus_goes_to_the_editor() {
        let nothing = |_| false;
        assert_eq!(Area::next(Some(Area::Results), nothing), Area::Editor);
        assert_eq!(Area::previous(None, nothing), Area::Editor);
    }
}
