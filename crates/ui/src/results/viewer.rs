//! The cell viewer: a dialog that shows one value in full, with JSON laid out for reading.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _, v_flex};
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Entity, Focusable as _, InteractiveElement as _,
    ParentElement as _, SharedString, Styled as _, TestSupportExt as _, Window, div,
    prelude::FluentBuilder as _,
};
use sextant_core::query::Column;
use sextant_core::results::pretty_json;
use sextant_core::value::{DisplayContext, TimeZone, Value};

use crate::theme::{ActiveTokens as _, scale};

/// The most characters the viewer shows. Longer values are cut, and its copy button still
/// copies all of it.
pub const VIEWER_MAX_CHARS: usize = 1_000_000;

/// What the viewer shows for a value: the text, and whether it was cut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewerText {
    /// The text to show: the value's text form, JSON re-indented.
    pub text: String,
    /// Whether the value is longer than `text`.
    pub truncated: bool,
}

impl ViewerText {
    /// The text the viewer shows for `value`, or `None` for `NULL`.
    pub fn of(value: &Value, time_zone: &TimeZone) -> Option<ViewerText> {
        if value.is_null() {
            return None;
        }
        let rendered =
            value.display(&DisplayContext::new(time_zone.clone()).with_max_chars(VIEWER_MAX_CHARS));
        let text = match value {
            Value::Json(_) | Value::Jsonb(_) if !rendered.truncated => pretty_json(&rendered.text),
            _ => rendered.text,
        };
        Some(ViewerText {
            text,
            truncated: rendered.truncated,
        })
    }
}

/// Opens the viewer for `value` of `column`.
pub fn open(
    column: &Column,
    value: &Value,
    time_zone: &TimeZone,
    window: &mut Window,
    cx: &mut App,
) {
    let title: SharedString = crate::t!(
        cx,
        "results-viewer-title",
        column = column.name.clone(),
        type = column.type_name.clone()
    );
    let shown = ViewerText::of(value, time_zone);
    let full = (!value.is_null()).then(|| value.to_text(time_zone));
    let state: Option<Entity<TextareaState>> = shown.as_ref().map(|shown| {
        let text = shown.text.clone();
        cx.new(|cx| {
            TextareaState::new(window, cx)
                .soft_wrap(true)
                .default_value(text)
        })
    });
    let truncated = shown.as_ref().is_some_and(|shown| shown.truncated);
    if let Some(state) = &state {
        let focus = state.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }
    window.open_dialog(cx, move |dialog, _, cx| {
        let tokens = *cx.tokens();
        let full = full.clone();
        dialog
            .title(title.clone())
            .w(scale::SIZE_VIEWER_WIDTH)
            .child(
                v_flex()
                    .id("results-viewer")
                    .test_support()
                    .gap(scale::SPACE_SM)
                    .when_some(state.as_ref(), |this, state| {
                        this.child(
                            Textarea::new(state)
                                .readonly(true)
                                .accessibility_id("results-viewer-text")
                                .h(scale::SIZE_VIEWER_HEIGHT),
                        )
                    })
                    .when(state.is_none(), |this| {
                        this.child(
                            div()
                                .italic()
                                .text_color(tokens.grid_null)
                                .child(crate::t!(cx, "results-viewer-null")),
                        )
                    })
                    .when(truncated, |this| {
                        this.child(div().text_color(tokens.text_muted).child(crate::t!(
                            cx,
                            "results-viewer-truncated",
                            chars = VIEWER_MAX_CHARS
                        )))
                    }),
            )
            .footer(
                Button::new("results-viewer-copy")
                    .label(crate::t!(cx, "results-viewer-copy"))
                    .small()
                    .primary()
                    .when(full.is_none(), |button| button.disabled(true))
                    .on_click(move |_, _, cx| {
                        if let Some(text) = &full {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        }
                    }),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_laid_out_and_other_values_are_shown_as_they_are() {
        let json = Value::Jsonb(r#"{"a": [1, 2]}"#.into());
        assert_eq!(
            ViewerText::of(&json, &TimeZone::UTC),
            Some(ViewerText {
                text: "{\n  \"a\": [\n    1,\n    2\n  ]\n}".into(),
                truncated: false
            })
        );
        let text = Value::Text("line 1\nline 2".into());
        assert_eq!(
            ViewerText::of(&text, &TimeZone::UTC).map(|shown| shown.text),
            Some("line 1\nline 2".into())
        );
        assert_eq!(ViewerText::of(&Value::Null, &TimeZone::UTC), None);
    }

    #[test]
    fn huge_values_are_cut() {
        let huge = Value::Text("x".repeat(VIEWER_MAX_CHARS + 10));
        let shown = ViewerText::of(&huge, &TimeZone::UTC).unwrap();
        assert!(shown.truncated);
        assert_eq!(
            shown.text.chars().count(),
            VIEWER_MAX_CHARS + 1,
            "with the ellipsis"
        );
        // Cut JSON is shown as it is, not re-indented.
        let json = Value::Json(format!("[{}]", "1,".repeat(VIEWER_MAX_CHARS)));
        let shown = ViewerText::of(&json, &TimeZone::UTC).unwrap();
        assert!(shown.truncated);
        assert!(!shown.text.contains('\n'));
    }
}
