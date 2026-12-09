//! Resize mode: a short-lived state after a resize action in which plain arrow keys keep
//! resizing the panels, so a big resize needs one chord and then the arrows, held or pressed.

use std::time::Duration;

use gpui_kit::Keystroke;

use super::{Area, PanelResize};

/// How long resize mode waits for the next key before it ends on its own. Every resize starts the
/// wait again, so holding an arrow keeps the mode on.
pub const RESIZE_MODE_TIMEOUT: Duration = Duration::from_secs(2);

/// What a keystroke does while resize mode is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeModeKey {
    /// A plain arrow: resize a panel, in the arrow's direction, and stay in the mode. Nothing
    /// else sees the keystroke.
    Resize(Area, PanelResize),
    /// `escape` or `enter`: end the mode. Nothing else sees the keystroke, so it never also
    /// closes or confirms something.
    Finish,
    /// Any other key: end the mode, and let the keystroke do what it does outside the mode,
    /// such as typing into the editor or starting a shortcut.
    Leave,
    /// A modifier key on its own: keep the mode on and let the keystroke through.
    Ignore,
}

impl ResizeModeKey {
    /// What `keystroke` does while resize mode is on.
    pub fn for_keystroke(keystroke: &Keystroke) -> Self {
        if keystroke.is_modifier_key() {
            return Self::Ignore;
        }
        if keystroke.modifiers.modified() {
            return Self::Leave;
        }
        match keystroke.key.as_str() {
            "right" => Self::Resize(Area::Sidebar, PanelResize::Grow),
            "left" => Self::Resize(Area::Sidebar, PanelResize::Shrink),
            "up" => Self::Resize(Area::Results, PanelResize::Grow),
            "down" => Self::Resize(Area::Results, PanelResize::Shrink),
            "escape" | "enter" => Self::Finish,
            _ => Self::Leave,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(source: &'static str) -> ResizeModeKey {
        ResizeModeKey::for_keystroke(&Keystroke::parse(source).unwrap())
    }

    #[test]
    fn plain_arrows_move_the_divider_they_point_at() {
        use ResizeModeKey::Resize;
        assert_eq!(key("right"), Resize(Area::Sidebar, PanelResize::Grow));
        assert_eq!(key("left"), Resize(Area::Sidebar, PanelResize::Shrink));
        assert_eq!(key("up"), Resize(Area::Results, PanelResize::Grow));
        assert_eq!(key("down"), Resize(Area::Results, PanelResize::Shrink));
    }

    #[test]
    fn escape_and_enter_finish_the_mode() {
        assert_eq!(key("escape"), ResizeModeKey::Finish);
        assert_eq!(key("enter"), ResizeModeKey::Finish);
    }

    #[test]
    fn every_other_key_leaves_the_mode() {
        for source in [
            "x",
            "b",
            "space",
            "tab",
            "backspace",
            "shift-left",
            "alt-right",
            "ctrl-up",
            "cmd-down",
            "ctrl-alt-r",
            "shift-escape",
            "f6",
        ] {
            assert_eq!(key(source), ResizeModeKey::Leave, "{source}");
        }
    }

    #[test]
    fn modifier_keys_on_their_own_are_ignored() {
        for modifier in ["shift", "control", "alt", "platform", "function"] {
            let keystroke = Keystroke {
                key: modifier.into(),
                ..Keystroke::default()
            };
            assert_eq!(
                ResizeModeKey::for_keystroke(&keystroke),
                ResizeModeKey::Ignore,
                "{modifier}"
            );
        }
    }
}
