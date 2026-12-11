//! The product tour in the workspace ([`crate::tour`]): starting it, moving through its steps,
//! ending it, and drawing its callout next to the area each step points at.

use gpui_kit::{
    Anchor as Corner, AnyElement, Context, IntoElement, Pixels, Point, TestSupportExt as _, Window,
    anchored, deferred, div, point, prelude::*,
};

use super::{Area, Workspace};
use crate::theme::{ActiveTokens as _, scale};
use crate::tour::{self, Anchor, Ending, ProductTour};

/// Draws the callout over the panes, and under dialogs (gpui-kit draws them from priority 10 up),
/// so the command palette opened during the tour covers it.
const CALLOUT_PRIORITY: usize = 1;

impl Workspace {
    /// The running tour, if any.
    pub fn tour(&self) -> Option<&ProductTour> {
        self.tour.as_ref()
    }

    /// Starts the product tour on its first step and moves focus to its callout. While the tour
    /// runs, moves focus back to it on the step it shows, and focus returns to where it was
    /// called from when the tour ends.
    pub fn start_tour(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The callout moves with the arrows: they must not resize behind it.
        self.end_resize_mode(cx);
        let focused = window.focused(cx);
        match &mut self.tour {
            Some(tour) => {
                if !tour.focus_handle().contains_focused(window, cx) {
                    tour.return_to(focused);
                }
            }
            None => {
                tracing::debug!("product tour started");
                self.tour = Some(ProductTour::new(cx.focus_handle(), focused));
            }
        }
        self.show_tour_step(window, cx);
    }

    /// Goes on to the tour's next step, or finishes the tour on its last one.
    pub fn next_tour_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tour) = &mut self.tour else {
            return;
        };
        match tour.advance() {
            Some(ending) => self.end_tour(ending, window, cx),
            None => self.show_tour_step(window, cx),
        }
    }

    /// Goes back to the tour's previous step. Does nothing on the first one.
    pub fn previous_tour_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tour) = &mut self.tour
            && tour.back()
        {
            self.show_tour_step(window, cx);
        }
    }

    /// Ends the tour and remembers how, so the empty editor area no longer offers it. While the
    /// callout has focus, focus goes back to where it was when the tour started; when the user
    /// moved focus elsewhere meanwhile, it stays there.
    pub fn end_tour(&mut self, ending: Ending, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tour) = self.tour.take() else {
            return;
        };
        tracing::debug!(?ending, step = tour.number(), "product tour ended");
        let callout_had_focus =
            tour.focus_handle().contains_focused(window, cx) || window.focused(cx).is_none();
        if callout_had_focus {
            match tour.return_focus() {
                Some(handle) => handle.focus(window, cx),
                None => self.focus_area(Area::Editor, window, cx),
            }
        }
        tour::remember(ending, cx);
        cx.notify();
    }

    /// Whether `anchor` is drawn now. The editor area, the status bar and the window always
    /// are.
    pub fn is_anchor_shown(&self, anchor: Anchor) -> bool {
        match anchor {
            Anchor::Area(area) => self.is_visible(area),
            Anchor::StatusBar | Anchor::Window => true,
        }
    }

    /// Where the tour's callout shows now, while the tour runs.
    pub fn tour_placement(&self) -> Option<Anchor> {
        self.tour
            .as_ref()
            .map(|tour| tour.placement(|anchor| self.is_anchor_shown(anchor)))
    }

    /// Shows the step the tour is on: a hidden panel it points at is shown, as the area's focus
    /// command does, and the callout takes focus.
    fn show_tour_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tour) = &self.tour else {
            return;
        };
        let anchor = tour.step().anchor();
        let callout = tour.focus_handle().clone();
        match anchor {
            Anchor::Area(Area::Sidebar) => self.sidebar_visible = true,
            Anchor::Area(Area::Results) => self.results_visible = true,
            Anchor::Area(Area::Editor) => self.editor_visible = true,
            Anchor::StatusBar | Anchor::Window => {}
        }
        callout.focus(window, cx);
        cx.notify();
    }

    /// The tour's outline around `anchor`, and its callout next to it, while the tour's step
    /// shows there. The element that draws `anchor` adds them as its last children; it must be
    /// positioned (`relative`).
    pub(super) fn render_tour_at(
        &self,
        anchor: Anchor,
        window: &Window,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(tour) = &self.tour else {
            return Vec::new();
        };
        if self.tour_placement() != Some(anchor) {
            return Vec::new();
        }
        let callout = tour::callout(tour, window, cx);
        let Some((corner, offset)) = callout_corner(anchor) else {
            // No one place: the callout shows at the top of the window, over the panes.
            return vec![
                div()
                    .absolute()
                    .top(scale::SPACE_XXL)
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(callout)
                    .into_any_element(),
            ];
        };
        let tokens = cx.tokens();
        let outline = div()
            .id("tour-outline")
            .test_support()
            .absolute()
            .top(-scale::SIZE_BORDER)
            .left(-scale::SIZE_BORDER)
            .right(-scale::SIZE_BORDER)
            .bottom(-scale::SIZE_BORDER)
            .rounded(if anchor == Anchor::StatusBar {
                scale::RADIUS_SM
            } else {
                scale::RADIUS_LG
            })
            .border(scale::SIZE_FOCUS_RING)
            .border_color(tokens.accent);
        // A point on the anchor's edge. The callout hangs from it by `corner`, drawn above
        // everything else and moved inside the window when it would not fit.
        let point = div().absolute();
        let point = match anchor {
            Anchor::Area(Area::Sidebar) => point.top(scale::SPACE_LG).right_0(),
            Anchor::Area(Area::Editor) => point.bottom(scale::SPACE_LG).right(scale::SPACE_LG),
            Anchor::Area(Area::Results) => point.top_0().right(scale::SPACE_LG),
            Anchor::StatusBar | Anchor::Window => point.top_0().left(scale::SPACE_MD),
        };
        vec![
            outline.into_any_element(),
            point
                .child(
                    deferred(
                        anchored()
                            .anchor(corner)
                            .offset(offset)
                            .snap_to_window_with_margin(scale::SPACE_SM)
                            .child(callout),
                    )
                    .with_priority(CALLOUT_PRIORITY),
                )
                .into_any_element(),
        ]
    }
}

/// The corner of the callout that hangs from its anchor, and how far it is moved from it, or
/// `None` when the callout doesn't hang from an anchor.
fn callout_corner(anchor: Anchor) -> Option<(Corner, Point<Pixels>)> {
    let gap = scale::SPACE_SM;
    match anchor {
        // Beside the sidebar, over the editor.
        Anchor::Area(Area::Sidebar) => Some((Corner::TopLeft, point(gap, Pixels::ZERO))),
        // In the editor's lower right corner.
        Anchor::Area(Area::Editor) => {
            Some((Corner::BottomRight, point(Pixels::ZERO, Pixels::ZERO)))
        }
        // Above the results panel, on the right.
        Anchor::Area(Area::Results) => Some((Corner::BottomRight, point(Pixels::ZERO, -gap))),
        // Above the status bar, on the left, where the connection and its environment show.
        Anchor::StatusBar => Some((Corner::BottomLeft, point(Pixels::ZERO, -gap))),
        Anchor::Window => None,
    }
}
