//! The spacing, radius and size scales. Views take their measurements from here.

use gpui_kit::{Pixels, px};
use sextant_store::settings::{DEFAULT_RESULTS_HEIGHT, DEFAULT_SIDEBAR_WIDTH};

/// Gap between an icon and its badge; inner padding of key hints.
pub const SPACE_XXS: Pixels = px(2.);
/// Gap inside a control, between icon and label.
pub const SPACE_XS: Pixels = px(4.);
/// Gap between panes, between controls in a row, row padding.
pub const SPACE_SM: Pixels = px(8.);
/// Horizontal padding of pane headers, grid cells and buttons.
pub const SPACE_MD: Pixels = px(12.);
/// Padding of dialogs and popovers; how far notifications sit from the window's edges.
pub const SPACE_LG: Pixels = px(16.);
/// Between groups in a form or settings page.
pub const SPACE_XL: Pixels = px(24.);
/// Page margins in empty states.
pub const SPACE_XXL: Pixels = px(32.);

/// Corners of tags, key hints and list rows.
pub const RADIUS_SM: Pixels = px(4.);
/// Corners of buttons and inputs.
pub const RADIUS_MD: Pixels = px(6.);
/// Corners of panes, popovers and dialogs.
pub const RADIUS_LG: Pixels = px(10.);

/// Height of buttons and inputs.
pub const SIZE_CONTROL: Pixels = px(28.);
/// Height of list rows and grid rows.
pub const SIZE_ROW: Pixels = px(28.);
/// Height of grid rows in dense mode.
pub const SIZE_ROW_DENSE: Pixels = px(22.);
/// Height of a pane header and of the tab bar.
pub const SIZE_PANE_HEADER: Pixels = px(30.);
/// Height of the status bar.
pub const SIZE_STATUSBAR: Pixels = px(24.);
/// Size of icons.
pub const SIZE_ICON: Pixels = px(16.);
/// A status dot, such as the mark of a tab with unsaved changes.
pub const SIZE_DOT: Pixels = px(8.);
/// Width of dividers and outlines. The focus ring is twice this.
pub const SIZE_BORDER: Pixels = px(1.);
/// Width of the scrollbar gpui-kit draws over the trailing edge of a scrolling list. List rows
/// keep this much room free at their end, so the scrollbar never covers what they show there.
pub const SIZE_SCROLLBAR: Pixels = px(16.);

/// Size of interface text.
pub const TEXT_UI: Pixels = px(13.);
/// Height of a line of text in a notification. Its icon is centered on the first line.
pub const SIZE_NOTIFICATION_LINE: Pixels = px(18.);
/// Size of SQL and data.
pub const TEXT_MONO: Pixels = px(13.);
/// Width of the focus outline around the focused area.
pub const SIZE_FOCUS_RING: Pixels = px(2.);

/// Initial width of the sidebar, until the user resizes it. The settings own the number, so a
/// reset setting and a reset sidebar agree.
pub const SIZE_SIDEBAR: Pixels = px(DEFAULT_SIDEBAR_WIDTH as f32);
/// Narrowest the sidebar can be dragged.
pub const SIZE_SIDEBAR_MIN: Pixels = px(180.);
/// Widest the sidebar can be dragged.
pub const SIZE_SIDEBAR_MAX: Pixels = px(560.);
/// Initial height of the results panel, until the user resizes it. The settings own the number,
/// like [`SIZE_SIDEBAR`].
pub const SIZE_RESULTS: Pixels = px(DEFAULT_RESULTS_HEIGHT as f32);
/// Lowest the results panel can be dragged.
pub const SIZE_RESULTS_MIN: Pixels = px(120.);
/// How far one keyboard resize step moves the divider of the sidebar or the results panel.
pub const SIZE_RESIZE_STEP: Pixels = px(32.);

/// Width of the command palette.
pub const SIZE_PALETTE_WIDTH: Pixels = px(560.);
/// Tallest the command palette's list grows before it scrolls.
pub const SIZE_PALETTE_LIST: Pixels = px(360.);
/// Width of the product tour's callout: room for a short paragraph and a shortcut per line.
pub const SIZE_TOUR_CALLOUT: Pixels = px(360.);
/// The widest the SQL editor's completion popup gets: names, their kind and type.
pub const SIZE_COMPLETION_MENU: Pixels = px(480.);

/// Narrowest a results grid column can be.
pub const SIZE_GRID_COLUMN_MIN: Pixels = px(48.);
/// Widest a results grid column is sized to fit its values, and can be dragged.
pub const SIZE_GRID_COLUMN_MAX: Pixels = px(480.);
/// How far one keyboard step widens or narrows a results grid column.
pub const SIZE_GRID_COLUMN_STEP: Pixels = px(24.);
/// The width of a character of the data font, used to size grid columns when the font can't
/// be measured.
pub const SIZE_GRID_CHAR: Pixels = px(8.);
/// Width of the filter box in the results panel's header.
pub const SIZE_RESULTS_FILTER: Pixels = px(200.);
/// Width of the cell viewer dialog.
pub const SIZE_VIEWER_WIDTH: Pixels = px(640.);
/// Height of the text in the cell viewer dialog.
pub const SIZE_VIEWER_HEIGHT: Pixels = px(360.);
/// Width of the connection form.
pub const SIZE_DIALOG_FORM: Pixels = px(600.);
/// Width of a dialog that asks for one value, such as a password, and of a prompt that asks a
/// question, such as whether to save changes.
pub const SIZE_DIALOG_PROMPT: Pixels = px(400.);
/// Width of the number fields in the settings view.
pub const SIZE_SETTING_NUMBER: Pixels = px(140.);

/// The width of the schema tree beside the details panel.
pub const SIZE_SCHEMA_TREE: Pixels = px(300.);
/// The width of the name column in the schema details panel.
pub const SIZE_DETAILS_NAME: Pixels = px(180.);

#[cfg(test)]
mod tests {
    use gpui_kit::component::scroll::Scrollbar;

    use super::*;

    #[test]
    fn the_scrollbar_room_is_as_wide_as_the_scrollbar() {
        // gpui-kit owns the number; this fails when an upgrade changes it.
        assert_eq!(SIZE_SCROLLBAR, Scrollbar::width());
    }
}
