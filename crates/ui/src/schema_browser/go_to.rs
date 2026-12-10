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
//!
//! Taking in the objects doesn't grow with the catalog either: [`Targets`] reads a browser's
//! objects again only when they changed, and then only the folders that changed, and only the
//! objects added to a folder since the last read. A page of 1,000 objects arriving when
//! 100,000 are loaded costs 1,000 labels, not 100,000.

use std::borrow::Borrow;
use std::cell::Cell;
use std::collections::HashMap;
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
use sextant_core::schema::{Oid, SchemaObject, SchemaObjectKind};

use super::view::{object_kind_label, object_label};
use super::{Catalog, Container, KINDS, SchemaBrowser};
use crate::list_gutter;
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

/// The label of a target, whether it is held by value or shared.
fn label_of<T: Borrow<Target>>(target: &T) -> &str {
    &Borrow::<Target>::borrow(target).label
}

/// The targets read from one folder of a catalog.
struct Folder {
    /// The [`Catalog::generation`] of the folder they were read from.
    generation: u64,
    /// The name of the folder's schema, which starts every label.
    schema: String,
    /// One target per object read, in the folder's order.
    targets: Vec<Arc<Target>>,
}

/// The targets of one connection, and what they were read from.
struct Source {
    profile: ProfileId,
    connection: SharedString,
    /// The [`Catalog::revision`] last read; `None` before the first read, and while the
    /// connection's browser is gone.
    revision: Option<u64>,
    /// The targets of each folder that has objects.
    folders: HashMap<(Oid, SchemaObjectKind), Folder>,
    /// The folders that have objects, in the catalog's order: schema by schema, and folder by
    /// folder.
    order: Vec<(Oid, SchemaObjectKind)>,
}

impl Source {
    /// Reads what changed in `catalog`, `None` when the browser is gone. Returns whether the
    /// targets may have changed.
    fn read(
        &mut self,
        catalog: Option<&Catalog>,
        kind_label: &impl Fn(&SchemaObject) -> SharedString,
    ) -> bool {
        let revision = catalog.map(Catalog::revision);
        if revision == self.revision {
            return false;
        }
        self.revision = revision;
        let mut read = std::mem::take(&mut self.folders);
        self.order.clear();
        let Some(catalog) = catalog else {
            return !read.is_empty();
        };
        for schema in catalog.schemas() {
            let name = &schema.id.name;
            for kind in KINDS {
                let key = (schema.id.oid, kind);
                let objects = catalog.objects(schema.id.oid, kind);
                if objects.is_empty() {
                    continue;
                }
                let generation = catalog.generation(Container::Folder(schema.id.oid, kind));
                // The targets read before stay while the folder's items were only added to.
                let mut folder = read
                    .remove(&key)
                    .filter(|folder| {
                        folder.generation == generation
                            && folder.schema == *name
                            && folder.targets.len() <= objects.len()
                    })
                    .unwrap_or_else(|| Folder {
                        generation,
                        schema: name.clone(),
                        targets: Vec::new(),
                    });
                let new = objects.get(folder.targets.len()..).unwrap_or_default();
                folder.targets.extend(new.iter().map(|object| {
                    Arc::new(Target {
                        profile: self.profile.clone(),
                        kind: object.kind(),
                        oid: object.id().oid,
                        label: format!("{name}.{}", object_label(object)),
                        kind_label: kind_label(object),
                        connection: self.connection.clone(),
                    })
                }));
                self.folders.insert(key, folder);
                self.order.push(key);
            }
        }
        true
    }

    /// The targets, in the catalog's order.
    fn targets(&self) -> impl Iterator<Item = &Arc<Target>> {
        self.order
            .iter()
            .filter_map(|key| self.folders.get(key))
            .flat_map(|folder| folder.targets.iter())
    }
}

/// Every loaded object of the connections "go to object" searches, as targets: connection by
/// connection, then schema by schema and folder by folder, in the order their catalogs hold
/// them.
///
/// [`Targets::read`] takes in what changed since the last read, without reading again what
/// didn't: a catalog whose [`Catalog::revision`] is the same is skipped, and so is each folder
/// whose objects were only added to. Only the new objects get a label.
pub struct Targets {
    sources: Vec<Source>,
    all: Arc<[Arc<Target>]>,
}

impl Targets {
    /// No targets yet, for the connections given, each with its profile and name.
    pub fn new(connections: impl IntoIterator<Item = (ProfileId, SharedString)>) -> Self {
        let sources = connections
            .into_iter()
            .map(|(profile, connection)| Source {
                profile,
                connection,
                revision: None,
                folders: HashMap::new(),
                order: Vec::new(),
            })
            .collect();
        Self {
            sources,
            all: Arc::from([]),
        }
    }

    /// Takes in what changed in the catalogs of the connections, in the order given to
    /// [`Targets::new`]; `None` for a connection whose browser is gone, which then has no
    /// targets. `kind_label` says what kind of object an object is, in words.
    ///
    /// Returns whether the targets changed. When they didn't, [`Targets::all`] is the same
    /// list as before.
    pub fn read<'a>(
        &mut self,
        catalogs: impl IntoIterator<Item = Option<&'a Catalog>>,
        kind_label: impl Fn(&SchemaObject) -> SharedString,
    ) -> bool {
        let mut changed = false;
        for (source, catalog) in self.sources.iter_mut().zip(catalogs) {
            changed |= source.read(catalog, &kind_label);
        }
        if changed {
            self.all = self
                .sources
                .iter()
                .flat_map(Source::targets)
                .cloned()
                .collect();
        }
        changed
    }

    /// Every target, in order.
    pub fn all(&self) -> &Arc<[Arc<Target>]> {
        &self.all
    }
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
    pub fn new<T: Borrow<Target>>(targets: &[T], query: &str, limit: usize) -> Self {
        Self::rank(targets, query, limit, None, &AtomicBool::new(false)).unwrap_or_default()
    }

    /// Ranks the same `targets` for `query`, as [`Ranking::new`] would. When `query` narrows the
    /// query of this ranking, as when one more character is typed, only the targets that
    /// matched this one are tried.
    pub fn narrow<T: Borrow<Target>>(&self, targets: &[T], query: &str, limit: usize) -> Self {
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
    fn rank<T: Borrow<Target>>(
        targets: &[T],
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
                .and_then(|target| matcher.score(&query, label_of(target)))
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
            let (label_a, label_b) = (label_of(&targets[*a]), label_of(&targets[*b]));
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
                    .find(&query, label_of(&targets[index]))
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
pub fn rank<T: Borrow<Target>>(targets: &[T], query: &str, limit: usize) -> Vec<Row> {
    Ranking::new(targets, query, limit).rows
}

/// What the dialog shows: a ranking, and the targets it ranks.
#[derive(Default)]
struct Shown {
    targets: Arc<[Arc<Target>]>,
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
    targets: Targets,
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
        let targets = Targets::new(
            browsers
                .iter()
                .map(|(name, browser)| (browser.read(cx).profile(cx).clone(), name.clone())),
        );
        let mut this = Self {
            state: cx.new(|cx| CommandState::new(window, cx)),
            browsers: weak,
            targets,
            shown: Arc::default(),
            pending: None,
            query: String::new(),
            on_choose,
            _observers: observers,
        };
        this.read_targets(cx);
        this.start_ranking(cx);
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
            .filter_map(|(index, _)| shown.targets.get(*index).map(|target| &**target))
            .collect()
    }

    /// Whether a ranking is running: what is shown is for an older query or older objects.
    pub fn is_ranking(&self) -> bool {
        self.pending.is_some()
    }

    /// How many objects there are to search.
    pub fn target_count(&self) -> usize {
        self.targets.all().len()
    }

    /// The list of objects to search, as last built.
    #[cfg(test)]
    pub(crate) fn targets(&self) -> &Arc<[Arc<Target>]> {
        self.targets.all()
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

    /// Takes in the objects of the browsers that changed, and ranks again if any did. A
    /// change that adds or removes no object, like a selection move, leaves the list as it is.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.read_targets(cx) {
            self.start_ranking(cx);
        }
    }

    /// Takes in what changed in the browsers' objects. Returns whether the targets changed.
    fn read_targets(&mut self, cx: &App) -> bool {
        let browsers: Vec<_> = self
            .browsers
            .iter()
            .map(|(_, browser)| browser.upgrade())
            .collect();
        let catalogs = browsers
            .iter()
            .map(|browser| browser.as_ref().map(|browser| browser.read(cx).catalog(cx)));
        self.targets
            .read(catalogs, |object| object_kind_label(object, cx))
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
        Arc::ptr_eq(&self.shown.targets, self.targets.all()).then(|| self.shown.clone())
    }

    /// Ranks the targets for the query in the background, replacing the ranking still running.
    fn start_ranking(&mut self, cx: &mut Context<Self>) {
        // Stops the ranking still running.
        self.pending = None;
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let targets = self.targets.all().clone();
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
        let targets = self.targets.all();
        let ranking = match &previous {
            Some(shown) => shown.ranking.narrow(targets, &self.query, MAX_SHOWN),
            None => Ranking::new(targets, &self.query, MAX_SHOWN),
        };
        self.shown = Arc::new(Shown {
            targets: targets.clone(),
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
                list_gutter::row_content(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(scale::SPACE_SM)
                        .justify_between()
                        .child(div().flex_1().min_w_0().truncate().child(text))
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(tokens.text_muted)
                                .child(note),
                        ),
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
        let count = self.target_count();
        let status = if loading {
            t!(cx, "go-to-loading", count = count)
        } else {
            t!(cx, "go-to-count", count = count)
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
    use crate::schema_browser::Loaded;
    use proptest::prelude::*;
    use sextant_core::schema::{
        Function, FunctionKind, ObjectId, Page, PageCursor, Persistence, Schema, Table, TableKind,
        Volatility,
    };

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

    // Taking in the objects.

    /// The kinds of object the tests load.
    const TEST_KINDS: [SchemaObjectKind; 2] = [SchemaObjectKind::Table, SchemaObjectKind::Function];

    /// The schemas the tests load: their OIDs and names.
    const SCHEMAS: [(u32, &str); 3] = [(10, "a"), (11, "b"), (12, "c")];

    fn kind_label(object: &SchemaObject) -> SharedString {
        SharedString::new_static(match object.kind() {
            SchemaObjectKind::Function => "function",
            _ => "table",
        })
    }

    fn object(schema: Oid, kind: SchemaObjectKind, oid: u32) -> SchemaObject {
        let id = ObjectId::new(oid, format!("o{oid}"));
        match kind {
            SchemaObjectKind::Function => SchemaObject::Function(Function {
                id,
                schema,
                kind: FunctionKind::Function,
                arguments: "x integer".into(),
                result: Some("integer".into()),
                language: "sql".into(),
                volatility: Volatility::Immutable,
                security_definer: false,
                owner: "app".into(),
                comment: None,
            }),
            _ => SchemaObject::Table(Table {
                id,
                schema,
                kind: TableKind::Ordinary,
                persistence: Persistence::Permanent,
                is_partition: false,
                estimated_rows: None,
                owner: "app".into(),
                comment: None,
            }),
        }
    }

    fn schemas(catalog: &mut Catalog, schemas: &[(u32, &str)]) {
        catalog.start_first(Container::Root, 100);
        let items = schemas
            .iter()
            .map(|(oid, name)| Schema {
                id: ObjectId::new(*oid, *name),
                owner: "app".into(),
                is_system: false,
                comment: None,
            })
            .collect();
        assert!(catalog.finish(
            Container::Root,
            Ok(Loaded::Schemas(Page { items, next: None }))
        ));
    }

    /// A page of `count` new objects for `folder`, with more after it when `more` is set.
    fn page(folder: Container, count: usize, more: bool, next_oid: &mut u32) -> Loaded {
        let Container::Folder(schema, kind) = folder else {
            unreachable!("only folders hold objects");
        };
        let items: Vec<_> = (0..count)
            .map(|_| {
                *next_oid += 1;
                object(schema, kind, *next_oid)
            })
            .collect();
        let next = items
            .last()
            .filter(|_| more)
            .map(|last| PageCursor::after(last.id()));
        Loaded::Objects(Page { items, next })
    }

    /// What "go to object" listed before [`Targets`]: every loaded object, read again.
    fn read_all(sources: &[(ProfileId, SharedString, Option<&Catalog>)]) -> Vec<Target> {
        let mut targets = Vec::new();
        for (profile, connection, catalog) in sources {
            let Some(catalog) = catalog else {
                continue;
            };
            for object in catalog.all_objects() {
                let schema = catalog
                    .schema(object.schema())
                    .map_or("", |schema| schema.id.name.as_str());
                targets.push(Target {
                    profile: profile.clone(),
                    kind: object.kind(),
                    oid: object.id().oid,
                    label: format!("{schema}.{}", object_label(object)),
                    kind_label: kind_label(object),
                    connection: connection.clone(),
                });
            }
        }
        targets
    }

    fn listed(targets: &Targets) -> Vec<Target> {
        targets
            .all()
            .iter()
            .map(|target| Target::clone(target))
            .collect()
    }

    #[test]
    fn only_new_objects_are_read() {
        let folder = Container::Folder(Oid(10), SchemaObjectKind::Table);
        let mut catalog = Catalog::default();
        let mut next_oid = 100;
        schemas(&mut catalog, &SCHEMAS[..1]);
        catalog.start_first(folder, 2);
        catalog.finish(folder, Ok(page(folder, 2, true, &mut next_oid)));

        let read = Cell::new(0);
        let counting = |object: &SchemaObject| {
            read.set(read.get() + 1);
            kind_label(object)
        };
        let mut targets = Targets::new([(ProfileId::new("p"), SharedString::from("c"))]);
        assert!(targets.read([Some(&catalog)], counting));
        assert_eq!(read.get(), 2);
        let first = targets.all().clone();
        assert_eq!(
            listed(&targets)
                .iter()
                .map(|t| t.label.as_str())
                .collect::<Vec<_>>(),
            ["a.o101", "a.o102"]
        );

        // Nothing changed: nothing is read, and the list is the same.
        assert!(!targets.read([Some(&catalog)], counting));
        assert!(Arc::ptr_eq(&first, targets.all()));
        assert_eq!(read.get(), 2);

        // A page added: only its objects are read; the others are the same targets.
        catalog.start_next(folder, 2);
        catalog.finish(folder, Ok(page(folder, 2, false, &mut next_oid)));
        assert!(targets.read([Some(&catalog)], counting));
        assert_eq!(read.get(), 4);
        assert_eq!(targets.all().len(), 4);
        assert!(Arc::ptr_eq(&first[0], &targets.all()[0]));

        // A folder loaded again is read again, even with objects of the same OIDs.
        catalog.start_first(folder, 2);
        next_oid = 100;
        catalog.finish(folder, Ok(page(folder, 3, false, &mut next_oid)));
        assert!(targets.read([Some(&catalog)], counting));
        assert_eq!(read.get(), 7);
        assert!(!Arc::ptr_eq(&first[0], &targets.all()[0]));

        // A renamed schema renames its objects.
        schemas(&mut catalog, &[(10, "renamed")]);
        assert!(targets.read([Some(&catalog)], counting));
        assert_eq!(read.get(), 10);
        assert_eq!(targets.all()[0].label, "renamed.o101");

        // The browser gone, its objects go.
        assert!(targets.read([None], counting));
        assert!(targets.all().is_empty());
        assert!(!targets.read([None], counting));
    }

    /// Something that happens to the catalogs "go to object" reads.
    #[derive(Clone, Debug)]
    enum Change {
        /// The schemas load again: these, each renamed or not.
        Schemas(Vec<(usize, bool)>),
        /// A folder's first page loads, replacing what it held.
        First(usize, usize, usize, bool),
        /// A folder's next page loads, if it has one.
        Next(usize, usize, usize, bool),
        /// A folder's load fails.
        Fail(usize, usize),
        /// The browser changes without any object changing, as when its selection moves.
        Nothing,
        /// The browser closes, or opens again.
        Gone,
    }

    fn change() -> impl Strategy<Value = (usize, Change)> {
        let folder = (0..SCHEMAS.len(), 0..TEST_KINDS.len());
        let change = prop_oneof![
            prop::collection::vec((0..SCHEMAS.len(), any::<bool>()), 0..4)
                .prop_map(Change::Schemas),
            (folder.clone(), 0..4usize, any::<bool>())
                .prop_map(|((schema, kind), count, more)| Change::First(schema, kind, count, more)),
            (folder.clone(), 0..4usize, any::<bool>())
                .prop_map(|((schema, kind), count, more)| Change::Next(schema, kind, count, more)),
            folder.prop_map(|(schema, kind)| Change::Fail(schema, kind)),
            Just(Change::Nothing),
            Just(Change::Gone),
        ];
        (0..2usize, change)
    }

    proptest! {
        /// However the catalogs change, the targets taken in are what reading every object again
        /// gives, in the same order; and a change that leaves every object as it was rebuilds
        /// nothing.
        #[test]
        fn targets_are_every_object_in_order(
            changes in prop::collection::vec(change(), 0..40),
        ) {
            let connections = [
                (ProfileId::new("one"), SharedString::from("One")),
                (ProfileId::new("two"), SharedString::from("Two")),
            ];
            let mut catalogs = [Catalog::default(), Catalog::default()];
            let mut open = [true, true];
            let mut next_oid = 100;
            let mut targets = Targets::new(connections.clone());
            let seen = |catalogs: &[Catalog; 2], open: &[bool; 2]| -> Vec<Option<u64>> {
                catalogs
                    .iter()
                    .zip(open)
                    .map(|(catalog, open)| open.then(|| catalog.revision()))
                    .collect()
            };
            targets.read(
                catalogs.iter().zip(open).map(|(c, open)| open.then_some(c)),
                kind_label,
            );
            for (which, change) in changes {
                let before = seen(&catalogs, &open);
                let catalog = &mut catalogs[which];
                let folder = |schema: usize, kind: usize| {
                    Container::Folder(Oid(SCHEMAS[schema].0), TEST_KINDS[kind])
                };
                match change {
                    Change::Schemas(chosen) => {
                        let mut kept: Vec<(u32, String)> = Vec::new();
                        for (schema, renamed) in chosen {
                            let (oid, name) = SCHEMAS[schema];
                            if kept.iter().all(|(kept, _)| *kept != oid) {
                                let name = if renamed { format!("{name}_2") } else { name.into() };
                                kept.push((oid, name));
                            }
                        }
                        let kept: Vec<_> = kept.iter().map(|(oid, name)| (*oid, name.as_str())).collect();
                        schemas(catalog, &kept);
                    }
                    Change::First(schema, kind, count, more) => {
                        let folder = folder(schema, kind);
                        catalog.start_first(folder, 4);
                        catalog.finish(folder, Ok(page(folder, count, more, &mut next_oid)));
                    }
                    Change::Next(schema, kind, count, more) => {
                        let folder = folder(schema, kind);
                        if catalog.start_next(folder, 4).is_some() {
                            catalog.finish(folder, Ok(page(folder, count, more, &mut next_oid)));
                        }
                    }
                    Change::Fail(schema, kind) => {
                        let folder = folder(schema, kind);
                        catalog.start_first(folder, 4);
                        catalog.finish(folder, Err("gone".into()));
                    }
                    Change::Nothing => {}
                    Change::Gone => open[which] = !open[which],
                }

                let list = targets.all().clone();
                let changed = targets.read(
                    catalogs.iter().zip(open).map(|(c, open)| open.then_some(c)),
                    kind_label,
                );
                let sources: Vec<_> = connections
                    .iter()
                    .zip(&catalogs)
                    .zip(open)
                    .map(|(((profile, name), catalog), open)| {
                        (profile.clone(), name.clone(), open.then_some(catalog))
                    })
                    .collect();
                prop_assert_eq!(listed(&targets), read_all(&sources));
                if seen(&catalogs, &open) == before {
                    prop_assert!(!changed);
                }
                if !changed {
                    prop_assert!(Arc::ptr_eq(&list, targets.all()));
                }
            }
        }
    }
}
