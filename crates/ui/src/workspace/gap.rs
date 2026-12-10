//! What is painted in the gap between two workspace panes, where the splits' resize handles sit.
//!
//! Every pane has its own rounded outline with a gap around it, so the gap alone separates the
//! panes. gpui-kit's own handle draws a hairline through the gap and a pill on it while the
//! pointer is over it; in a workspace of outlined panes that line is clutter. The handle here
//! keeps the hairline's size, so the band that takes the pointer, its resize cursor and the drag
//! stay exactly where they were, and paints it in no color.

use std::rc::Rc;

use gpui_kit::base::{ResizeHandleContext, ResizeHandleRenderer, ResizeHandleState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{AnyElement, Axis, Hsla, IntoElement as _, Styled as _, div};

use crate::theme::scale;

/// The appearance of the resize handles between the workspace panes.
pub(super) fn pane_gap_handle() -> ResizeHandleRenderer {
    Rc::new(|handle, _, _| Some(render(handle)))
}

/// The color of the line in the gap, at rest (`Idle`) and while the pointer engages it
/// (`Hovered`, `Pressed`, `Dragging`): none in every state. The resize cursor is the only
/// feedback the pointer gets (#186).
fn line_color(state: ResizeHandleState) -> Option<Hsla> {
    match state {
        ResizeHandleState::Idle
        | ResizeHandleState::Hovered
        | ResizeHandleState::Pressed
        | ResizeHandleState::Dragging => None,
    }
}

fn render(handle: &ResizeHandleContext) -> AnyElement {
    div()
        // The line fills the handle's content box exactly; a shrinkable line would collapse the
        // band that takes the pointer.
        .flex_none()
        .map(|line| match handle.axis() {
            Axis::Horizontal => line.h_full().w(scale::SIZE_BORDER),
            Axis::Vertical => line.w_full().h(scale::SIZE_BORDER),
        })
        .when_some(line_color(handle.state()), |line, color| line.bg(color))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_line_is_painted_at_rest_or_while_the_pointer_engages_the_gap() {
        // The resting color …
        assert_eq!(line_color(ResizeHandleState::Idle), None);
        // … and the active one, on hover, press and drag.
        for state in [
            ResizeHandleState::Hovered,
            ResizeHandleState::Pressed,
            ResizeHandleState::Dragging,
        ] {
            assert_eq!(line_color(state), None, "{state:?}");
        }
    }
}
