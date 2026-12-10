//! "Go to object": find any object of the open connections by name, and show it in its
//! connection's schema browser.
//!
//! The dialog searches the objects the browsers have loaded. While it is open, each browser
//! loads the objects of every user schema in the background (see
//! [`SchemaBrowser::start_search`]), so the list fills in as pages arrive. Closing the dialog
//! cancels what is still loading for it.
//!
//! Ranking runs on a background executor, so typing never waits for it, even with 100,000
//! objects. The dialog shows the last ranking until the next one arrives, and a newer query or
//! a newer list of objects stops a ranking still running. When the query only grows, the next
//! ranking tries only what the last one matched.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::{Sizable as _, WindowExt as _, h_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Focusable as _, FontWeight, HighlightStyle, IntoElement,
    Render, Role, SharedString, StyledText, Subscription, Task, TestSupportExt as _, WeakEntity,
    Window, div, prelude::*,
};
use sextant_core::connection::ProfileId;
use sextant_core::schema::{Oid, SchemaObjectKind};

use super::SchemaBrowser;
use super::view::{object_kind_label, object_label};
use crate::palette::{FuzzyMatcher, FuzzyQuery};
use crate::t;
use crate::theme::{ActiveTokens as _, scale};

/// What choosing an object does.
type OnChoose = Rc<dyn Fn(&Target, &mut Window, &mut App)>;

/// The most objects the dialog lists at once; typing narrows the rest down.
pub const MAX_SHOWN: usize = 200;

/// One object to go to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The connection whose browser shows it.
    pub profile: ProfileId,
    /// The object's kind.
    pub kind: SchemaObjectKind,
    /// The object's OID.
    pub oid: Oid,
    /// What the dialog shows and matches: `schema.name`, and a function's arguments.
    pub label: String,
    /// What kind of object it is, in words.
    pub kind_label: SharedString,
    /// The connection's name.
    pub connection: SharedString,
}

/// One row of a ranking: the index of a target, with the byte ranges of its label to highlight.
pub type Row = (usize, Vec<Range<usize>>);

/// How many targets are matched between two looks at the cancel flag.
const CANCEL_CHECK_EVERY: usize = 1024;

/// The targets that match a query, and the best of them.
#[derive(Debug, Default)]
pub struct Ranking {
    query: FuzzyQuery,
    /// The index of every target that matches, in order, so a longer query only has to try
    /// these.
    matched: Vec<usize>,
    rows: Vec<Row>,
}

impl Ranking {
    /// Ranks `targets` for `query`, keeping the best `limit`.
    pub fn new(targets: &[Target], query: &str, limit: usize) -> Self {
        Self::rank(targets, query, limit, None, &AtomicBool::new(false)).unwrap_or_default()
    }

    /// Ranks the same `targets` for `query`, as [`Ranking::new`] would. When `query` narrows the
    /// query of this ranking, as when one more character is typed, only the targets that
    /// matched this one are tried.
    pub fn narrow(&self, targets: &[Target], query: &str, limit: usize) -> Self {
        Self::rank(targets, query, limit, Some(self), &AtomicBool::new(false)).unwrap_or_default()
    }

    /// The best matches, best first, at most the limit asked for.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// How many targets match.
    pub fn matched(&self) -> usize {
        self.matched.len()
    }

    /// Ranks `targets` for `query`, starting from `previous`, a ranking of the same targets,
    /// when the query narrows its query. `None` once `cancel` is set.
    ///
    /// Matches are ordered by score, then shorter labels, then by label, then by index, so the
    /// order is the same however the best are picked out.
    fn rank(
        targets: &[Target],
        query: &str,
        limit: usize,
        previous: Option<&Ranking>,
        cancel: &AtomicBool,
    ) -> Option<Self> {
        let query = FuzzyQuery::new(query);
        let mut matcher = FuzzyMatcher::default();
        let mut scored: Vec<(i32, usize)> = Vec::new();
        let mut score = |count: usize, index: usize| {
            if count.is_multiple_of(CANCEL_CHECK_EVERY) && cancel.load(Ordering::Relaxed) {
                return false;
            }
            if let Some(score) = targets
                .get(index)
                .and_then(|target| matcher.score(&query, &target.label))
            {
                scored.push((score, index));
            }
            true
        };
        let finished = match previous.filter(|previous| query.narrows(&previous.query)) {
            Some(previous) => previous
                .matched
                .iter()
                .enumerate()
                .all(|(count, &index)| score(count, index)),
            None => (0..targets.len()).all(|index| score(index, index)),
        };
        if !finished || cancel.load(Ordering::Relaxed) {
            return None;
        }
        let matched = scored.iter().map(|&(_, index)| index).collect();

        let order = |(score_a, a): &(i32, usize), (score_b, b): &(i32, usize)| {
            let (label_a, label_b) = (&targets[*a].label, &targets[*b].label);
            score_b
                .cmp(score_a)
                .then_with(|| label_a.len().cmp(&label_b.len()))
                .then_with(|| label_a.cmp(label_b))
                .then_with(|| a.cmp(b))
        };
        if scored.len() > limit {
            scored.select_nth_unstable_by(limit, order);
            scored.truncate(limit);
        }
        scored.sort_unstable_by(order);
        // Only the rows shown are highlighted.
        let rows = scored
            .into_iter()
            .map(|(_, index)| {
                let ranges = matcher
                    .find(&query, &targets[index].label)
                    .map(|found| found.ranges().to_vec())
                    .unwrap_or_default();
                (index, ranges)
            })
            .collect();
        Some(Self {
            query,
            matched,
            rows,
        })
    }
}

/// Orders the targets that match `query`, best first, and returns each one's index with the
/// byte ranges of its label to highlight. At most `limit` are returned.
pub fn rank(targets: &[Target], query: &str, limit: usize) -> Vec<Row> {
    Ranking::new(targets, query, limit).rows
}

/// What the dialog shows: a ranking, and the targets it ranks.
#[derive(Default)]
struct Shown {
    targets: Arc<[Target]>,
    ranking: Ranking,
}

/// A ranking running in the background.
struct Pending {
    /// Set to stop it: a newer one replaces it.
    cancel: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// The "go to object" dialog's state.
pub struct GoToObject {
    state: Entity<CommandState>,
    browsers: Vec<(SharedString, WeakEntity<SchemaBrowser>)>,
    /// The objects of the browsers, as last read.
    targets: Arc<[Target]>,
    /// The ranking shown, which may be of older targets or an older query.
    shown: Arc<Shown>,
    /// The ranking of the current query and targets, while it runs.
    pending: Option<Pending>,
    query: String,
    on_choose: OnChoose,
    _observers: Vec<Subscription>,
}

impl GoToObject {
    fn new(
        browsers: Vec<(SharedString, Entity<SchemaBrowser>)>,
        on_choose: OnChoose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let observers = browsers
            .iter()
            .map(|(_, browser)| cx.observe(browser, |this, _, cx| this.refresh(cx)))
            .collect();
        for (_, browser) in &browsers {
            browser.update(cx, |browser, cx| browser.start_search(cx));
        }
        let weak: Vec<_> = browsers
            .iter()
            .map(|(name, browser)| (name.clone(), browser.downgrade()))
            .collect();
        let stop = weak.clone();
        cx.on_release(move |_, cx| {
            for (_, browser) in &stop {
                browser
                    .update(cx, |browser, cx| browser.stop_search(cx))
                    .ok();
            }
        })
        .detach();
        let mut this = Self {
            state: cx.new(|cx| CommandState::new(window, cx)),
            browsers: weak,
            targets: Arc::from([]),
            shown: Arc::default(),
            pending: None,
            query: String::new(),
            on_choose,
            _observers: observers,
        };
        this.refresh(cx);
        this
    }

    /// The labels of the objects shown, best match first.
    pub fn labels(&self) -> Vec<String> {
        self.shown()
            .into_iter()
            .map(|target| target.label.clone())
            .collect()
    }

    /// The objects shown, best match first.
    pub fn shown(&self) -> Vec<&Target> {
        let shown = &*self.shown;
        shown
            .ranking
            .rows()
            .iter()
            .filter_map(|(index, _)| shown.targets.get(*index))
            .collect()
    }

    /// Whether a ranking is running: what is shown is for an older query or older objects.
    pub fn is_ranking(&self) -> bool {
        self.pending.is_some()
    }

    /// How many objects there are to search.
    pub fn target_count(&self) -> usize {
        self.targets.len()
    }

    /// Stops the background loads started for the search.
    fn stop_search(&mut self, cx: &mut Context<Self>) {
        self._observers.clear();
        for (_, browser) in &self.browsers {
            browser
                .update(cx, |browser, cx| browser.stop_search(cx))
                .ok();
        }
    }

    /// Reads the loaded objects of every browser again.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let mut targets = Vec::new();
        for (connection, browser) in &self.browsers {
            let Some(browser) = browser.upgrade() else {
                continue;
            };
            let browser = browser.read(cx);
            let catalog = browser.catalog(cx);
            for object in catalog.all_objects() {
                let schema = catalog
                    .schema(object.schema())
                    .map_or("", |schema| schema.id.name.as_str());
                targets.push(Target {
                    profile: browser.profile(cx).clone(),
                    kind: object.kind(),
                    oid: object.id().oid,
                    label: format!("{schema}.{}", object_label(object)),
                    kind_label: object_kind_label(object, cx),
                    connection: connection.clone(),
                });
            }
        }
        self.targets = targets.into();
        self.start_ranking(cx);
    }

    fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.query == query {
            return;
        }
        query.clone_into(&mut self.query);
        self.start_ranking(cx);
    }

    /// The ranking shown, if it can be narrowed for the current targets.
    fn narrowable(&self) -> Option<Arc<Shown>> {
        Arc::ptr_eq(&self.shown.targets, &self.targets).then(|| self.shown.clone())
    }

    /// Ranks the targets for the query in the background, replacing the ranking still running.
    fn start_ranking(&mut self, cx: &mut Context<Self>) {
        // Stops the ranking still running.
        self.pending = None;
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let targets = self.targets.clone();
        let previous = self.narrowable();
        let query = self.query.clone();
        let task = cx.spawn(async move |this, cx| {
            let ranked = cx
                .background_spawn(async move {
                    let previous = previous.as_ref().map(|shown| &shown.ranking);
                    let ranking = Ranking::rank(&targets, &query, MAX_SHOWN, previous, &stop)?;
                    Some(Shown { targets, ranking })
                })
                .await;
            let Some(ranked) = ranked else {
                return;
            };
            this.update(cx, |this, cx| {
                this.pending = None;
                this.shown = Arc::new(ranked);
                cx.notify();
            })
            .ok();
        });
        self.pending = Some(Pending {
            cancel,
            _task: task,
        });
        cx.notify();
    }

    /// Ranks for the current query and targets now, if that is still running, so what is
    /// chosen is what the query finds.
    fn finish_ranking(&mut self) {
        if self.pending.take().is_none() {
            return;
        }
        let previous = self.narrowable();
        let ranking = match &previous {
            Some(shown) => shown.ranking.narrow(&self.targets, &self.query, MAX_SHOWN),
            None => Ranking::new(&self.targets, &self.query, MAX_SHOWN),
        };
        self.shown = Arc::new(Shown {
            targets: self.targets.clone(),
            ranking,
        });
    }

    fn choose(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_ranking();
        let Some(target) = self.shown().get(row).map(|target| (*target).clone()) else {
            return;
        };
        self.stop_search(cx);
        window.close_dialog(cx);
        (self.on_choose)(&target, window, cx);
    }
}

impl Render for GoToObject {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let several = self.browsers.len() > 1;
        let shown = self.shown.clone();
        let rows = shown.ranking.rows().iter().filter_map(|(index, ranges)| {
            shown
                .targets
                .get(*index)
                .map(|target| (target.clone(), ranges.clone()))
        });
        let items = rows.map(|(target, ranges)| {
            let label = SharedString::from(target.label.clone());
            CommandItem::new().label(label.clone()).child(move |_, cx| {
                let tokens = *cx.tokens();
                let emphasis = HighlightStyle {
                    color: Some(tokens.accent.into()),
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..HighlightStyle::default()
                };
                let text = StyledText::new(label.clone())
                    .with_highlights(ranges.iter().map(|range| (range.clone(), emphasis)));
                let note = if several {
                    format!("{} · {}", target.kind_label, target.connection)
                } else {
                    target.kind_label.to_string()
                };
                h_flex()
                    .flex_1()
                    .gap(scale::SPACE_SM)
                    .justify_between()
                    .child(div().flex_1().min_w_0().truncate().child(text))
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(tokens.text_muted)
                            .child(note),
                    )
            })
        });
        let on_query = cx.entity().downgrade();
        let on_confirm = on_query.clone();
        let loading = self.browsers.iter().any(|(_, browser)| {
            browser
                .upgrade()
                .is_some_and(|browser| !browser.read(cx).loading(cx).is_empty())
        });
        let ranking = self.pending.is_some();
        let status = if loading {
            t!(cx, "go-to-loading", count = self.targets.len())
        } else {
            t!(cx, "go-to-count", count = self.targets.len())
        };
        div()
            .id("go-to-object")
            .child(
                Command::new(&self.state)
                    .large()
                    .bordered(false)
                    .filterable(false)
                    .max_h(scale::SIZE_PALETTE_LIST)
                    .placeholder(t!(cx, "go-to-placeholder"))
                    .aria_label(t!(cx, "go-to-label"))
                    .items(items)
                    .empty(move |_, _, cx| {
                        // Until the ranking arrives, it isn't known yet that nothing matches.
                        if ranking {
                            return div().into_any_element();
                        }
                        let message = t!(cx, "go-to-no-match");
                        div()
                            .id("go-to-no-match")
                            .role(Role::Status)
                            .aria_label(message.clone())
                            .test_support()
                            .p(scale::SPACE_MD)
                            .text_color(cx.tokens().text_muted)
                            .child(message)
                            .into_any_element()
                    })
                    .on_query(move |query, _, cx| {
                        on_query
                            .update(cx, |this, cx| this.set_query(query, cx))
                            .ok();
                    })
                    .on_confirm(move |index, window, cx| {
                        on_confirm
                            .update(cx, |this, cx| this.choose(index.row, window, cx))
                            .ok();
                    }),
            )
            .child(
                div()
                    .id("go-to-status")
                    .role(Role::Status)
                    .aria_label(status.clone())
                    .test_support()
                    .px(scale::SPACE_MD)
                    .pt(scale::SPACE_XS)
                    .text_xs()
                    .text_color(tokens.text_muted)
                    .child(status),
            )
    }
}

/// Opens "go to object" over `window`, searching the objects of `browsers` (each with its
/// connection's name). `on_choose` shows the chosen object. Returns the dialog's state.
pub fn open(
    browsers: Vec<(SharedString, Entity<SchemaBrowser>)>,
    on_choose: impl Fn(&Target, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Entity<GoToObject> {
    let on_choose = Rc::new(on_choose);
    let dialog = cx.new(|cx| GoToObject::new(browsers, on_choose, window, cx));
    let focus_query = Cell::new(true);
    let shown = dialog.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus_query.replace(false) {
            let query = shown.read(cx).state.focus_handle(cx);
            query.focus(window, cx);
        }
        dialog
            .w(scale::SIZE_PALETTE_WIDTH)
            .close_button(false)
            .child(shown.clone())
    });
    dialog
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::fuzzy_match;
    use proptest::prelude::*;

    /// The ranking as it was before [`Ranking`]: every target matched and highlighted, then all
    /// of them sorted.
    fn reference(targets: &[Target], query: &str, limit: usize) -> Vec<Row> {
        let mut ranked: Vec<(i32, usize, Vec<Range<usize>>)> = targets
            .iter()
            .enumerate()
            .filter_map(|(index, target)| {
                let found = fuzzy_match(query, &target.label)?;
                Some((found.score(), index, found.ranges().to_vec()))
            })
            .collect();
        ranked.sort_by(|(score_a, a, _), (score_b, b, _)| {
            score_b
                .cmp(score_a)
                .then_with(|| targets[*a].label.len().cmp(&targets[*b].label.len()))
                .then_with(|| targets[*a].label.cmp(&targets[*b].label))
        });
        ranked.truncate(limit);
        ranked
            .into_iter()
            .map(|(_, index, ranges)| (index, ranges))
            .collect()
    }

    fn target(label: &str) -> Target {
        Target {
            profile: ProfileId::new("p"),
            kind: SchemaObjectKind::Table,
            oid: Oid(1),
            label: label.into(),
            kind_label: "table".into(),
            connection: "c".into(),
        }
    }

    #[test]
    fn ranks_by_match_then_shorter_labels() {
        let targets = [
            target("shop.order_items"),
            target("public.orders"),
            target("shop.orders"),
            target("shop.customers"),
        ];
        let ranked = rank(&targets, "orders", 10);
        let labels: Vec<_> = ranked
            .iter()
            .map(|(i, _)| targets[*i].label.as_str())
            .collect();
        assert_eq!(labels[..2], ["shop.orders", "public.orders"]);
        assert!(!labels.contains(&"shop.customers"));
        assert!(!ranked[0].1.is_empty(), "the match is highlighted");
        assert_eq!(rank(&targets, "", 2).len(), 2, "the limit applies");
    }

    #[test]
    fn equal_labels_keep_their_order() {
        // The same object name in two connections.
        let targets = [
            target("shop.orders"),
            target("shop.orders"),
            target("a.orders"),
        ];
        let rows = rank(&targets, "orders", 10);
        let order: Vec<_> = rows.iter().map(|(index, _)| *index).collect();
        assert_eq!(order, [2, 0, 1]);
        assert_eq!(rows, reference(&targets, "orders", 10));
    }

    #[test]
    fn a_longer_query_only_tries_what_the_shorter_one_matched() {
        let targets: Vec<_> = [
            "shop.orders",
            "shop.order_items",
            "public.notes",
            "shop.owners",
        ]
        .into_iter()
        .map(target)
        .collect();
        let first = Ranking::new(&targets, "sho", MAX_SHOWN);
        assert_eq!(first.matched(), 3);
        let second = first.narrow(&targets, "shoord", MAX_SHOWN);
        assert_eq!(second.matched(), 2);
        assert_eq!(second.rows(), reference(&targets, "shoord", MAX_SHOWN));

        // Narrowing from a ranking that matched nothing finds nothing, without trying.
        let none = Ranking::new(&targets, "zz", MAX_SHOWN);
        assert_eq!(none.narrow(&targets, "zzz", MAX_SHOWN).matched(), 0);
        // A query that doesn't narrow tries every target again.
        let wider = second.narrow(&targets, "notes", MAX_SHOWN);
        assert_eq!(wider.rows(), reference(&targets, "notes", MAX_SHOWN));
    }

    #[test]
    fn a_cancelled_ranking_gives_nothing() {
        let targets: Vec<_> = (0..3 * CANCEL_CHECK_EVERY)
            .map(|i| target(&format!("big.t_{i:06}")))
            .collect();
        let cancel = AtomicBool::new(true);
        assert!(Ranking::rank(&targets, "t1", MAX_SHOWN, None, &cancel).is_none());
        let previous = Ranking::new(&targets, "t", MAX_SHOWN);
        assert!(Ranking::rank(&targets, "t1", MAX_SHOWN, Some(&previous), &cancel).is_none());
        let running = AtomicBool::new(false);
        let ranked = Ranking::rank(&targets, "t1", MAX_SHOWN, Some(&previous), &running);
        assert_eq!(
            ranked.map(|ranking| ranking.rows),
            Some(reference(&targets, "t1", MAX_SHOWN))
        );
    }

    proptest! {
        /// Ranking from scratch, or narrowed from the ranking of a shorter query, finds the
        /// same objects in the same order with the same highlights as the ranking it replaced.
        #[test]
        fn ranks_as_before(
            labels in prop::collection::vec("[a-c]{1,3}\\.[a-cA-C_]{0,8}", 0..60),
            query in "[a-c. ]{0,3}",
            more in "[a-c_]{0,2}",
            limit in 0usize..20,
        ) {
            let targets: Vec<_> = labels.iter().map(|label| target(label)).collect();
            let first = Ranking::new(&targets, &query, limit);
            prop_assert_eq!(first.rows(), reference(&targets, &query, limit));
            let longer = format!("{query}{more}");
            let narrowed = first.narrow(&targets, &longer, limit);
            prop_assert_eq!(narrowed.rows(), reference(&targets, &longer, limit));
            let fresh = Ranking::new(&targets, &longer, limit);
            prop_assert_eq!(narrowed.matched, fresh.matched);
        }
    }
}
