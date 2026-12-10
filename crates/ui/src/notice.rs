//! Notifications with an icon that shows their kind: information, success, warning or error.
//!
//! gpui-kit's notification draws the icon of its type itself, at a fixed pixel offset from the
//! top, while its padding and text scale with the interface font size. At Sextant's size the icon
//! sits a few pixels below the first line of text (#197). So Sextant lays out the icon and the
//! text of such a notification itself, in the notification's content: the icon sits in the same
//! row as the text, centered on its first line, whatever the text is.
//!
//! Build every notification with an icon here, never with gpui-kit's `with_type`, `icon` or typed
//! constructors (clippy rejects them); and don't give the result a `title`, `message` or
//! `content` of its own, which gpui-kit would draw apart from the icon.

use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Pixels, Role, SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    div, prelude::FluentBuilder as _,
};

use crate::t;
use crate::theme::{ActiveTokens as _, scale};

/// The id of the icon of a notification.
pub(crate) const ICON_ID: &str = "notification-icon";
/// The id of the title of a notification.
pub(crate) const TITLE_ID: &str = "notification-title";
/// The id of the message of a notification, unless [`Notice::status`] gives it another.
pub(crate) const MESSAGE_ID: &str = "notification-message";

/// A notification of `kind`, with its icon. Add its text, then turn it into a [`Notification`]
/// with [`Notice::build`] (or `into`) to set what gpui-kit offers on top, such as an id, an
/// action or whether it hides by itself.
pub(crate) fn notice(kind: NotificationType) -> Notice {
    Notice {
        kind,
        title: None,
        message: None,
        lines: None,
    }
}

/// A notification of `kind` with `title` and one line of text per entry of `lines` (see
/// [`Notice::lines`]). Stays until dismissed.
pub(crate) fn with_lines(
    kind: NotificationType,
    title: SharedString,
    id: &'static str,
    lines: Vec<SharedString>,
) -> Notification {
    notice(kind)
        .title(title)
        .lines(id, lines)
        .build()
        .autohide(false)
}

/// The text of a notification with an icon. See [`notice`].
#[derive(Clone)]
pub(crate) struct Notice {
    kind: NotificationType,
    title: Option<SharedString>,
    message: Option<Message>,
    lines: Option<Lines>,
}

/// The message under the title, with the id and the role of the element that holds it.
#[derive(Clone)]
struct Message {
    id: &'static str,
    role: Option<Role>,
    text: SharedString,
}

/// Lines of text under the title and message, in one element named after all of them.
#[derive(Clone)]
struct Lines {
    id: &'static str,
    label: SharedString,
    lines: Vec<SharedString>,
}

impl Notice {
    /// Sets the title, the first line in bold.
    pub(crate) fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Sets the message, under the title. It sits in an element with the id [`MESSAGE_ID`].
    pub(crate) fn message(mut self, message: impl Into<SharedString>) -> Self {
        self.message = Some(Message {
            id: MESSAGE_ID,
            role: None,
            text: message.into(),
        });
        self
    }

    /// Sets the message, in an element with the id `id` that assistive technology announces as a
    /// status, named after the message.
    pub(crate) fn status(mut self, id: &'static str, message: impl Into<SharedString>) -> Self {
        self.message = Some(Message {
            id,
            role: Some(Role::Status),
            text: message.into(),
        });
        self
    }

    /// Adds one line of text per entry of `lines`, under the title and message. The lines sit in
    /// an element with the id `id`, named after all of them for assistive technology.
    pub(crate) fn lines(mut self, id: &'static str, lines: Vec<SharedString>) -> Self {
        let label = lines
            .iter()
            .map(SharedString::as_ref)
            .collect::<Vec<_>>()
            .join("\n")
            .into();
        self.lines = Some(Lines { id, label, lines });
        self
    }

    /// The notification that shows this icon and text.
    pub(crate) fn build(self) -> Notification {
        Notification::new().content(move |_, _, cx| self.render(cx))
    }

    /// The icon, then the text beside it. Every line of text is [`scale::SIZE_NOTIFICATION_LINE`]
    /// high, and the icon sits as far below the top of the first line as above its bottom.
    fn render(&self, cx: &App) -> AnyElement {
        let tokens = cx.tokens();
        let (icon, color, label) = match self.kind {
            NotificationType::Info => (
                IconName::Info,
                tokens.status_info,
                t!(cx, "notification-level-info"),
            ),
            NotificationType::Success => (
                IconName::CircleCheck,
                tokens.status_success,
                t!(cx, "notification-level-success"),
            ),
            NotificationType::Warning => (
                IconName::TriangleAlert,
                tokens.status_warning,
                t!(cx, "notification-level-warning"),
            ),
            NotificationType::Error => (
                IconName::CircleX,
                tokens.status_danger,
                t!(cx, "notification-level-error"),
            ),
        };
        h_flex()
            .items_start()
            .gap(scale::SPACE_SM)
            .child(
                div()
                    .id(ICON_ID)
                    .test_support()
                    .role(Role::Image)
                    .aria_label(label)
                    .flex_none()
                    .size(ICON_SIZE)
                    .mt(icon_offset())
                    .child(Icon::new(icon).text_color(color).w(ICON_SIZE).h(ICON_SIZE)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .line_height(scale::SIZE_NOTIFICATION_LINE)
                    .when_some(self.title.clone(), |text, title| {
                        text.child(
                            div()
                                .id(TITLE_ID)
                                .test_support()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                    })
                    .when_some(self.message.clone(), |text, message| {
                        text.child(
                            div()
                                .id(message.id)
                                .test_support()
                                .when_some(message.role, |element, role| {
                                    element.role(role).aria_label(message.text.clone())
                                })
                                .child(message.text),
                        )
                    })
                    .when_some(self.lines.clone(), |text, lines| {
                        text.child(
                            v_flex()
                                .id(lines.id)
                                .role(Role::Group)
                                .aria_label(lines.label)
                                .test_support()
                                .gap(scale::SPACE_XS)
                                .children(lines.lines.into_iter().map(|line| div().child(line))),
                        )
                    }),
            )
            .into_any_element()
    }
}

impl From<Notice> for Notification {
    fn from(notice: Notice) -> Self {
        notice.build()
    }
}

/// How big the icon is: as big as the interface text, the size gpui-kit gives it.
const ICON_SIZE: Pixels = scale::TEXT_UI;

/// How far the icon sits below the top of the first line of text: half of what the line has
/// more than the icon.
fn icon_offset() -> Pixels {
    (scale::SIZE_NOTIFICATION_LINE - ICON_SIZE) / 2.
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::component::WindowExt as _;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AnyWindowHandle, AppContext as _, Bounds, TestAppContext, size};

    use super::*;

    const KINDS: [NotificationType; 4] = [
        NotificationType::Info,
        NotificationType::Success,
        NotificationType::Warning,
        NotificationType::Error,
    ];

    /// What a notification shows, from the shortest to the longest.
    fn shapes(kind: NotificationType) -> Vec<(&'static str, Notice)> {
        let long = "A title long enough to wrap onto a second line, and onto a third, because \
                    it goes on well past the width of a notification";
        vec![
            ("title only", notice(kind).title("Title")),
            ("message only", notice(kind).message("Message")),
            (
                "title and message",
                notice(kind).title("Title").message("Message"),
            ),
            ("status", notice(kind).status("a-status", "Status")),
            (
                "title and lines",
                notice(kind).title("Title").message("Message").lines(
                    "some-lines",
                    vec!["One".into(), "Two".into(), "Three".into()],
                ),
            ),
            (
                "wrapping title",
                notice(kind).title(long).message("Message"),
            ),
        ]
    }

    async fn open(cx: &mut TestAppContext) -> AnyWindowHandle {
        cx.update(crate::init);
        let (window, _) = cx.update(crate::open_main_window).await.unwrap();
        cx.run_until_parked();
        window
    }

    /// Lets notifications finish sliding in or out, and draws the window.
    fn settle(window: AnyWindowHandle, cx: &mut TestAppContext) {
        for _ in 0..10 {
            cx.executor().advance_clock(Duration::from_millis(100));
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
    }

    /// The vertical center of `bounds`.
    fn middle(bounds: Bounds<Pixels>) -> f32 {
        f32::from(bounds.top() + bounds.size.height / 2.)
    }

    #[gpui_kit::test]
    async fn the_icon_is_centered_on_the_first_line_of_text(cx: &mut TestAppContext) {
        let window = open(cx).await;
        let line = scale::SIZE_NOTIFICATION_LINE;
        for kind in KINDS {
            for (shape, note) in shapes(kind) {
                let case = format!("{kind:?}, {shape}");
                let first_id = if note.title.is_some() {
                    TITLE_ID
                } else {
                    note.message.as_ref().map(|m| m.id).unwrap()
                };
                cx.update_window(window, |_, window, cx| window.push_notification(note, cx))
                    .unwrap();
                settle(window, cx);
                cx.update_window(window, |_, window, _| {
                    let icon = window.find(ICON_ID);
                    let first = window.find(first_id).bounds();
                    assert!(icon.visible(), "{case}: {icon:?}");
                    let icon = icon.bounds();
                    assert_eq!(icon.size, size(ICON_SIZE, ICON_SIZE), "{case}");
                    // The first line is the top `line` of the first piece of text: all of it when
                    // it fits on one line.
                    if shape == "wrapping title" {
                        assert!(first.size.height >= line * 2., "{case}: {first:?}");
                    } else {
                        assert_eq!(first.size.height, line, "{case}: {first:?}");
                    }
                    let first_line = Bounds::new(first.origin, size(first.size.width, line));
                    assert!(
                        (middle(icon) - middle(first_line)).abs() < 0.01,
                        "{case}: icon {icon:?}, first line {first_line:?}"
                    );
                    // Beside the text, not over it.
                    assert!(icon.right() < first.left(), "{case}: {icon:?}, {first:?}");
                })
                .unwrap();
                cx.update_window(window, |_, window, cx| window.clear_notifications(cx))
                    .unwrap();
                settle(window, cx);
            }
        }
    }

    #[gpui_kit::test]
    async fn the_icon_is_named_after_the_kind(cx: &mut TestAppContext) {
        let window = open(cx).await;
        for (kind, name) in [
            (NotificationType::Info, "Information"),
            (NotificationType::Success, "Success"),
            (NotificationType::Warning, "Warning"),
            (NotificationType::Error, "Error"),
        ] {
            cx.update_window(window, |_, window, cx| {
                window.push_notification(notice(kind).message("Message"), cx)
            })
            .unwrap();
            settle(window, cx);
            cx.update_window(window, |_, window, _| {
                let icon = window.find(ICON_ID);
                assert_eq!(icon.role(), Some(Role::Image), "{kind:?}");
                assert_eq!(icon.label(), Some(name), "{kind:?}");
            })
            .unwrap();
            cx.update_window(window, |_, window, cx| window.clear_notifications(cx))
                .unwrap();
            settle(window, cx);
        }
    }

    #[gpui_kit::test]
    async fn the_text_is_shown_and_named_for_assistive_technology(cx: &mut TestAppContext) {
        let window = open(cx).await;
        let note = with_lines(
            NotificationType::Warning,
            "Title".into(),
            "some-lines",
            vec!["One".into(), "Two".into()],
        );
        cx.update_window(window, |_, window, cx| window.push_notification(note, cx))
            .unwrap();
        settle(window, cx);
        cx.update_window(window, |_, window, _| {
            let lines = window.find("some-lines");
            assert_eq!(lines.role(), Some(Role::Group));
            assert_eq!(lines.label(), Some("One\nTwo"));
            let title = window.find(TITLE_ID).bounds();
            // One line each, under the title.
            assert!(lines.bounds().top() >= title.bottom(), "{lines:?}");
            assert!(
                lines.bounds().size.height >= scale::SIZE_NOTIFICATION_LINE * 2.,
                "{lines:?}"
            );
        })
        .unwrap();
        cx.update_window(window, |_, window, cx| {
            window.clear_notifications(cx);
            window.push_notification(
                notice(NotificationType::Info).status("a-status", "Done"),
                cx,
            );
        })
        .unwrap();
        settle(window, cx);
        cx.update_window(window, |_, window, _| {
            let status = window.find("a-status");
            assert_eq!(status.role(), Some(Role::Status));
            assert_eq!(status.label(), Some("Done"));
            assert!(window.try_find(MESSAGE_ID).is_none());
            assert!(window.try_find(TITLE_ID).is_none());
        })
        .unwrap();
    }
}
