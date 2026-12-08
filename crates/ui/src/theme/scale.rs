//! The spacing, radius and size scales. Views take their measurements from here.

use gpui_kit::{Pixels, px};

/// Gap between an icon and its badge; inner padding of key hints.
pub const SPACE_XXS: Pixels = px(2.);
/// Gap inside a control, between icon and label.
pub const SPACE_XS: Pixels = px(4.);
/// Gap between panes, between controls in a row, row padding.
pub const SPACE_SM: Pixels = px(8.);
/// Horizontal padding of pane headers, grid cells and buttons.
pub const SPACE_MD: Pixels = px(12.);
/// Padding of dialogs and popovers.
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
/// Width of dividers and outlines. The focus ring is twice this.
pub const SIZE_BORDER: Pixels = px(1.);

/// Size of interface text.
pub const TEXT_UI: Pixels = px(13.);
/// Size of SQL and data.
pub const TEXT_MONO: Pixels = px(13.);
