use std::fs;
use std::path::Path;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, Bounds, Entity, Pixels, TestAppContext, px};
use sextant_store::keymap::BindingChange;
use sextant_store::state::{self, STATE_FILE, TourStatus};

use super::*;
use crate::keymap;
use crate::workspace::{Area, Workspace};

// The model.

#[gpui_kit::test]
fn every_step_has_text_and_registered_commands(cx: &mut TestAppContext) {
    cx.update(crate::init);
    assert!(Step::ALL.len() <= 7, "the tour stays short");
    cx.update(|cx| {
        for step in Step::ALL {
            let title = step.title(cx);
            let body = step.body(cx);
            assert!(!title.is_empty() && !title.starts_with("tour-"), "{step:?}");
            assert!(!body.is_empty() && !body.starts_with("tour-"), "{step:?}");
            assert!(!step.commands().is_empty(), "{step:?} shows no shortcut");
            for action in step.commands() {
                assert!(
                    commands::find(cx, action.name()).is_some(),
                    "{step:?}: {} isn't a command",
                    action.name()
                );
            }
        }
    });
    // Every area the tour points at is covered, plus the status bar and the window.
    let anchors: Vec<Anchor> = Step::ALL.iter().map(|step| step.anchor()).collect();
    for anchor in [
        Anchor::Area(Area::Sidebar),
        Anchor::Area(Area::Editor),
        Anchor::Area(Area::Results),
        Anchor::StatusBar,
        Anchor::Window,
    ] {
        assert!(anchors.contains(&anchor), "{anchor:?}");
    }
}

fn tour(cx: &mut TestAppContext) -> ProductTour {
    let (callout, previous) = cx.update(|cx| (cx.focus_handle(), cx.focus_handle()));
    ProductTour::new(callout, Some(previous))
}

#[gpui_kit::test]
fn the_tour_goes_through_its_steps_in_order(cx: &mut TestAppContext) {
    let mut tour = tour(cx);
    assert_eq!(tour.step(), Step::Connections);
    assert_eq!(tour.number(), 1);
    assert!(tour.is_first());
    assert!(!tour.back(), "nothing before the first step");
    assert_eq!(tour.step(), Step::Connections);

    let mut seen = vec![tour.step()];
    while tour.advance().is_none() {
        seen.push(tour.step());
    }
    assert_eq!(seen, Step::ALL);
    assert!(tour.is_last());
    assert_eq!(tour.number(), Step::ALL.len());
    // Going on from the last step finishes the tour, which stays on it.
    assert_eq!(tour.advance(), Some(Ending::Finished));
    assert_eq!(tour.step(), Step::Queries);

    assert!(tour.back());
    assert_eq!(tour.step(), Step::CommandPalette);
    assert!(!tour.is_last());
}

#[gpui_kit::test]
fn focus_returns_to_where_the_tour_was_started_or_resumed_from(cx: &mut TestAppContext) {
    let (callout, first, second) =
        cx.update(|cx| (cx.focus_handle(), cx.focus_handle(), cx.focus_handle()));
    let mut tour = ProductTour::new(callout.clone(), Some(first.clone()));
    assert_eq!(tour.focus_handle(), &callout);
    assert_eq!(tour.return_focus(), Some(&first));
    tour.return_to(Some(second.clone()));
    assert_eq!(tour.return_focus(), Some(&second));
    tour.return_to(None);
    assert_eq!(tour.return_focus(), None);
}

#[gpui_kit::test]
fn a_hidden_anchor_moves_the_callout_to_the_window(cx: &mut TestAppContext) {
    let mut tour = tour(cx);
    assert_eq!(tour.placement(|_| true), Anchor::Area(Area::Sidebar));
    assert_eq!(tour.placement(|_| false), Anchor::Window);
    tour.advance();
    assert_eq!(tour.placement(|_| true), Anchor::StatusBar);
}

#[gpui_kit::test]
fn a_tour_ended_before_the_file_is_read_wins(cx: &mut TestAppContext) {
    cx.update(|cx| {
        assert_eq!(status(cx), TourStatus::NotSeen);
        // Nothing ended yet: the file's word counts, and nothing needs saving.
        assert!(!restore(TourStatus::Dismissed, cx));
        assert_eq!(status(cx), TourStatus::Dismissed);
    });
    cx.update(|cx| {
        remember(Ending::Finished, cx);
        assert_eq!(status(cx), TourStatus::Finished);
        // The file is older than what happened in this run: this run's ending stays, and is
        // saved, unless the file already says so.
        assert!(restore(TourStatus::NotSeen, cx));
        assert_eq!(status(cx), TourStatus::Finished);
        assert!(!restore(TourStatus::Finished, cx));
    });
}

#[gpui_kit::test]
fn an_action_without_a_shortcut_shows_none(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let window = cx.add_empty_window();
    window.update(|window, cx| {
        assert_eq!(shortcut(&StartProductTour, window, cx), None);
        let next = shortcut(&NextTourStep, window, cx).expect("next has keys");
        assert_eq!(next.len(), 1, "a single keystroke");
    });
}

// The tour in the main window.

struct Harness {
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
}

impl Harness {
    async fn open(cx: &mut TestAppContext) -> Self {
        cx.update(crate::init);
        Self::open_window(cx).await
    }

    /// Starts the app the way `main` does, with the state file at `path`, and waits until it
    /// has been read.
    async fn open_with_state(cx: &mut TestAppContext, path: &Path) -> Self {
        cx.update(crate::init);
        let loaded = cx.update(|cx| crate::app_state::load(path.to_path_buf(), cx));
        cx.run_until_parked();
        loaded.await;
        Self::open_window(cx).await
    }

    async fn open_window(cx: &mut TestAppContext) -> Self {
        let (window, workspace) = cx.update(crate::open_main_window).await.unwrap();
        let harness = Self { window, workspace };
        harness.render(cx);
        harness
    }

    fn render(&self, cx: &mut TestAppContext) {
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        cx.simulate_keystrokes(self.window, keys);
        self.render(cx);
    }

    fn read<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&Workspace, &Window, &App) -> R,
    ) -> R {
        let workspace = self.workspace.clone();
        cx.update_window(self.window, |_, window, cx| {
            f(workspace.read(cx), window, cx)
        })
        .unwrap()
    }

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        cx.update_window(self.window, |_, window, cx| window.click(id, cx))
            .unwrap();
        self.render(cx);
    }

    /// Whether the element `id` is drawn.
    fn shows(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        self.read(cx, |_, window, _| window.try_find(id).is_some())
    }

    fn bounds(&self, cx: &mut TestAppContext, id: &'static str) -> Bounds<Pixels> {
        self.read(cx, |_, window, _| window.find(id).bounds())
    }

    /// The number of the step shown, or `None` when the tour isn't running.
    fn step(&self, cx: &mut TestAppContext) -> Option<usize> {
        self.read(cx, |workspace, _, _| {
            workspace.tour().map(ProductTour::number)
        })
    }

    fn callout_has_focus(&self, cx: &mut TestAppContext) -> bool {
        self.read(cx, |workspace, window, _| {
            workspace
                .tour()
                .is_some_and(|tour| tour.focus_handle().is_focused(window))
        })
    }

    fn focused(&self, cx: &mut TestAppContext) -> Option<Area> {
        self.read(cx, |workspace, window, cx| {
            workspace.focused_area(window, cx)
        })
    }

    fn placement(&self, cx: &mut TestAppContext) -> Option<Anchor> {
        self.read(cx, |workspace, _, _| workspace.tour_placement())
    }

    /// Runs the command labeled `label` from the command palette.
    fn run_command(&self, cx: &mut TestAppContext, label: &str) {
        self.press(cx, "secondary-shift-p");
        cx.simulate_input(self.window, label);
        self.render(cx);
        let palette = self
            .read(cx, |workspace, _, _| workspace.command_palette())
            .expect("the palette is open");
        let first = palette.read_with(cx, |palette, _| palette.labels().first().cloned());
        assert_eq!(first.as_deref(), Some(label));
        self.press(cx, "enter");
    }

    /// The keys shown for `action` in the callout, as they are read out.
    fn shown_keys(&self, cx: &mut TestAppContext, action: &str) -> Option<String> {
        let id = format!("tour-shortcut-{action}");
        self.read(cx, |_, window, _| {
            window
                .try_find(ElementId::Name(id.into()))
                .and_then(|keys| keys.label().map(str::to_owned))
        })
    }
}

/// How `keys`, written with `secondary`, read out on this platform.
fn spoken(keys: &str) -> String {
    let main = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    // Parsing needs text that lives as long as the test.
    let keys: &'static str = Box::leak(keys.replace("secondary", main).into_boxed_str());
    let strokes: Vec<String> = keys
        .split(' ')
        .map(|stroke| Kbd::format(&Keystroke::parse(stroke).unwrap()))
        .collect();
    strokes.join(" ")
}

#[gpui_kit::test]
async fn the_empty_state_offers_the_tour_until_it_is_dismissed_even_after_a_restart(
    first_run: &mut TestAppContext,
    second_run: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state").join(STATE_FILE);

    let ws = Harness::open_with_state(first_run, &path).await;
    assert!(ws.shows(first_run, "workspace-empty-take-tour"));
    ws.click(first_run, "workspace-empty-take-tour");
    assert_eq!(ws.step(first_run), Some(1));
    assert!(ws.callout_has_focus(first_run));
    assert!(ws.shows(first_run, "tour-callout"));
    // While the tour runs, the offer steps aside.
    assert!(!ws.shows(first_run, "workspace-empty-take-tour"));

    ws.press(first_run, "escape");
    assert_eq!(ws.step(first_run), None);
    assert!(!ws.shows(first_run, "tour-callout"));
    assert!(!ws.shows(first_run, "workspace-empty-take-tour"));
    let saved = state::parse(&fs::read_to_string(&path).unwrap());
    assert_eq!(saved.problems, []);
    assert_eq!(saved.state.tour(), TourStatus::Dismissed);

    let ws = Harness::open_with_state(second_run, &path).await;
    assert!(!ws.shows(second_run, "workspace-empty-take-tour"));
    assert_eq!(second_run.update(|cx| status(cx)), TourStatus::Dismissed);
}

#[gpui_kit::test]
async fn finishing_the_tour_is_remembered_and_it_can_be_replayed_from_the_palette(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(STATE_FILE);
    let ws = Harness::open_with_state(cx, &path).await;

    ws.run_command(cx, "Start product tour");
    assert_eq!(ws.step(cx), Some(1));
    for step in 2..=Step::ALL.len() {
        ws.press(cx, "right");
        assert_eq!(ws.step(cx), Some(step));
    }
    // Next on the last step is Done.
    ws.press(cx, "right");
    assert_eq!(ws.step(cx), None);
    let saved = state::parse(&fs::read_to_string(&path).unwrap());
    assert_eq!(saved.state.tour(), TourStatus::Finished);
    assert!(!ws.shows(cx, "workspace-empty-take-tour"));

    // The palette replays it at any time, from the first step.
    ws.run_command(cx, "Start product tour");
    assert_eq!(ws.step(cx), Some(1));
    assert!(ws.callout_has_focus(cx));
    ws.click(cx, "tour-skip");
    assert_eq!(ws.step(cx), None);
    let saved = state::parse(&fs::read_to_string(&path).unwrap());
    assert_eq!(
        saved.state.tour(),
        TourStatus::Dismissed,
        "the last ending counts"
    );
}

#[gpui_kit::test]
async fn next_back_skip_and_escape_work_from_the_keyboard(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.run_command(cx, "Start product tour");
    assert_eq!(ws.step(cx), Some(1));

    ws.press(cx, "right");
    assert_eq!(ws.step(cx), Some(2));
    ws.press(cx, "enter");
    assert_eq!(ws.step(cx), Some(3));
    ws.press(cx, "left");
    assert_eq!(ws.step(cx), Some(2));
    ws.press(cx, "left");
    ws.press(cx, "left");
    assert_eq!(ws.step(cx), Some(1), "Back stops at the first step");

    // The buttons run the same commands.
    ws.click(cx, "tour-next");
    assert_eq!(ws.step(cx), Some(2));
    ws.click(cx, "tour-back");
    assert_eq!(ws.step(cx), Some(1));

    // The steps are in the palette while the tour runs, and nowhere else.
    ws.run_command(cx, "Product tour: next step");
    assert_eq!(ws.step(cx), Some(2));
    ws.run_command(cx, "Product tour: skip the rest");
    assert_eq!(ws.step(cx), None);
    assert_eq!(cx.update(|cx| status(cx)), TourStatus::Dismissed);
    // Ended, Escape and the arrows do nothing to it.
    ws.press(cx, "escape");
    ws.press(cx, "right");
    assert_eq!(ws.step(cx), None);
}

#[gpui_kit::test]
async fn focus_goes_back_to_where_it_was_when_the_tour_ends(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.press(cx, "secondary-3");
    assert_eq!(ws.focused(cx), Some(Area::Results));

    ws.run_command(cx, "Start product tour");
    assert!(ws.callout_has_focus(cx));
    ws.press(cx, "escape");
    assert_eq!(ws.focused(cx), Some(Area::Results));
    assert!(!ws.callout_has_focus(cx));

    // Focus moved away while the tour runs: the user keeps working there, and ending the tour
    // leaves focus where it is.
    ws.run_command(cx, "Start product tour");
    ws.press(cx, "right");
    ws.press(cx, "right");
    assert_eq!(ws.step(cx), Some(3));
    ws.press(cx, "secondary-1");
    assert_eq!(ws.focused(cx), Some(Area::Sidebar));
    assert!(!ws.callout_has_focus(cx));
    assert_eq!(ws.step(cx), Some(3), "the tour stays");

    // Starting it again moves focus back to it, on the same step; ending it then returns focus
    // to where the user came back from.
    ws.run_command(cx, "Start product tour");
    assert!(ws.callout_has_focus(cx));
    assert_eq!(ws.step(cx), Some(3));
    ws.press(cx, "escape");
    assert_eq!(ws.focused(cx), Some(Area::Sidebar));

    ws.run_command(cx, "Start product tour");
    ws.press(cx, "secondary-2");
    ws.run_command(cx, "Product tour: skip the rest");
    assert_eq!(ws.step(cx), None);
    assert_eq!(ws.focused(cx), Some(Area::Editor));
}

#[gpui_kit::test]
async fn each_step_shows_the_current_shortcuts_even_after_a_change(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.run_command(cx, "Start product tour");
    assert_eq!(
        ws.shown_keys(cx, "workspace::NewConnection"),
        Some(spoken("secondary-shift-n"))
    );
    assert_eq!(
        ws.shown_keys(cx, "workspace::ToggleSidebar"),
        Some(spoken("secondary-b"))
    );
    let next = ws.read(cx, |_, window, _| {
        window.find("tour-next-keys").label().map(str::to_owned)
    });
    assert!(next.is_some(), "Next shows its key");

    cx.update(|cx| {
        keymap::change(
            "workspace::NewConnection",
            BindingChange::Set(vec!["secondary-alt-n".into()]),
            cx,
        );
        keymap::change(
            "workspace::ToggleSidebar",
            BindingChange::Set(Vec::new()),
            cx,
        );
    });
    ws.render(cx);
    assert_eq!(
        ws.shown_keys(cx, "workspace::NewConnection"),
        Some(spoken("secondary-alt-n"))
    );
    assert_eq!(ws.shown_keys(cx, "workspace::ToggleSidebar"), None);

    // A step's own chords show whole.
    for _ in 0..4 {
        ws.press(cx, "right");
    }
    assert_eq!(
        ws.read(cx, |w, _, _| w.tour().map(ProductTour::step)),
        Some(Step::Transactions)
    );
    assert_eq!(
        ws.shown_keys(cx, "transactions::ToggleAutoCommit"),
        Some(spoken("secondary-alt-x a"))
    );

    // The tour's own keys can be changed too.
    cx.update(|cx| {
        keymap::change(
            "tour::NextTourStep",
            BindingChange::Set(vec!["n".into()]),
            cx,
        );
    });
    ws.render(cx);
    ws.press(cx, "n");
    assert_eq!(
        ws.read(cx, |w, _, _| w.tour().map(ProductTour::step)),
        Some(Step::CommandPalette)
    );
    ws.press(cx, "right");
    assert_eq!(
        ws.read(cx, |w, _, _| w.tour().map(ProductTour::step)),
        Some(Step::CommandPalette),
        "the old key no longer goes on"
    );
}

#[gpui_kit::test]
async fn a_hidden_area_is_shown_for_its_step_and_the_tour_never_breaks(cx: &mut TestAppContext) {
    // No saved connections: the status bar shows that there is none.
    let ws = Harness::open(cx).await;
    ws.press(cx, "secondary-b");
    ws.press(cx, "secondary-j");
    let visible = |ws: &Harness, cx: &mut TestAppContext| {
        ws.read(cx, |workspace, _, _| {
            (workspace.sidebar_visible(), workspace.results_visible())
        })
    };
    assert_eq!(visible(&ws, cx), (false, false));

    ws.run_command(cx, "Start product tour");
    assert_eq!(
        visible(&ws, cx),
        (true, false),
        "the sidebar's step shows it"
    );
    assert_eq!(ws.placement(cx), Some(Anchor::Area(Area::Sidebar)));
    assert!(ws.shows(cx, "tour-outline"));

    ws.press(cx, "right");
    assert_eq!(ws.placement(cx), Some(Anchor::StatusBar));
    ws.press(cx, "right");
    assert_eq!(ws.placement(cx), Some(Anchor::Area(Area::Editor)));
    ws.press(cx, "right");
    assert_eq!(
        visible(&ws, cx),
        (true, true),
        "the results' step shows them"
    );
    assert_eq!(ws.placement(cx), Some(Anchor::Area(Area::Results)));

    // Hidden while its step shows: the callout moves to the top of the window and goes on.
    ws.press(cx, "secondary-j");
    assert_eq!(visible(&ws, cx), (true, false));
    assert_eq!(ws.placement(cx), Some(Anchor::Window));
    assert!(ws.shows(cx, "tour-callout"));
    assert!(!ws.shows(cx, "tour-outline"), "nothing to outline");
    ws.run_command(cx, "Start product tour");
    ws.press(cx, "right");
    assert_eq!(ws.placement(cx), Some(Anchor::StatusBar));
    ws.press(cx, "right");
    ws.press(cx, "right");
    assert_eq!(ws.placement(cx), Some(Anchor::Window));
    assert!(ws.shows(cx, "tour-callout"));
}

#[gpui_kit::test]
async fn the_callout_shows_next_to_the_area_it_points_at(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.run_command(cx, "Start product tour");
    let sidebar = ws.bounds(cx, "workspace-sidebar");
    let callout = ws.bounds(cx, "tour-callout");
    assert!(
        callout.left() >= sidebar.right() - px(1.),
        "beside the sidebar: {callout:?} {sidebar:?}"
    );

    ws.press(cx, "right");
    let status_bar = ws.bounds(cx, "workspace-status-bar");
    let callout = ws.bounds(cx, "tour-callout");
    assert!(
        callout.bottom() <= status_bar.top() + px(1.),
        "above the status bar"
    );

    ws.press(cx, "right");
    ws.press(cx, "right");
    let results = ws.bounds(cx, "workspace-results");
    let callout = ws.bounds(cx, "tour-callout");
    assert!(
        callout.bottom() <= results.top() + px(1.),
        "above the results"
    );

    ws.press(cx, "right");
    ws.press(cx, "right");
    let window = ws.read(cx, |_, window, _| window.viewport_size());
    let callout = ws.bounds(cx, "tour-callout");
    assert!(
        callout.top() < window.height / 2.,
        "at the top of the window"
    );
}

#[gpui_kit::test]
async fn a_state_file_from_before_the_tour_is_upgraded(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(STATE_FILE);
    fs::write(
        &path,
        "version = 1\n[palette]\nrecent = [\"workspace::ToggleSidebar\"]\n",
    )
    .unwrap();

    let ws = Harness::open_with_state(cx, &path).await;
    // Someone who used an earlier version is offered the tour once, too.
    assert!(ws.shows(cx, "workspace-empty-take-tour"));
    assert_eq!(
        cx.update(|cx| crate::palette::recent(cx).to_vec()),
        ["workspace::ToggleSidebar"]
    );
    ws.click(cx, "workspace-empty-take-tour");
    ws.press(cx, "escape");

    let text = fs::read_to_string(&path).unwrap();
    assert!(
        text.contains(&format!("version = {}", state::FORMAT_VERSION)),
        "{text}"
    );
    let saved = state::parse(&text);
    assert_eq!(saved.problems, []);
    assert_eq!(saved.upgraded_from, None);
    assert_eq!(saved.state.tour(), TourStatus::Dismissed);
    assert_eq!(saved.state.recent_commands(), ["workspace::ToggleSidebar"]);
}

#[gpui_kit::test]
async fn the_offer_waits_until_the_state_file_is_read(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(STATE_FILE);
    fs::write(&path, "version = 2\n[tour]\nstatus = \"finished\"\n").unwrap();
    cx.update(crate::init);
    let loaded = cx.update(|cx| crate::app_state::load(path.clone(), cx));
    // Not read yet: a tour finished in an earlier run must not be offered for a moment.
    assert!(!cx.update(|cx| is_offered(cx)));
    cx.run_until_parked();
    loaded.await;
    assert!(!cx.update(|cx| is_offered(cx)));
    assert_eq!(cx.update(|cx| status(cx)), TourStatus::Finished);
}

#[gpui_kit::test]
async fn the_editors_step_shows_a_hidden_editor(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.press(cx, "secondary-shift-j");
    let editor_visible =
        |ws: &Harness, cx: &mut TestAppContext| ws.read(cx, |w, _, _| w.editor_visible());

    ws.run_command(cx, "Start product tour");
    ws.press(cx, "right");
    assert_eq!(ws.placement(cx), Some(Anchor::StatusBar));
    assert!(!editor_visible(&ws, cx));
    ws.press(cx, "right");
    assert!(editor_visible(&ws, cx), "the editor's step shows it");
    assert_eq!(ws.placement(cx), Some(Anchor::Area(Area::Editor)));
    assert!(ws.shows(cx, "tour-outline"));
}
