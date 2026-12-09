# Sextant's English (en-US) messages. en-US is the source language and the fallback for every
# other locale (ADR 0004). See CONTRIBUTING.md, "Adding user-visible text".

## Main window

# The title of the main window, shown in the title bar and the task switcher.
# Variables:
#   $app (String) - the product name, "Sextant". Never translate or hardcode it.
main-window-title = { $app }

## Workspace: the sidebar, the tabs and the results panel

# The title of the sidebar, which lists connections. Also its accessible name.
workspace-sidebar-title = Connections
# Shown in the sidebar while no connection has been created.
workspace-sidebar-empty = No connections yet.
# The accessible name of the area that holds the tabs (SQL editors, table data).
workspace-editor-title = Editor
# The title of the results panel at the bottom. Also its accessible name.
workspace-results-title = Results
# Tooltip of the small button that closes a tab.
workspace-tab-close = Close tab

# The heading of the empty editor area, shown when no tab is open.
# Variables:
#   $app (String) - the product name, "Sextant". Never translate or hardcode it.
workspace-empty-title = Welcome to { $app }. Connect to a database to get started.
# Button that starts creating a database connection. Shown in the sidebar and the empty editor.
workspace-new-connection = New connection
# Button that opens the command palette, which lists every action.
workspace-command-palette = Command palette
# Shortcut hints in the empty editor area, each followed by its key combination.
workspace-shortcut-next-area = Move between areas
workspace-shortcut-toggle-sidebar = Show or hide the sidebar
workspace-shortcut-toggle-results = Show or hide the results

# The hint shown at the bottom of the window after a resize shortcut, while the arrow keys
# resize the panels. Also the hint's accessible name.
workspace-resize-mode = Resizing panels
# In the resize hint, after the Left and Right keys, which make the sidebar narrower and wider.
workspace-resize-mode-sidebar = Sidebar
# In the resize hint, after the Up and Down keys, which make the results panel taller and shorter.
workspace-resize-mode-results = Results
# In the resize hint, after the Escape key, which ends resizing.
workspace-resize-mode-done = Done

## Results panel: the grid of a query's results, at the bottom of the window

# The title in the results panel's header. Also the accessible name of the grid.
results-title = Results
results-empty = Run a query to see its results here.
# The tab of one result when a script returned several.
# Variables:
#   $number (Number) - the result's number, counted from 1.
results-tab = Result { $number }
# Shown in the grid of a result with no rows.
results-no-rows = No rows
# Shown in the grid when the filter matches none of the fetched rows.
results-no-matching-rows = No rows match the filter
# Placeholder of the box that filters the fetched rows.
results-filter-placeholder = Filter rows
# Button shown when fetching stopped at the fetch limit: fetches more rows.
results-fetch-more = Fetch more
# Button shown while a query runs: cancels it.
results-cancel = Cancel
# A binary (bytea) value in a cell: its hex digits, then its size.
# Variables:
#   $value (String) - the start of the value in hex, such as \x0102…
#   $bytes (Number) - the size of the value in bytes.
results-cell-bytes = { $value } ({ $bytes ->
    [one] 1 byte
   *[other] { $bytes } bytes
})

# Status line of the results panel, for the result shown.
# Variables:
#   $rows (Number) - how many rows were fetched.
results-status-streaming = { $rows ->
    [one] 1 row so far…
   *[other] { $rows } rows so far…
}
results-status-paused = { $rows ->
    [one] Paused at the fetch limit after 1 row. More rows are waiting.
   *[other] Paused at the fetch limit after { $rows } rows. More rows are waiting.
}
# Variables:
#   $rows (Number) - how many rows the result has.
#   $duration (String) - how long the query took, such as "35 ms".
results-status-complete = { $rows ->
    [one] 1 row in { $duration }
   *[other] { $rows } rows in { $duration }
}
results-status-canceled-after = { $rows ->
    [one] Canceled after 1 row
   *[other] Canceled after { $rows } rows
}
results-status-failed-after = { $rows ->
    [one] Failed after 1 row
   *[other] Failed after { $rows } rows
}
# The status line with a note after it, such as the filter's.
# Variables:
#   $status (String) - the status.
#   $note (String) - the note.
results-status-with-note = { $status } · { $note }
# Note while the fetched rows are being sorted or filtered.
results-status-sorting = Sorting…
# Note while a filter is on.
# Variables:
#   $shown (Number) - how many fetched rows match the filter.
results-status-matching = { $shown ->
    [one] 1 matches the filter
   *[other] { $shown } match the filter
}
# Status line while a script runs and has returned no rows yet.
results-status-running = Running…
# Status line of a script that was canceled before it returned rows.
results-status-canceled = Canceled
# Status line of a script that ended without returning rows.
results-status-done = Done
# Status line of a script whose last statement changed rows or returned none.
# Variables:
#   $rows (Number) - how many rows the statement changed.
#   $duration (String) - how long it took, such as "35 ms".
results-status-statement-done = { $rows ->
    [one] 1 row affected in { $duration }
   *[other] { $rows } rows affected in { $duration }
}
# Status line of a script that could not go on.
# Variables:
#   $reason (String) - why, such as "The connection to the server was lost."
results-status-interrupted = Stopped: { $reason }
# Shown under the header when a statement of the script failed.
# Variables:
#   $statement (Number) - the statement's number in the script, counted from 1.
#   $message (String) - the error message, usually PostgreSQL's own.
results-error-statement = Statement { $statement } failed: { $message }
results-error-canceled = The query was canceled.
results-error-connection-lost = The connection to the server was lost.
results-error-protocol = The server sent an unexpected response.
results-error-runtime-stopped = Sextant stopped the connection.
# A duration below a second.
# Variables:
#   $ms (Number) - milliseconds.
results-duration-ms = { $ms } ms
# A duration of a second or more.
# Variables:
#   $seconds (String) - seconds with one decimal, such as "1.5".
results-duration-s = { $seconds } s

# The title of the cell viewer, which shows one value in full.
# Variables:
#   $column (String) - the column's name.
#   $type (String) - the column's type, such as "jsonb".
results-viewer-title = { $column } ({ $type })
# Shown in the cell viewer for a NULL value.
results-viewer-null = NULL: no value
# Shown in the cell viewer under a value too long to show whole.
# Variables:
#   $chars (Number) - how many characters are shown.
results-viewer-truncated = Showing the first { $chars } characters. Copy value copies all of it.
# Button in the cell viewer that copies the whole value.
results-viewer-copy = Copy value

## Commands: the names of actions in the command palette and in the keymap file

command-quit = Quit
command-open-command-palette = Open the command palette
command-focus-sidebar = Focus the sidebar
command-focus-editor = Focus the editor
command-focus-results = Focus the results
command-focus-next-area = Focus the next area
command-focus-previous-area = Focus the previous area
command-next-tab = Next tab
command-previous-tab = Previous tab
command-close-tab = Close tab
command-toggle-sidebar = Show or hide the sidebar
command-toggle-results = Show or hide the results
command-make-sidebar-wider = Make the sidebar wider
command-make-sidebar-narrower = Make the sidebar narrower
command-reset-sidebar-width = Reset the sidebar width
command-make-results-taller = Make the results taller
command-make-results-shorter = Make the results shorter
command-reset-results-height = Reset the results height
# Starts resize mode: the arrow keys resize the sidebar and the results panel until Escape.
command-resize-panels = Resize the panels
command-close-window = Close window
command-new-connection = New connection
# Opens the user's keymap file, where shortcuts are changed, in the system's text editor.
command-open-keymap-file = Open keymap file
# Opens the settings view in a tab.
command-open-settings = Open settings
# Opens the user's settings file in the system's text editor.
command-open-settings-file = Open settings file
# Shows the light or the dark theme to match the operating system's appearance. The default.
command-follow-system-theme = Follow the system theme
# Always shows the light theme, whatever the operating system's appearance.
command-use-light-theme = Use the light theme
# Always shows the dark theme, whatever the operating system's appearance.
command-use-dark-theme = Use the dark theme
command-results-move-up = Results: move up
command-results-move-down = Results: move down
command-results-move-left = Results: move left
command-results-move-right = Results: move right
command-results-move-page-up = Results: move one page up
command-results-move-page-down = Results: move one page down
command-results-move-to-row-start = Results: move to the first column
command-results-move-to-row-end = Results: move to the last column
command-results-move-to-top = Results: move to the first row
command-results-move-to-bottom = Results: move to the last row
command-results-select-up = Results: extend the selection up
command-results-select-down = Results: extend the selection down
command-results-select-left = Results: extend the selection left
command-results-select-right = Results: extend the selection right
command-results-select-page-up = Results: extend the selection one page up
command-results-select-page-down = Results: extend the selection one page down
command-results-select-to-row-start = Results: extend the selection to the first column
command-results-select-to-row-end = Results: extend the selection to the last column
command-results-select-to-top = Results: extend the selection to the first row
command-results-select-to-bottom = Results: extend the selection to the last row
command-results-select-rows = Results: select whole rows
command-results-select-all = Results: select all
command-results-copy = Results: copy
command-results-copy-with-headers = Results: copy with column names
command-results-copy-as-csv = Results: copy as CSV
command-results-copy-as-json = Results: copy as JSON
command-results-copy-as-sql-values = Results: copy as SQL values
command-results-open-cell-viewer = Results: show the whole value
command-results-sort-by-column = Results: sort by this column
command-results-filter-rows = Results: filter rows
command-results-widen-column = Results: widen the column
command-results-narrow-column = Results: narrow the column
command-results-fit-column = Results: fit the column to its values
command-results-next-result = Results: next result
command-results-previous-result = Results: previous result
# Fetches more rows of a result that stopped at the fetch limit.
command-results-fetch-more = Results: fetch more rows
# Cancels the running query with a cancel request to the server.
command-results-cancel-query = Results: cancel the query

## Command palette

# Placeholder of the search field at the top of the command palette.
palette-placeholder = Type a command
# Accessible name of the command palette's search field.
palette-label = Search commands
# Shown in the command palette when no command matches what was typed.
palette-no-match = No matching commands

## Keymap file: shortcuts the user changed. Variables named $file hold the file name,
## "keymap.toml". $action holds an action's name in the file, such as "workspace::CloseTab".
## $keys holds a key combination as the user wrote it, such as "secondary-b". Never translate
## those values.

# Title of the warning shown when the keymap file has problems. Each problem follows on its own
# line.
keymap-problems-title = Problems in { $file }
# $detail is the operating system's error message.
keymap-problem-unreadable = { $file } could not be read: { $detail }. The shortcuts in effect stay as they are.
# $detail is the TOML parser's error message; $line is the line number.
keymap-problem-syntax-line = { $file } has an error on line { $line }: { $detail }. The shortcuts in effect stay as they are.
# $detail is the TOML parser's error message.
keymap-problem-syntax = { $file } has an error: { $detail }. The shortcuts in effect stay as they are.
# $key is the name of a setting the file doesn't support.
keymap-problem-unknown-key = "{ $key }" is not a keymap setting and was ignored. Shortcuts go under [bindings].
keymap-problem-bindings-not-a-table = "bindings" must be a table, written [bindings]. It was ignored.
keymap-problem-invalid-value = The shortcut for { $action } must be a key combination in quotes, or a list of them. It was ignored.
keymap-problem-unknown-action = { $action } is not an action. Its shortcuts were ignored.
keymap-problem-invalid-keys = "{ $keys }" is not a valid key combination for { $action }. It was ignored.
# $first and $second are the names of two commands, as shown in the command palette.
keymap-problem-conflict = { $keys } is the shortcut of both "{ $first }" and "{ $second }". Only one of them will run.
# Title of the error shown when the keymap file doesn't exist and couldn't be created.
keymap-create-failed-title = { $file } could not be created
# The error under that title. $detail is the operating system's error message.
keymap-create-failed = { $detail }

# The comment at the top of a new keymap file. Each line becomes a comment line in the file.
# Keep the example lines (those that start with quotes) exactly as they are.
# Variables:
#   $app (String) - the product name, "Sextant". Never translate or hardcode it.
keymap-file-header =
    { $app } keyboard shortcuts. Changes apply as soon as you save this file.

    Give an action new shortcuts by removing the "#" in front of its line under [bindings] and
    changing the keys. The keys you set replace the action's default shortcuts. For example:

      "workspace::ToggleSidebar" = "secondary-b"
      "workspace::NextTab" = ["ctrl-tab", "ctrl-pagedown"]
      "workspace::CloseTab" = []

    "secondary" is Command on macOS and Control elsewhere. Join modifiers and a key with "-",
    such as "ctrl-shift-p". Separate keystrokes that are pressed one after another with a space,
    such as "ctrl-k ctrl-s". An empty list removes every shortcut of the action.

## Settings: the settings view, the settings file and its problems. Variables named $file hold
## the file name, "settings.toml". $key holds a setting's name in the file, such as
## "editor.font_size". Never translate those values.

# The title of the settings view and of its tab. Also the accessible name of the list of settings.
settings-title = Settings
# Placeholder of the search field at the top of the settings view.
settings-search-placeholder = Search settings
# Accessible name of the settings view's search field.
settings-search-label = Search settings
# Shown in the settings view when no setting matches what was typed.
# $query is what was typed.
settings-no-match = No setting matches "{ $query }".
# Button in the settings view that opens the settings file in the system's text editor.
settings-open-file = Open { $file }
# Below each setting: its default value. $value is the value, such as "13" or "On".
settings-default = Default: { $value }
# Button next to each setting that gives it its default value back.
settings-reset = Reset
# Tooltip of that button. $default is the default value.
settings-reset-tooltip = Reset to the default, { $default }
# Shown under a number setting while its field holds something that isn't a valid value.
settings-invalid-number = Enter a whole number from { $min } to { $max }.
# The values of an on/off setting, as shown for its default.
settings-on = On
settings-off = Off
# The choices of the theme setting.
settings-theme-system = Follow the system
settings-theme-light = Light
settings-theme-dark = Dark

# Each setting has a name, a description, and keywords: more words, separated by spaces, that
# find the setting when searched for. Keywords can be synonyms in the target language; they are
# never shown.
setting-theme = Theme
setting-theme-description = Use the light or dark theme, or follow the light or dark appearance of the system.
setting-theme-keywords = appearance color colour mode night day
setting-editor-font-size = Editor font size
setting-editor-font-size-description = The size of text in SQL editors, in pixels.
setting-editor-font-size-keywords = text zoom typeface letters
setting-fetch-size = Result fetch size
setting-fetch-size-description = How many rows are fetched from the server at a time while results stream in. Larger batches finish big results sooner; smaller ones show the first rows sooner and use less memory.
setting-fetch-size-keywords = rows batch page limit query grid
setting-confirm-destructive = Confirm destructive statements
setting-confirm-destructive-description = On protected connections, ask before running DROP, TRUNCATE, or UPDATE or DELETE without WHERE.
setting-confirm-destructive-keywords = safety protect production prod warn drop truncate delete update
setting-sidebar-width = Sidebar width
setting-sidebar-width-description = The width of the connections sidebar, in pixels. Saved when you resize it.
setting-sidebar-width-keywords = layout panel pane size connections
setting-results-height = Results panel height
setting-results-height-description = The height of the results panel, in pixels. Saved when you resize it.
setting-results-height-keywords = layout panel pane size grid

# Title of the warning shown when the settings file has problems, and of the same notice at the
# top of the settings view. Each problem follows on its own line.
settings-problems-title = Problems in { $file }
# The last line of that warning when changes are not saved because of the problems.
settings-not-saved = { $file } is not changed while it has problems, so nothing you wrote is lost. Settings you change in the app apply until you quit, and are saved once the file is fixed.
# $detail is the operating system's error message.
settings-problem-unreadable = { $file } could not be read: { $detail }.
# $detail is the TOML parser's error message; $line is the line number.
settings-problem-syntax-line = { $file } has an error on line { $line }: { $detail }. The default settings are used.
# $detail is the TOML parser's error message.
settings-problem-syntax = { $file } has an error: { $detail }. The default settings are used.
# $version is the number of the current file format. Keep "version = { $version }" as it is.
settings-problem-missing-version = { $file } has no format version. Add the line "version = { $version }" at the top. The default settings are used.
# $app is the product name, "Sextant"; $version is the version number found in the file.
settings-problem-unknown-version = { $file } has format version { $version }, which no version of { $app } writes. The default settings are used.
# $app is the product name, "Sextant"; $version is the version number found in the file.
settings-problem-newer-version = { $file } was written by a newer version of { $app } (format version { $version }). The default settings are used.
# $version is the format version of the file; $detail says what went wrong.
settings-problem-migration-failed = { $file } could not be upgraded from format version { $version }: { $detail }. The default settings are used.
settings-problem-not-a-section = "{ $key }" must be a table, written [{ $key }]. It was ignored.
settings-problem-unknown-setting = "{ $key }" is not a setting. It was ignored.
# $default is the default value, as written in the file, such as "system".
settings-problem-invalid-theme = { $key } must be "system", "light" or "dark". The default, { $default }, is used.
# $min and $max are the smallest and largest values; $default is the default value.
settings-problem-invalid-number = { $key } must be a whole number from { $min } to { $max }. The default, { $default }, is used.
# $default is the default value, "true" or "false".
settings-problem-invalid-switch = { $key } must be true or false. The default, { $default }, is used.
# $detail is the operating system's error message.
settings-problem-write-failed = Settings could not be saved: { $detail }. Your changes apply until you quit.
# Title of the error shown when the settings file doesn't exist and couldn't be created.
settings-create-failed-title = { $file } could not be created
# The error under that title. $detail is the operating system's error message.
settings-create-failed = { $detail }

# The comment at the top of the settings file. Each line becomes a comment line in the file.
# Keep "#" as it is.
# Variables:
#   $app (String) - the product name, "Sextant". Never translate or hardcode it.
settings-file-header =
    { $app } settings. Changes apply as soon as you save this file.

    A line that starts with "#" shows a setting at its default value. To change a setting,
    remove the "#" in front of it and edit the value. You can also change settings in the app:
    run "Open settings" from the command palette.
