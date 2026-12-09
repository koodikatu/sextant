//! "Go to object": find any object of the open connections by name, and show it in its
//! connection's schema browser.
//!
//! The dialog searches the objects the browsers have loaded. While it is open, each browser
//! loads the objects of every user schema in the background (see
//! [`SchemaBrowser::start_search`]), so the list fills in as pages arrive. Closing the dialog
//! cancels what is still loading for it.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::{Sizable as _, WindowExt as _, h_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Focusable as _, FontWeight, HighlightStyle, IntoElement,
    Render, Role, SharedString, StyledText, Subscription, TestSupportExt as _, WeakEntity, Window,
    div, prelude::*,
};
use sextant_core::connection::ProfileId;
use sextant_core::schema::{Oid, SchemaObjectKind};

use super::SchemaBrowser;
use super::view::{object_kind_label, object_label};
use crate::palette::fuzzy_match;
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

/// Orders the targets that match `query`, best first, and returns each one's index with the
/// byte ranges of its label to highlight. At most `limit` are returned.
pub fn rank(targets: &[Target], query: &str, limit: usize) -> Vec<(usize, Vec<Range<usize>>)> {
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

/// The "go to object" dialog's state.
pub struct GoToObject {
    state: Entity<CommandState>,
    browsers: Vec<(SharedString, WeakEntity<SchemaBrowser>)>,
    targets: Vec<Target>,
    rows: Vec<(usize, Vec<Range<usize>>)>,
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
            targets: Vec::new(),
            rows: Vec::new(),
            query: String::new(),
            on_choose,
            _observers: observers,
        };
        this.refresh(cx);
        this
    }

    /// The labels of the objects shown, best match first.
    pub fn labels(&self) -> Vec<String> {
        self.rows
            .iter()
            .map(|(index, _)| self.targets[*index].label.clone())
            .collect()
    }

    /// The objects shown, best match first.
    pub fn shown(&self) -> Vec<&Target> {
        self.rows
            .iter()
            .map(|(index, _)| &self.targets[*index])
            .collect()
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
        self.targets = targets;
        self.rows = rank(&self.targets, &self.query, MAX_SHOWN);
        cx.notify();
    }

    fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        query.clone_into(&mut self.query);
        self.rows = rank(&self.targets, query, MAX_SHOWN);
        cx.notify();
    }

    fn choose(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self
            .rows
            .get(row)
            .map(|(index, _)| self.targets[*index].clone())
        else {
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
        let items = self.rows.iter().map(|(index, ranges)| {
            let target = self.targets[*index].clone();
            let ranges = ranges.clone();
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
                    .empty(|_, _, cx| {
                        let message = t!(cx, "go-to-no-match");
                        div()
                            .id("go-to-no-match")
                            .role(Role::Status)
                            .aria_label(message.clone())
                            .test_support()
                            .p(scale::SPACE_MD)
                            .text_color(cx.tokens().text_muted)
                            .child(message)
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
}
