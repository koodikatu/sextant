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
# Shown in the results panel before any query has run.
workspace-results-empty = Run a query to see its results here.
# Tooltip of the small button that closes a tab.
workspace-tab-close = Close tab
# Accessible name of the dot on a tab whose changes are not saved.
workspace-tab-unsaved = Unsaved changes
# Asked when closing a tab with unsaved changes. $title is the tab's title, such as a file name.
workspace-close-tab-prompt = Save the changes to { $title }?
workspace-close-tab-detail = Your changes will be lost if you don't save them.
# The answers to that question.
workspace-prompt-save = Save
workspace-prompt-dont-save = Don't save
workspace-prompt-cancel = Cancel
# Asked when closing a window or quitting while tabs have unsaved changes.
# Variables:
#   $count (Number) - how many tabs have unsaved changes.
workspace-discard-prompt = { $count ->
    [one] A tab has unsaved changes.
   *[other] { $count } tabs have unsaved changes.
}
workspace-discard-detail = Your changes will be lost. To keep them, cancel and save them first.
# The answer that closes the window and loses the changes.
workspace-discard-close-window = Close without saving
# The answer that quits and loses the changes.
workspace-discard-quit = Quit without saving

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
# Shows the light or the dark theme to match the operating system's appearance. The default.
command-follow-system-theme = Follow the system theme
# Always shows the light theme, whatever the operating system's appearance.
command-use-light-theme = Use the light theme
# Always shows the dark theme, whatever the operating system's appearance.
command-use-dark-theme = Use the dark theme
command-new-sql-editor = New SQL editor
command-open-sql-file = Open SQL file
command-save = Save
command-save-as = Save as
# Comments out the selected lines with "--", or uncomments them.
command-toggle-comment = Toggle line comment
command-undo = Undo
command-redo = Redo
command-cut = Cut
command-copy = Copy
command-paste = Paste
command-select-all = Select all
command-find = Find
command-replace = Find and replace
# Adds another text cursor on the line above, for editing several lines at once.
command-add-cursor-above = Add cursor above
command-add-cursor-below = Add cursor below
command-indent = Indent
command-outdent = Outdent

## SQL editor

# The title of a SQL editor whose script hasn't been saved to a file yet.
# Variables:
#   $number (Number) - counts up for each new editor: Untitled-1, Untitled-2, ...
sql-editor-untitled = Untitled-{ $number }
# Accessible name of the SQL editor's text area.
sql-editor-label = SQL editor
# The button of the file dialog that opens SQL files.
sql-editor-open-button = Open
# Title of the error shown when a file can't be opened. $file is its name.
sql-editor-open-failed = { $file } could not be opened
# Title of the error shown when a file can't be saved. $file is its name.
sql-editor-save-failed = { $file } could not be saved
# Shown under the open error when the file isn't UTF-8 text.
sql-editor-not-utf8 = The file is not UTF-8 text, the only encoding the editor reads.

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
