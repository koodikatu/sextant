//! Room for the scrollbar at the trailing end of list rows.
//!
//! gpui-kit draws a list's scrollbar over the trailing edge of its rows and takes no room from
//! them. The content of our list rows therefore ends [`scale::SIZE_SCROLLBAR`] early, so the
//! scrollbar never covers what a row shows at its end, such as a shortcut, a note or the mark
//! of the current choice. The room is kept whether or not the list scrolls, so nothing moves
//! when a list grows long enough to scroll.

use gpui_kit::component::h_flex;
use gpui_kit::{IntoElement, ParentElement as _, Styled as _, TestSupportExt as _, prelude::*};

use crate::theme::scale;

/// The id of the space a row's content is laid out in, by which tests find where it ends.
pub const ROW_CONTENT: &str = "list-row-content";

/// A list row's `content`, laid out in the width the list gives the row less the scrollbar's
/// width at its trailing end.
pub fn row_content(content: impl IntoElement) -> impl IntoElement {
    h_flex().flex_1().min_w_0().pr(scale::SIZE_SCROLLBAR).child(
        h_flex()
            .id(ROW_CONTENT)
            .test_support()
            .flex_1()
            .min_w_0()
            .child(content),
    )
}

/// Checks, in the window's last frame, that the content of every row of the list `list` inside
/// the element `scope` ends before the scrollbar, and returns how many rows were checked.
#[cfg(test)]
pub(crate) fn assert_rows_clear_the_scrollbar(
    window: &gpui_kit::Window,
    scope: &str,
    list: &str,
) -> usize {
    use gpui_kit::ElementId;
    use gpui_kit::test::TestQueryExt as _;

    let scope = ElementId::Name(scope.into());
    let list = ElementId::Name(list.into());
    let row = ElementId::Name(ROW_CONTENT.into());
    let elements: Vec<_> = window
        .elements()
        .into_iter()
        .filter(|element| element.path().contains(&scope))
        .collect();
    let lists: Vec<_> = elements
        .iter()
        .filter(|element| element.path().last() == Some(&list))
        .collect();
    assert_eq!(lists.len(), 1, "one list {list:?} in {scope:?}");
    let scrollbar_starts = lists[0].bounds().right() - scale::SIZE_SCROLLBAR;
    let rows: Vec<_> = elements
        .iter()
        .filter(|element| element.path().last() == Some(&row) && element.visible())
        .collect();
    for row in &rows {
        assert!(
            row.bounds().right() <= scrollbar_starts,
            "a row of {list:?} ends at {:?}, under the scrollbar, which starts at \
             {scrollbar_starts:?}: {:?}",
            row.bounds().right(),
            row.path(),
        );
    }
    rows.len()
}
