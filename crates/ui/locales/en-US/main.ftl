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
# Opens the keyboard shortcuts view in a tab, where every command's shortcuts can be changed.
command-open-keyboard-shortcuts = Open keyboard shortcuts
# The commands of the list in the keyboard shortcuts view. "Shortcut" there is a key combination
# that runs a command.
command-select-next-shortcut = Select the next command's shortcuts
command-select-previous-shortcut = Select the previous command's shortcuts
command-change-shortcut = Change the selected command's shortcut
command-add-shortcut = Add a shortcut to the selected command
command-remove-shortcuts = Remove the selected command's shortcuts
command-reset-shortcuts = Reset the selected command's shortcuts
command-focus-shortcut-search = Search keyboard shortcuts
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
# Title of the error shown when a shortcut changed in the keyboard shortcuts view couldn't be
# saved in the keymap file. One of the four messages below follows it.
keymap-change-failed-title = The shortcut could not be saved in { $file }
# $detail is the operating system's error message.
keymap-change-failed-io = { $detail }
# $detail is the TOML parser's error message; $line is the line number.
keymap-change-failed-syntax-line = { $file } has an error on line { $line }: { $detail }. Fix the file, then change the shortcut again.
# $detail is the TOML parser's error message.
keymap-change-failed-syntax = { $file } has an error: { $detail }. Fix the file, then change the shortcut again.
keymap-change-failed-bindings = "bindings" in { $file } must be a table, written [bindings]. Fix the file, then change the shortcut again.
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

## Keyboard shortcuts view: every command with its shortcuts, to change them without editing
## the keymap file. Variables named $file hold the file name, "keymap.toml". Never translate it.

# The title of the view and of its tab. Also the accessible name of the list of commands.
shortcuts-title = Keyboard shortcuts
# Placeholder of the search field at the top of the view.
shortcuts-search-placeholder = Search by command or by keys, such as Ctrl+B
# Accessible name of the search field.
shortcuts-search-label = Search keyboard shortcuts
# Shown when no command matches what was typed. $query is what was typed.
shortcuts-no-match = No command matches "{ $query }".
# Button that opens the keymap file in the system's text editor.
shortcuts-open-file = Open { $file }
# Shown in place of the keys of a command that has no shortcut.
shortcuts-none = No shortcut
# Next to a command whose shortcuts were changed from the defaults.
shortcuts-customized = Changed
# Under a command that shares a shortcut with another command, which is named by $other.
shortcuts-conflict = Shares a shortcut with "{ $other }"
# Buttons of the selected command, and the hints at the bottom of the view.
shortcuts-change = Change
shortcuts-add = Add
shortcuts-remove = Remove
shortcuts-reset = Reset to default
# Shown while a new shortcut is recorded, before any key is pressed.
shortcuts-recording = Press the new shortcut
shortcuts-recording-add = Press the shortcut to add
# Under the keys being recorded.
shortcuts-recording-hint = Enter saves it, Escape cancels. Keys pressed one after another form a sequence.
# Shown when a key that can't be part of a shortcut was pressed. $keys is the key, as written in
# the keymap file.
shortcuts-rejected-key = { $keys } can't be used in a shortcut.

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
# Button in the settings view that opens the keyboard shortcuts view.
settings-open-shortcuts = Keyboard shortcuts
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
