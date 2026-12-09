//! The settings view: one searchable list of every setting, opened as a tab.
//!
//! Each row shows the setting's name, what it does, its default and its key in the settings file,
//! with a control to change it and a button to reset it. Typing in the search field narrows the
//! list ([`super::matches`]). Changes apply and are saved at once; there is nothing to confirm.

use std::collections::BTreeSet;

use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, NumberInput};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, ElementId, Entity, FocusHandle, Focusable, IntoElement, Render,
    Role, SharedString, Subscription, TestSupportExt as _, Window, div, prelude::*,
};
use sextant_store::settings::{
    SETTINGS_FILE, SettingKey, SettingKind, SettingValue, Settings, ThemePreference,
};

use super::{ActiveSettings, OpenSettingsFile};
use crate::keymap::OpenKeyboardShortcuts;
use crate::t;
use crate::theme::{ActiveTokens as _, scale};
use crate::workspace::TabItem;

/// The input of a number setting.
struct NumberField {
    key: SettingKey,
    input: Entity<InputState>,
}

/// The settings view's state: the query, and an input for each number setting.
pub struct SettingsView {
    search: Entity<InputState>,
    query: SharedString,
    numbers: Vec<NumberField>,
    /// The number settings whose input holds something that isn't a valid value.
    invalid: BTreeSet<SettingKey>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    /// A view of every setting, with an empty search.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!(cx, "settings-search-placeholder"))
                .clean_on_escape()
        });
        let mut subscriptions = vec![cx.subscribe_in(
            &search,
            window,
            |this, search, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.query = search.read(cx).value();
                    cx.notify();
                }
            },
        )];

        let settings = super::get(cx);
        let mut numbers = Vec::new();
        for key in SettingKey::ALL {
            let SettingKind::Number(range) = key.kind() else {
                continue;
            };
            let value = number(&settings, key);
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .validate(|text, _| text.chars().all(|c| c.is_ascii_digit()))
                    .step(step(key))
                    .min(f64::from(*range.start()))
                    .max(f64::from(*range.end()))
                    .default_value(value.to_string())
            });
            subscriptions.push(cx.subscribe_in(
                &input,
                window,
                move |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value();
                        this.number_edited(key, &text, cx);
                    }
                },
            ));
            // Leaving the field shows the setting's value again, replacing anything invalid.
            let focus = input.read(cx).focus_handle(cx);
            let field = input.clone();
            subscriptions.push(cx.on_blur(&focus, window, move |this, window, cx| {
                this.sync_number(key, &field, window, cx)
            }));
            numbers.push(NumberField { key, input });
        }
        subscriptions.push(
            cx.observe_global_in::<ActiveSettings>(window, |this, window, cx| {
                this.settings_changed(window, cx)
            }),
        );

        Self {
            search,
            query: SharedString::default(),
            numbers,
            invalid: BTreeSet::new(),
            _subscriptions: subscriptions,
        }
    }

    /// The search field's text.
    pub fn query(&self) -> &SharedString {
        &self.query
    }

    /// The search field.
    pub fn search(&self) -> &Entity<InputState> {
        &self.search
    }

    /// The settings shown for the query, in order.
    pub fn visible(&self, cx: &App) -> Vec<SettingKey> {
        SettingKey::ALL
            .into_iter()
            .filter(|key| {
                let label = super::label(*key, cx);
                let description = super::description(*key, cx);
                let keywords = super::keywords(*key, cx);
                let path = key.path();
                super::matches(&self.query, &[&label, &description, &keywords, &path])
            })
            .collect()
    }

    /// The input of the number setting `key`.
    pub fn number_input(&self, key: SettingKey) -> Option<&Entity<InputState>> {
        self.numbers
            .iter()
            .find(|field| field.key == key)
            .map(|field| &field.input)
    }

    /// Whether the input of the number setting `key` holds something that isn't a valid value.
    pub fn is_invalid(&self, key: SettingKey) -> bool {
        self.invalid.contains(&key)
    }

    /// Sets the setting `key` to `value`, if it is valid.
    pub fn set(&mut self, key: SettingKey, value: SettingValue, cx: &mut Context<Self>) {
        super::update(cx, |settings| {
            if let Err(err) = settings.set(key, value) {
                tracing::debug!(%err, "ignoring an invalid setting");
            }
        });
    }

    /// Gives the setting `key` its default value, and shows it in its input.
    pub fn reset(&mut self, key: SettingKey, window: &mut Window, cx: &mut Context<Self>) {
        super::update(cx, |settings| settings.reset(key));
        self.invalid.remove(&key);
        if let Some(input) = self.number_input(key).cloned() {
            self.sync_number(key, &input, window, cx);
        }
        cx.notify();
    }

    /// Takes in what the user typed into a number setting's input: a valid value is applied at
    /// once, anything else is marked until it is fixed.
    fn number_edited(&mut self, key: SettingKey, text: &str, cx: &mut Context<Self>) {
        let mut settings = super::get(cx);
        let valid = text
            .trim()
            .parse::<u32>()
            .ok()
            .is_some_and(|value| settings.set(key, SettingValue::Number(value)).is_ok());
        if valid {
            self.invalid.remove(&key);
            super::update(cx, |current| *current = settings);
        } else {
            self.invalid.insert(key);
        }
        cx.notify();
    }

    /// Shows the setting's value in its input, replacing what the user typed.
    fn sync_number(
        &mut self,
        key: SettingKey,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = number(&super::get(cx), key).to_string();
        if input.read(cx).value().as_ref() != value {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.invalid.remove(&key);
        cx.notify();
    }

    /// Shows settings that changed elsewhere (the file, the layout) in the inputs that aren't
    /// being edited.
    fn settings_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let inputs: Vec<(SettingKey, Entity<InputState>)> = self
            .numbers
            .iter()
            .map(|field| (field.key, field.input.clone()))
            .collect();
        for (key, input) in inputs {
            let editing = input.read(cx).focus_handle(cx).is_focused(window);
            if !editing {
                self.sync_number(key, &input, window, cx);
            }
        }
        cx.notify();
    }
}

/// The value of the number setting `key`.
fn number(settings: &Settings, key: SettingKey) -> u32 {
    match settings.get(key) {
        SettingValue::Number(value) => value,
        SettingValue::Theme(_) | SettingValue::Switch(_) => 0,
    }
}

/// How far the step buttons and the arrow keys move a number setting.
fn step(key: SettingKey) -> f64 {
    match key {
        SettingKey::FetchSize | SettingKey::HistoryMaxEntries => 100.,
        SettingKey::SidebarWidth | SettingKey::ResultsHeight => {
            f64::from(f32::from(scale::SIZE_RESIZE_STEP))
        }
        _ => 1.,
    }
}

/// The element id of a part of the row of `key`, such as `setting-reset-editor.font_size`.
fn part_id(part: &str, key: SettingKey) -> ElementId {
    ElementId::Name(format!("setting-{part}-{}", key.path()).into())
}

impl Focusable for SettingsView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.read(cx).focus_handle(cx)
    }
}

impl TabItem for SettingsView {
    fn tab_title(&self, cx: &App) -> SharedString {
        t!(cx, "settings-title")
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let visible = self.visible(cx);
        let problems = super::problem_lines(cx);
        let settings = super::get(cx);

        let header = h_flex()
            .flex_none()
            .gap(scale::SPACE_SM)
            .justify_between()
            .child(
                div()
                    .text_color(tokens.text_primary)
                    .child(t!(cx, "settings-title")),
            )
            .child(
                h_flex()
                    .gap(scale::SPACE_XS)
                    .child(
                        Button::new("settings-open-shortcuts")
                            .label(t!(cx, "settings-open-shortcuts"))
                            .small()
                            .ghost()
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(OpenKeyboardShortcuts), cx)
                            }),
                    )
                    .child(
                        Button::new("settings-open-file")
                            .label(t!(cx, "settings-open-file", file = SETTINGS_FILE))
                            .small()
                            .ghost()
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(OpenSettingsFile), cx)
                            }),
                    ),
            );

        let list = v_flex()
            .id("settings-list")
            .role(Role::List)
            .aria_label(t!(cx, "settings-title"))
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap(scale::SPACE_XS)
            .children(
                visible
                    .iter()
                    .map(|key| self.render_row(*key, &settings, cx).into_any_element()),
            )
            .when(visible.is_empty(), |list| {
                let message = t!(cx, "settings-no-match", query = self.query.to_string());
                list.child(
                    div()
                        .id("settings-no-match")
                        .role(Role::Status)
                        .aria_label(message.clone())
                        .test_support()
                        .p(scale::SPACE_MD)
                        .text_color(tokens.text_muted)
                        .child(message),
                )
            });

        v_flex()
            .id("settings-view")
            .size_full()
            .gap(scale::SPACE_MD)
            .p(scale::SPACE_LG)
            .child(header)
            .child(
                Input::new(&self.search)
                    .cleanable(true)
                    .aria_label(t!(cx, "settings-search-label")),
            )
            .when(!problems.is_empty(), |view| {
                let message: SharedString = problems
                    .iter()
                    .map(SharedString::as_ref)
                    .collect::<Vec<_>>()
                    .join("\n")
                    .into();
                view.child(
                    div()
                        .id("settings-problems-banner")
                        .role(Role::Group)
                        .aria_label(message.clone())
                        .test_support()
                        .child(Alert::warning("settings-problems-alert", message).title(t!(
                            cx,
                            "settings-problems-title",
                            file = SETTINGS_FILE
                        ))),
                )
            })
            .child(list)
    }
}

impl SettingsView {
    fn render_row(
        &self,
        key: SettingKey,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = *cx.tokens();
        let label = super::label(key, cx);
        let default = default_label(key, cx);
        let is_default = settings.is_default(key);

        let control = match settings.get(key) {
            SettingValue::Theme(choice) => {
                self.theme_control(choice, &label, cx).into_any_element()
            }
            SettingValue::Switch(on) => Switch::new(part_id("switch", key))
                .checked(on)
                .accessibility_label(label.clone())
                .on_click(cx.listener(move |this, on: &bool, _, cx| {
                    this.set(key, SettingValue::Switch(*on), cx)
                }))
                .into_any_element(),
            SettingValue::Number(_) => self.number_control(key, &label, cx).into_any_element(),
        };
        let reset = Button::new(part_id("reset", key))
            .label(t!(cx, "settings-reset"))
            .small()
            .ghost()
            .disabled(is_default)
            .tooltip(t!(
                cx,
                "settings-reset-tooltip",
                default = default.to_string()
            ))
            .on_click(cx.listener(move |this, _, window, cx| this.reset(key, window, cx)));

        h_flex()
            .id(part_id("row", key))
            .role(Role::ListItem)
            .aria_label(label.clone())
            .test_support()
            .gap(scale::SPACE_LG)
            .items_start()
            .p(scale::SPACE_MD)
            .rounded(scale::RADIUS_MD)
            .border(scale::SIZE_BORDER)
            .border_color(tokens.border_subtle)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(scale::SPACE_XS)
                    .child(div().text_color(tokens.text_primary).child(label))
                    .child(
                        div()
                            .text_color(tokens.text_muted)
                            .child(super::description(key, cx)),
                    )
                    .child(
                        h_flex()
                            .gap(scale::SPACE_SM)
                            .text_sm()
                            .text_color(tokens.text_muted)
                            .child(t!(cx, "settings-default", value = default.to_string()))
                            .child(
                                div()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .child(key.path()),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap(scale::SPACE_SM)
                    .items_center()
                    .child(control)
                    .child(reset),
            )
    }

    fn theme_control(
        &self,
        choice: ThemePreference,
        label: &SharedString,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let selected = ThemePreference::ALL
            .iter()
            .position(|other| *other == choice);
        let group = RadioGroup::horizontal(part_id("choice", SettingKey::Theme))
            .children(ThemePreference::ALL.map(|option| {
                Radio::new(ElementId::Name(
                    format!("setting-theme-{}", option.key()).into(),
                ))
                .label(super::theme_label(option, cx))
            }))
            .selected_index(selected)
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                if let Some(choice) = ThemePreference::ALL.get(*index) {
                    this.set(SettingKey::Theme, SettingValue::Theme(*choice), cx);
                }
            }));
        div()
            .id(part_id("control", SettingKey::Theme))
            .role(Role::Group)
            .aria_label(label.clone())
            .child(group)
    }

    fn number_control(
        &self,
        key: SettingKey,
        label: &SharedString,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = *cx.tokens();
        let invalid = self.is_invalid(key);
        let range = match key.kind() {
            SettingKind::Number(range) => range,
            SettingKind::Theme | SettingKind::Switch => 0..=0,
        };
        let error = invalid.then(|| {
            let message = t!(
                cx,
                "settings-invalid-number",
                min = *range.start(),
                max = *range.end()
            );
            div()
                .id(part_id("error", key))
                .role(Role::Alert)
                .aria_label(message.clone())
                .test_support()
                .text_sm()
                .text_color(tokens.status_danger)
                .child(message)
        });
        v_flex()
            .gap(scale::SPACE_XXS)
            .items_end()
            .children(self.number_input(key).map(|input| {
                NumberInput::new(input)
                    .small()
                    .w(scale::SIZE_SETTING_NUMBER)
                    .accessibility_label(label.clone())
            }))
            .children(error)
    }
}

/// The default value of `key`, as the interface shows it.
fn default_label(key: SettingKey, cx: &App) -> SharedString {
    match Settings::default().get(key) {
        SettingValue::Theme(choice) => super::theme_label(choice, cx),
        SettingValue::Number(value) => value.to_string().into(),
        SettingValue::Switch(true) => t!(cx, "settings-on"),
        SettingValue::Switch(false) => t!(cx, "settings-off"),
    }
}
