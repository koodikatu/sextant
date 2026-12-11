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
# The accessible name of the tab bar shown above the results while the editor is hidden.
workspace-tab-strip = Open tabs
# The title of the results panel at the bottom. Also its accessible name.
workspace-results-title = Results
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
# Asked before new results replace results whose row changes were not applied (running a
# query, or opening a table's data), and before closing the window or quitting loses them.
# Variables:
#   $count (Number) - how many rows have changes that were not applied.
workspace-replace-results-prompt = { $count ->
    [one] A row in the results has a change that was not applied.
   *[other] { $count } rows in the results have changes that were not applied.
}
workspace-replace-results-detail = New results replace the ones shown, and these changes will be lost. To keep them, review and apply them first.
# The answers to that question: open the review of the changes, or replace the results and lose them.
workspace-replace-results-review = Review changes
workspace-replace-results-discard = Discard changes
# The detail of that question, and the answer that loses the changes, when closing the window.
workspace-staged-close-window-detail = Closing the window discards these changes. To keep them, review and apply them first.
workspace-staged-close-window = Close without applying
# The same, when quitting. The changes may be in several windows.
workspace-staged-quit-detail = Quitting discards these changes. To keep them, review and apply them first.
workspace-staged-quit = Quit without applying

# The heading of the empty editor area, shown when no tab is open.
# Variables:
#   $app (String) - the product name, "Sextant". Never translate or hardcode it.
workspace-empty-title = Welcome to { $app }. Connect to a database to get started.
# Button that starts creating a database connection. Shown in the sidebar and the empty editor.
workspace-new-connection = New connection
# Button that opens the command palette, which lists every action.
workspace-command-palette = Command palette
# Button that starts the product tour, shown until the tour was finished or skipped once.
workspace-take-tour = Take the tour
# Shortcut hints in the empty editor area, each followed by its key combination.
workspace-shortcut-next-area = Move between areas
workspace-shortcut-toggle-sidebar = Show or hide the sidebar
workspace-shortcut-toggle-results = Show or hide the results
workspace-shortcut-toggle-editor = Show or hide the editor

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

## Editing rows in the results grid

# Shown in a new row's cell that has no value: the database fills in the column's default.
results-cell-default = DEFAULT
# What assistive technology reads for cells with staged changes.
# Variables:
#   $value (String) - the text the cell shows.
results-cell-label-changed = { $value }, changed
results-cell-label-new = { $value }, new row
results-cell-label-deleted = { $value }, row to be deleted
# A badge in the results header when the result can't be edited; its accessible label is the reason.
results-read-only = Read-only
# How many changes are staged, in the results header.
# Variables:
#   $changes (Number) - how many rows have changes.
results-changes = { $changes ->
    [one] 1 change
   *[other] { $changes } changes
}
results-review = Review changes
results-discard = Discard
# Why a result can't be edited.
results-edit-no-connection = These results were not run on a connection that can save changes.
results-edit-checking = Checking whether these results can be edited…
results-edit-read-only-connection = The connection is read-only.
# Variables:
#   $reason (String) - why the table's description could not be loaded.
results-edit-load-failed = The table could not be looked up: { $reason }
results-edit-no-table = No column of these results comes straight from a table.
results-edit-several-tables = These results come from more than one table.
results-edit-table-gone = The table these results come from no longer exists.
# Variables:
#   $table (String) - the relation, as schema.name.
#   $kind (String) - what it is: view, materialized-view, foreign-table or other.
results-edit-not-a-table = { $table } is { $kind ->
    [view] a view
    [materialized-view] a materialized view
    [foreign-table] a foreign table
   *[other] not a table
}; only tables can be edited.
# Variables:
#   $table (String) - the table, as schema.name.
results-edit-no-key = { $table } has no primary key or unique key on NOT NULL columns, so its rows can't be told apart.
# Variables:
#   $table (String) - the table, as schema.name.
#   $columns (String) - the key's columns, separated by commas.
results-edit-key-not-shown = To edit { $table }, select its key columns too: { $columns }.
# A notification when an edit command is used on results that can't be edited.
# Variables:
#   $reason (String) - why, one of the messages above.
results-edit-unavailable = Can't edit: { $reason }
results-edit-cell-read-only = This column can't be edited: it is computed, generated or shown twice.
results-edit-row-deleted = This row is marked for deletion. Discard its change to edit it.
# The review of staged changes.
# Variables:
#   $table (String) - the table, as schema.name.
results-review-title = Review changes to { $table }
# Variables:
#   $updated (Number), $inserted (Number), $deleted (Number) - how many rows of each.
results-review-summary = { $updated ->
    [one] 1 row updated
   *[other] { $updated } rows updated
}, { $inserted ->
    [one] 1 row inserted
   *[other] { $inserted } rows inserted
}, { $deleted ->
    [one] 1 row deleted
   *[other] { $deleted } rows deleted
}
results-review-commits = The changes run in one transaction, which commits if every statement succeeds and rolls back entirely if one fails.
results-review-manual-commit = Auto-commit is off: the changes run in a transaction that stays open until you commit or roll back. If one fails, none is kept.
results-review-in-transaction = A transaction is open: the changes join it under a savepoint, and stay uncommitted until you commit. If one fails, the savepoint is rolled back.
# Variables:
#   $name (String) - the connection's name.
results-review-production = { $name } is a production connection.
# Variables:
#   $name (String) - the connection's name.
#   $deleted (Number) - how many rows will be deleted.
results-review-production-deletes = { $name } is a production connection, and { $deleted ->
    [one] 1 row
   *[other] { $deleted } rows
} will be deleted.
results-review-apply = Apply
# A comment above each statement of the review, naming the row as the grid numbers it.
# Variables:
#   $row (Number) - the row's number.
results-review-row = Row { $row }
results-review-new-row = New row { $row }
results-review-nothing = There are no changes to apply.
results-status-applying = Applying changes…
# Variables:
#   $changes (Number) - how many statements ran.
results-applied = { $changes ->
    [one] 1 change saved.
   *[other] { $changes } changes saved.
}
results-applied-uncommitted = { $changes ->
    [one] 1 change applied; commit the transaction to keep it.
   *[other] { $changes } changes applied; commit the transaction to keep them.
}
results-apply-busy = Wait for the query to finish, or cancel it, before applying changes.
results-apply-closed = The connection is not open.
results-apply-failed-transaction = The transaction has failed; roll it back before applying changes.
results-apply-row-not-found = The row no longer exists, or its key changed.
# Variables:
#   $row (Number) - the number of the row whose change failed.
#   $message (String) - why, usually PostgreSQL's own message.
results-apply-failed-row = Row { $row } failed, nothing was saved: { $message }
# Variables:
#   $message (String) - why, usually PostgreSQL's own message.
results-apply-failed = The changes were not saved: { $message }
# A duration below a second.
# Variables:
#   $ms (Number) - milliseconds.
results-duration-ms = { $ms } ms
# A duration of a second or more.
# Variables:
#   $seconds (String) - seconds with one decimal, such as "1.5".
results-duration-s = { $seconds } s

# The title of the value dialog, which shows one value in full and edits it where the cell can be
# edited.
# Variables:
#   $column (String) - the column's name.
#   $type (String) - the column's type, such as "jsonb".
results-viewer-title = { $column } ({ $type })
# Shown in the value dialog for a NULL value that can't be edited.
results-viewer-null = NULL: no value
# Shown in the value dialog under the empty text of a NULL value that can be edited.
results-viewer-null-editable = The value is NULL. Text you type replaces it.
# Shown in the value dialog under a value too long to show whole.
# Variables:
#   $chars (Number) - how many characters are shown.
results-viewer-truncated = Showing the first { $chars } characters. Copy value copies all of it.
# Shown in the value dialog under a value it can't edit because it was cut.
results-viewer-too-long = This value is too long to edit here: saving it would drop the rest.
# Button in the value dialog that copies the whole value.
results-viewer-copy = Copy value
# Shown in the value dialog under a value that can be edited.
results-viewer-hint = The text is saved exactly as written. To store NULL, use “Set the value to NULL” instead.
# Button in the value dialog that stages the edited value.
results-viewer-save = Save

## Picking the value of an enum cell from its type's labels.

# Placeholder of the search field of the enum picker, which lists the labels of a cell's enum type.
results-enum-picker-placeholder = Filter labels…
# Accessible name of the list of labels in the enum picker.
# Variables:
#   $column (String) - the column's name.
results-enum-picker-label = Labels for { $column }
# Shown in the enum picker when no label has what was typed.
results-enum-picker-empty = No matching labels

## Exporting results to a file.

# Title of the export dialog.
results-export-title = Export results
# Label of the choice of file format.
results-export-format = Format
results-export-format-csv = CSV
results-export-format-json = JSON
results-export-format-insert = SQL INSERT
# Label of the choice of CSV field delimiter, and the delimiters.
results-export-delimiter = Delimiter
results-export-delimiter-comma = Comma
results-export-delimiter-semicolon = Semicolon
results-export-delimiter-tab = Tab
results-export-delimiter-pipe = Pipe
# Switch: whether the CSV file starts with a line of column names.
results-export-header = Column names in the first line
# Label of the choice of JSON layout, and the layouts.
results-export-json-style = Layout
results-export-json-array = One array
results-export-json-lines = JSON Lines, one row per line
# Field: the table the SQL INSERT statements insert into.
results-export-table = Table
# Field: the most rows one INSERT statement inserts.
results-export-batch = Rows per INSERT
# Label of the choice of rows, shown when not every row was fetched.
results-export-rows = Rows
# The rows fetched into the grid.
# Variables:
#   $rows (Number) - how many.
results-export-rows-fetched = { $rows ->
    [one] The row fetched
   *[other] The { $rows } rows fetched
}
# The rows the grid shows through its filter.
# Variables:
#   $rows (Number) - how many.
results-export-rows-shown = { $rows ->
    [one] The row shown
   *[other] The { $rows } rows shown
}
# Every row of the query, which runs again for the export.
results-export-rows-all = All rows (runs the query again)
# Note when the statement may change data, so only the fetched rows can be exported.
results-export-rows-no-rerun = This statement may change data, so it doesn't run again: only the fetched rows are exported.
# Label of the file to export to.
results-export-file = File
# Button that opens the system's save dialog to choose the file.
results-export-browse = Browse…
# The file name an export suggests when the result doesn't come from one table.
results-export-file-name = results
# Buttons of the export dialog.
results-export-cancel = Cancel
results-export-start = Export
# Problems that keep the export from starting.
results-export-problem-file = Choose the file to export to.
results-export-problem-table = Enter the table the INSERT statements insert into.
# Variables:
#   $max (Number) - the most rows an INSERT statement may hold.
results-export-problem-batch = Enter the rows per INSERT, a number from 1 to { $max }.
# Shown when the system's save dialog could not open.
# Variables:
#   $reason (String) - the system's reason.
results-export-browse-failed = The save dialog could not open: { $reason }
# Shown when "export" is chosen while an export runs.
results-export-busy = An export is already running. Wait for it, or cancel it first.
# Shown when "export" is chosen and no result is shown.
results-export-nothing = There are no results to export. Run a query first.
# The progress of an export of the rows fetched, in the results header.
# Variables:
#   $rows (Number) - rows written so far.
#   $total (Number) - rows to write.
results-export-progress-of = Exporting… { $rows } of { $total } rows
# The progress of an export of all rows of a query, in the results header.
# Variables:
#   $rows (Number) - rows written so far.
results-export-progress = { $rows ->
    [one] Exporting… 1 row
   *[other] Exporting… { $rows } rows
}
# The results header after the export was canceled, until it stops.
results-export-canceling = Canceling the export…
# Button in the results header that cancels the running export.
results-export-stop = Cancel export
# Notification when an export is done.
# Variables:
#   $rows (Number) - rows written.
#   $file (String) - the file's name.
results-export-done = { $rows ->
    [one] Exported 1 row to { $file }.
   *[other] Exported { $rows } rows to { $file }.
}
# Button of that notification: shows the file in the system's file manager.
results-export-show-in-folder = Show in folder
# Notification when an export was canceled.
results-export-canceled = Export canceled. The partly written file was removed.
# Notification when an export failed.
# Variables:
#   $reason (String) - why, such as the system's or the server's message.
results-export-failed = Export failed: { $reason }
# Why an export failed: the statement returned no rows to write.
results-export-no-result = the statement returned no rows to export.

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
# Hides the SQL editor area and its tabs so the results get the whole height, or shows it again.
command-toggle-editor = Show or hide the editor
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
command-open-connection = Open connection
command-edit-connection = Edit connection
# Saves a copy of the selected connection, with its password.
command-duplicate-connection = Duplicate connection
command-delete-connection = Delete connection
# Creates a folder in the connection list, after asking for its name.
command-new-folder = New folder
# Renames the selected folder in the connection list, or the folder of the selected connection.
command-rename-folder = Rename folder
# Deletes the selected folder, or the folder of the selected connection. Its connections are kept.
command-delete-folder = Delete folder
# Opens a picker that moves the selected connection into a folder or out of it.
command-move-to-folder = Move connection to folder…
# The arrow keys in the connection list: open or close the selected folder.
command-expand-folder = Expand folder
command-collapse-folder = Collapse folder
# In the connection form: saves the connection and closes the form.
command-save-connection = Save connection
# In the connection form: saves the connection, closes the form and opens the connection.
command-save-and-connect = Save and connect
# In the connection form: tries to connect with the settings in the form, without saving them.
command-test-connection = Test connection
# Closes the connection of the active tab.
command-disconnect = Disconnect
# Closes the connection of the active tab and opens it again, with its saved settings.
command-reconnect = Reconnect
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
# Schema browser: moves the selection in the tree of schemas and objects.
command-schema-select-next = Schema browser: select next item
command-schema-select-previous = Schema browser: select previous item
command-schema-select-first = Schema browser: select first item
command-schema-select-last = Schema browser: select last item
command-schema-select-page-down = Schema browser: select one page down
command-schema-select-page-up = Schema browser: select one page up
# Schema browser: opens the selected schema or folder, or moves into it when it is open.
command-schema-expand = Schema browser: expand
# Schema browser: closes the selected schema or folder, or moves to the one containing it.
command-schema-collapse = Schema browser: collapse
# Schema browser: opens a table's data, opens or closes a folder, or loads more objects.
command-schema-activate = Schema browser: open selected item
# Schema browser: shows the first rows of the selected table or view.
command-schema-open-data = Schema browser: open data
# Schema browser: copies the selected object's name, quoted for SQL where needed.
command-schema-copy-name = Schema browser: copy name
# Schema browser: copies the selected object's name with its schema, such as "public.orders".
command-schema-copy-qualified-name = Schema browser: copy qualified name
# Schema browser: copies the SQL that creates the selected object.
command-schema-copy-ddl = Schema browser: copy DDL
# Schema browser: loads the selected item again from the database.
command-schema-refresh = Schema browser: refresh
# Schema browser: removes the text typed to filter the tree.
command-schema-clear-filter = Schema browser: clear filter
# Schema browser: deletes the last character typed to filter the tree.
command-schema-delete-filter-character = Schema browser: delete last filter character
# Schema browser: moves the keyboard focus to the details of the selected object.
command-schema-focus-details = Schema browser: focus details
# Schema browser: moves the keyboard focus from the details back to the tree.
command-schema-focus-tree = Schema browser: focus tree
command-schema-scroll-details-down = Schema browser: scroll details down
command-schema-scroll-details-up = Schema browser: scroll details up
# Finds a table, view or other database object by name in every open connection, and shows it.
command-go-to-object = Go to object
# Shows the server's databases in the schema browser of the active tab's connection, to open one.
command-show-databases = Show databases

# Commits the open transaction of the active tab's connection.
command-commit = Commit
# Rolls back the open transaction of the active tab's connection: its changes are undone.
command-rollback = Roll back
# Turns auto-commit on or off for the active tab's connection. With auto-commit on, each
# statement is saved as soon as it runs; with it off, changes wait for Commit.
command-toggle-auto-commit = Turn auto-commit on or off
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
command-results-edit-cell = Results: edit the value
# Edits the value in the value dialog, for long values or values on several lines.
command-results-edit-cell-in-editor = Results: edit the value in an editor
command-results-set-null = Results: set the value to NULL
command-results-add-row = Results: add a row
command-results-delete-rows = Results: delete the selected rows
command-results-discard-row-changes = Results: discard the changes of the selected rows
command-results-discard-all-changes = Results: discard all changes
# Shows the SQL of the staged changes, to apply them.
command-results-review-changes = Results: review and apply changes
# Opens the dialog that exports the result shown to a CSV, JSON or SQL file.
command-results-export = Results: export…
# Cancels the export that runs, and removes its partly written file.
command-results-cancel-export = Results: cancel the export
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
# Opens the autocomplete list at the cursor, without typing anything.
command-show-completions = Show suggestions
# Loads the schema that autocomplete suggests tables, columns and functions from again, after
# the database changed.
command-refresh-completions = Refresh schema
# Runs the selected SQL, or the statement the cursor is on when nothing is selected.
command-run-statement = Run statement
# Runs every statement of the editor's script, one after another.
command-run-script = Run script
# Stops the running query on the server.
command-cancel-run = Cancel query
# Moves the cursor to where the last run's error is in the script.
command-go-to-error = Go to error
# Hides the last run's error.
command-dismiss-error = Dismiss error
# Opens a list of saved connections to choose the one the editor runs its SQL on.
command-choose-connection = Choose connection
# Starts the product tour, which shows the main areas of the window and their shortcuts.
command-start-product-tour = Start product tour
# Goes to the next step of the product tour, or finishes it on the last step.
command-next-tour-step = Product tour: next step
# Goes back to the previous step of the product tour.
command-previous-tour-step = Product tour: previous step
# Ends the product tour before its last step.
command-end-product-tour = Product tour: skip the rest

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
# In the editor's status line when no connection is chosen for it.
sql-editor-no-connection = No connection

## Connection picker: chooses the connection a SQL editor runs on

# Placeholder of the picker's search field.
connection-picker-placeholder = Choose a connection…
# Accessible name of the picker's search field.
connection-picker-label = Connection for this editor
# Shown when there is no saved connection to choose.
connection-picker-empty = No saved connections. Create one first.

## Running SQL from the editor: the status line under the text and the inline error

# Variables:
#   $name (String) - the connection's name.
run-status-connecting = Connecting to { $name }…
# A run started but waits for the session, which is busy.
# Variables:
#   $elapsed (String) - how long it has waited, such as "1.2 s".
run-status-waiting = Waiting for the session… { $elapsed }
# Variables:
#   $statement (Number) - the running statement, counted from 1.
#   $total (Number) - how many statements run.
#   $rows (Number) - rows the statement returned so far.
#   $elapsed (String) - how long the run has taken so far, such as "1.2 s".
run-status-running = { $total ->
    [one] Running
   *[other] Running statement { $statement } of { $total }
}{ $rows ->
    [0] {""}
    [one] {" "}· 1 row so far
   *[other] {" "}· { $rows } rows so far
} · { $elapsed }
# The cancel request was sent; the server is stopping the statement.
# Variables:
#   $elapsed (String) - how long the run has taken so far.
run-status-canceling = Canceling… { $elapsed }
# The statement returned rows.
# Variables:
#   $rows (Number) - how many rows it returned.
#   $elapsed (String) - how long it took, such as "35 ms".
#   $at (String) - the time of day it finished, such as "14:03:12".
run-status-rows = { $rows ->
    [one] 1 row
   *[other] { $rows } rows
} in { $elapsed } · at { $at }
# The statement changed rows or did something else, such as creating a table.
# Variables:
#   $rows (Number) - how many rows it inserted, updated, deleted or copied; 0 for others.
#   $elapsed (String) - how long it took.
#   $at (String) - the time of day it finished.
run-status-affected = { $rows ->
    [0] Done
    [one] 1 row affected
   *[other] { $rows } rows affected
} in { $elapsed } · at { $at }
# Variables:
#   $total (Number) - how many statements ran.
#   $elapsed (String) - how long they took together.
#   $at (String) - the time of day the last one finished.
run-status-script-done = { $total } statements done in { $elapsed } · at { $at }
# The script ended without running a statement.
# Variables:
#   $at (String) - the time of day it ended.
run-status-nothing = Nothing ran · at { $at }
# Variables:
#   $statement (Number) - the statement that failed, counted from 1.
#   $total (Number) - how many statements the script had.
#   $elapsed (String) - how long the run took.
#   $at (String) - the time of day it failed.
run-status-failed = { $total ->
    [one] Failed
   *[other] Statement { $statement } of { $total } failed
} after { $elapsed } · at { $at }
# Variables:
#   $elapsed (String) - how long the run took until it stopped.
#   $at (String) - the time of day it stopped.
run-status-canceled = Canceled after { $elapsed } · at { $at }
# The run stopped because the connection broke.
# Variables:
#   $reason (String) - why, such as "The connection to the server was lost."
#   $at (String) - the time of day it stopped.
run-status-interrupted = Stopped: { $reason } · at { $at }
# Variables:
#   $ms (Number) - milliseconds.
run-duration-ms = { $ms } ms
# Variables:
#   $seconds (String) - seconds with one decimal, such as "1.2".
run-duration-s = { $seconds } s
# Variables:
#   $minutes (Number) - whole minutes.
#   $seconds (Number) - the seconds after them.
run-duration-min = { $minutes } min { $seconds } s
run-notice-no-connection = Choose a connection for this editor first.
run-notice-no-statement = The cursor isn't on a statement. Put it on one, or select what to run.
run-notice-nothing-to-run = There is no statement to run, only comments or blank lines.
run-notice-already-running = A query is still running. Cancel it first with Escape.
run-notice-connection-missing = This editor's connection was deleted. Choose another one.
run-notice-declined = Nothing ran: you chose not to run the destructive statements.
run-notice-refused = Nothing ran: this connection is read-only.
run-notice-changes-kept = Nothing ran: the results have changes that were not applied. Apply or discard them first.
# Variables:
#   $name (String) - the connection's name.
run-connection-lost = The connection to { $name } was lost.
run-error-canceled = The query was canceled.
run-error-connection-lost = The connection to the server was lost.
run-error-runtime-stopped = Sextant is shutting down.
# Variables:
#   $detail (String) - what the server sent, untranslated.
run-error-protocol = The server sent an unexpected response: { $detail }
run-error-other = The query failed.
# The first line of an error from the server.
# Variables:
#   $severity (String) - the server's severity, such as ERROR, untranslated.
#   $code (String) - the SQLSTATE code, such as 42703.
#   $message (String) - the server's message, untranslated.
run-error-headline = { $severity } { $code }: { $message }
# Labels of the further lines of an error from the server.
run-error-detail = Detail
run-error-hint = Hint
# Where the error happened, such as a line of a function.
run-error-context = Where
# Variables:
#   $statement (Number) - the statement that failed, counted from 1.
#   $total (Number) - how many statements the run had.
#   $line (Number) - the error's line in the script, counted from 1.
#   $column (Number) - its column, counted from 1.
run-error-place = { $total ->
    [one] Line { $line }, column { $column }
   *[other] Statement { $statement } of { $total }, line { $line }, column { $column }
}
# Variables:
#   $statement (Number) - the statement that failed, counted from 1.
#   $total (Number) - how many statements the run had.
run-error-statement = { $total ->
    [one] In the statement that ran
   *[other] In statement { $statement } of { $total }
}
# The failed statement was edited or deleted since it ran, so its error isn't marked.
# Variables:
#   $place (String) - where the error was, such as "Line 3, column 8".
run-error-changed = { $place }, before the script was edited

## Autocomplete: what each suggestion is, shown next to its name in the list

completion-kind-keyword = keyword
completion-kind-schema = schema
completion-kind-table = table
completion-kind-foreign-table = foreign table
completion-kind-view = view
completion-kind-materialized-view = materialized view
# A query named in the statement's WITH clause (a common table expression).
completion-kind-cte = WITH query
# A table's alias, or a table's name, to qualify a column with: "o" in "FROM orders o".
completion-kind-alias = alias
completion-kind-column = column
completion-kind-function = function
completion-kind-aggregate = aggregate
completion-kind-window-function = window function
completion-kind-procedure = procedure

## Status bar: the line at the bottom of the window that shows the active tab's connection

# Shown when the active tab has no connection, or no tab is open.
workspace-status-no-connection = No connection
# The connection is open and encrypted.
workspace-status-connected = Connected
# The connection is open but not encrypted: everything travels in plain text.
workspace-status-unencrypted = Connected, not encrypted

## Connections: the list in the sidebar, the connection form, and opened connections.
## Variables named $host, $port, $database and $user hold a connection's settings as the user
## entered them; $name holds a connection's name. Never translate those values.

# The environments a connection can be tagged with, as shown in the form and read aloud.
connection-environment-development = Development
connection-environment-staging = Staging
connection-environment-production = Production
# The choice for a connection without an environment.
connection-environment-none = None
# The colors a connection can be given, as offered in the form and read aloud wherever the color
# marks the connection.
connection-color-blue = Blue
connection-color-teal = Teal
connection-color-green = Green
connection-color-amber = Amber
connection-color-orange = Orange
connection-color-red = Red
connection-color-violet = Violet
connection-color-cyan = Cyan
# The color choice that gives a connection no color of its own, so its environment's color marks it.
connection-color-environment = Environment color
# The short tags shown next to a connection's name. Keep them short and in capitals if your
# language has them.
connection-tag-development = DEV
connection-tag-staging = STAGING
connection-tag-production = PROD
# Shown next to the name of a connection marked read-only.
connection-tag-read-only = READ-ONLY
# Shown next to the name of a connection that asks before destructive statements without being
# tagged production.
connection-tag-protected = PROTECTED

# Whether a connection is open, shown next to it in the list and in the status bar.
connection-state-connecting = Connecting…
connection-state-open = Connected
connection-state-failed = Not connected: the last attempt failed

# Placeholder of the search field at the top of the connection list.
connection-list-search = Search connections
# Shown in the connection list when no connection matches the search.
connection-list-no-match = No matching connections
# The name of a copy of a connection.
connection-copy-name = { $name } (copy)
# The name of a saved connection opened on another database of its server, from the schema
# browser: on its tab and wherever the connection is named. $name is the saved connection's
# name, $database the database's.
connection-on-database = { $name } · { $database }

# Folders in the connection list. A folder shows its name and how many connections it holds.
# Variables:
#   $count (Number) - how many connections the folder shows.
connection-folder-count = { $count ->
    [one] 1 connection
   *[other] { $count } connections
}
# The state of a folder, read out by assistive technology.
connection-folder-expanded = expanded
connection-folder-collapsed = collapsed
# What assistive technology reads for a folder in the list.
# Variables:
#   $name (String) - the folder's name.
#   $connections (String) - connection-folder-count.
#   $state (String) - connection-folder-expanded or connection-folder-collapsed.
connection-folder-label = { $name }, folder, { $connections }, { $state }
# Connections that are in no folder are at the top level of the list.
connection-folder-top-level = Top level
# The dialog that names a new folder, or renames one.
connection-folder-new-title = New folder
# Variables:
#   $name (String) - the folder's current name.
connection-folder-rename-title = Rename "{ $name }"
connection-folder-name = Name
connection-folder-name-placeholder = Folder name
connection-folder-save = Save
connection-folder-name-missing = Enter a name for the folder.
connection-folder-name-invalid = A folder name can't contain line breaks or tabs.
# Variables:
#   $name (String) - the name of the folder that exists.
connection-folder-exists = A folder named "{ $name }" already exists.
# The picker that moves a connection into a folder.
connection-folder-picker-placeholder = Move to folder…
connection-folder-picker-label = Folders
connection-folder-picker-empty = No matching folders
# The last choice of the picker: asks for the new folder's name.
connection-folder-new-choice = New folder…
# The last choice of the picker when what was typed names no folder: creates it at once.
# Variables:
#   $name (String) - what was typed.
connection-folder-new-named = New folder "{ $name }"
# Shown once a folder is deleted. Deleting a folder never deletes connections.
# Variables:
#   $name (String) - the deleted folder's name.
#   $count (Number) - how many connections moved to the top level.
connection-folder-deleted = { $count ->
    [0] Deleted the folder "{ $name }".
    [one] Deleted the folder "{ $name }". Its connection moved to the top level.
   *[other] Deleted the folder "{ $name }". Its { $count } connections moved to the top level.
}

# The confirmation before deleting a connection.
connection-delete-title = Delete "{ $name }"?
connection-delete-description = Its settings and its saved password are removed. This can't be undone.
# The same, when the connection is open: it is closed first.
connection-delete-open-description = The connection is open and will be closed. Its settings and its saved password are removed. This can't be undone.
connection-delete-confirm = Delete
connection-cancel = Cancel

# The titles of the connection form.
connection-new-title = New connection
connection-edit-title = Edit connection

# The field at the top of the form that fills in the other fields from a connection URI.
connection-uri-label = Connection URI
connection-uri-placeholder = Paste a URI such as postgresql://user@host:5432/database
# Shown under that field after the fields were filled in from it.
connection-uri-filled = Filled in from the URI.
connection-uri-filled-password = Filled in from the URI, including the password.
# Shown under that field when what was pasted can't be read.
connection-uri-invalid = This is not a connection URI or keyword=value string that can be read.
connection-uri-multiple-hosts = Connections to several hosts are not supported. Paste a URI with one host.
# $port is the port as written in the URI.
connection-uri-invalid-port = "{ $port }" is not a valid port.
connection-uri-invalid-sslmode = The sslmode is not one of disable, allow, prefer, require, verify-ca or verify-full.

# The labels of the form's fields.
connection-field-name = Name
connection-field-folder = Folder
connection-field-host = Host
connection-field-port = Port
connection-field-database = Database
connection-field-user = User
connection-field-password = Password
connection-field-root-cert = Root certificate
connection-field-client-cert = Client certificate
connection-field-client-key = Client key
connection-field-crl = Revocation list
connection-field-options = Other parameters
# The label of the TLS mode choice. The choices are libpq's sslmode values and stay untranslated.
connection-field-sslmode = TLS (sslmode)
connection-field-environment = Environment
# The label of the color choice: the color that marks the connection in the list, on its tab and in
# the status bar.
connection-field-color = Color
connection-field-read-only = Read-only
# The switch that makes a connection ask before destructive statements run.
connection-field-protected = Protected
connection-field-save-password = Save password in the system keychain
# The switch that turns the query history on or off for one connection.
connection-field-keep-history = Keep query history
# The tooltip of that switch.
connection-field-keep-history-tooltip = Record the statements you run on this connection in the query history, on this computer only. Turn it off for connections whose queries shouldn't be kept, such as production.
# Placeholders of the form's fields.
connection-field-name-placeholder = Named after the server if left empty
connection-field-folder-placeholder = Top level
connection-field-host-placeholder = Host name, IP address or socket directory
connection-field-database-placeholder = Same as the user if left empty
connection-field-user-placeholder = Your system user name if left empty
connection-field-password-placeholder = Leave empty if the server needs none
connection-field-file-placeholder = Path to a file
connection-field-options-placeholder = keyword=value pairs, such as application_name=reports
# The button that shows or hides the certificate files and other parameters.
connection-advanced = Advanced

# Shown in the form when the Production environment is chosen.
connection-production-warning = Production: this connection will be marked in red everywhere it appears.

# Shown under the switches: what the Protected switch means for the connection. DROP,
# TRUNCATE, UPDATE, DELETE and WHERE are SQL and stay untranslated.
connection-protection-production = Production connections are protected: you are asked before DROP, TRUNCATE, and UPDATE or DELETE without WHERE run. Turn Protected off to run them without asking.
connection-protection-marked = Protected: you are asked before DROP, TRUNCATE, and UPDATE or DELETE without WHERE run on this connection.
connection-protection-off = Turn Protected on to be asked before DROP, TRUNCATE, and UPDATE or DELETE without WHERE run. Production connections are protected unless you turn it off.
connection-protection-production-off = Not protected: DROP, TRUNCATE, and UPDATE or DELETE without WHERE run on this production connection without asking.

# Problems with a field, shown under it.
connection-problem-required = Required.
connection-problem-port = Enter a port from 1 to 65535.
connection-problem-options = Write parameters as keyword=value pairs separated by spaces. Quote values with spaces: options='-c search_path=app'.
# $option is the name of a libpq parameter, such as "password".
connection-problem-secret-option = "{ $option }" holds a secret: use the password field instead.
connection-problem-field-option = "{ $option }" has its own field in the form: set it there.

# The form's buttons.
connection-test = Test connection
# The test button while a test runs.
connection-test-cancel = Cancel test
connection-save = Save
connection-save-and-connect = Save and connect
connection-connect = Connect
connection-reconnect = Reconnect
# Opens the connection again, so it uses the settings that were just saved.
connection-reconnect-now = Reconnect now

# Shown while a test connects.
connection-test-running = Connecting to { $host }:{ $port }…
# Shown when a test connected. $version is the server's version, such as "17.2".
connection-test-passed = Connected to PostgreSQL { $version }.

# How a connection is encrypted.
connection-encryption-none = Not encrypted: everything, including the password, travels in plain text.
connection-encryption-unverified = Encrypted, but the server's certificate is not checked.
connection-encryption-ca = Encrypted. The server's certificate is signed by a trusted authority.
connection-encryption-full = Encrypted. The server's certificate is trusted and matches the host name.

# Why a connection failed: a short title, then what to do about it.
connection-problem-invalid-settings = The connection settings can't be used
connection-fix-invalid-settings = Check the certificate files and other parameters under Advanced.
connection-problem-password-required = The server asks for a password
connection-fix-password-required = Enter the password of { $user }.
connection-problem-wrong-password = Wrong user name or password
connection-fix-wrong-password = Check the user name "{ $user }" and the password. The server doesn't say which of the two is wrong.
connection-problem-login-rejected = The server doesn't accept this login
connection-fix-login-rejected = The role "{ $user }" may not exist or may not log in, or the server's pg_hba.conf doesn't allow it to connect to "{ $database }" from this computer. Ask the server's administrator.
connection-problem-unknown-host = The host "{ $host }" can't be found
connection-fix-unknown-host = Check the host name for typos, and that this computer is on the network the server is on (VPN, DNS).
connection-problem-connection-refused = Nothing accepts connections at { $host }:{ $port }
connection-fix-connection-refused = Check the port, and that the PostgreSQL server is running and listens on this address (listen_addresses).
connection-problem-unreachable = The host "{ $host }" can't be reached
connection-fix-unreachable = Check your network connection, VPN and firewall.
connection-problem-timeout = The server didn't answer in time
connection-fix-timeout = A firewall may block { $host }:{ $port }, or the server is overloaded. Check the host and port. To wait longer, set connect_timeout under Advanced.
connection-problem-tls-not-supported = The server doesn't support encrypted connections
# $sslmode is the chosen sslmode, such as "require".
connection-fix-tls-not-supported = The TLS mode "{ $sslmode }" requires encryption. Turn on TLS on the server, or choose "prefer" or "disable" if the network is trusted.
connection-problem-tls-certificate = The server's certificate was rejected
connection-fix-tls-certificate = Check the root certificate under Advanced. Choose "require" to encrypt without checking the certificate.
connection-problem-tls-file = A certificate or key file can't be used
connection-fix-tls-file = Check the certificate and key files under Advanced.
connection-problem-tls-handshake = The encrypted connection couldn't be set up
connection-fix-tls-handshake = The server and this app may have no TLS version or cipher in common. Check the server's TLS settings.
# Channel binding ties the password login to the encrypted connection, so it can't be relayed.
connection-problem-channel-binding = The login couldn't be bound to the encrypted connection
connection-fix-channel-binding = The connection requires channel binding (channel_binding=require under Advanced). It needs an encrypted connection and a server that logs in with SCRAM-SHA-256. Check the TLS mode and the server's password settings, or remove channel_binding=require.
connection-problem-unknown-database = The database "{ $database }" doesn't exist
connection-fix-unknown-database = Check the database name. Leave it empty to use the database named after the user.
connection-problem-too-many-connections = The server has no free connections
connection-fix-too-many-connections = Close connections you don't need, or ask the administrator to raise max_connections.
connection-problem-server-unavailable = The server isn't accepting connections right now
connection-fix-server-unavailable = It is starting up, shutting down or recovering. Try again in a moment.
connection-problem-server-refused = The server refused the connection
connection-fix-server-refused = See the server's message below.
connection-problem-protocol = The server answered in an unexpected way
connection-fix-protocol = Check that { $host }:{ $port } is a PostgreSQL server.
connection-problem-canceled = The connection attempt was canceled
connection-problem-runtime-stopped = Connections can't be opened right now
connection-fix-runtime-stopped = Restart the app and try again.

# What the server said about a failed connection. $message, $detail and $hint come from the
# server, in the server's language.
connection-server-message = Server: { $message }
connection-server-detail = Detail: { $detail }
connection-server-hint = Hint: { $hint }
# $detail describes the error technically, in English.
connection-error-detail = Details: { $detail }

# Problems with the file connections are saved in. $detail describes the error.
connection-store-unavailable = Connections can't be saved: there is no configuration directory.
connection-store-failed = The connections could not be saved or read: { $detail }

# The password prompt, shown when the server asks for a password and none is saved.
connection-password-title = Password
connection-password-message = Enter the password of { $user } for "{ $name }".
connection-password-saved = The password will be saved in the system keychain.
connection-password-session = The password will be kept until you quit.

# The band across the top of a production connection's tab.
connection-production-banner = { $name }: production
# The status of a connection in its tab. $version is the server's version, such as "17.2".
connection-tab-connected = Connected to PostgreSQL { $version }.
connection-tab-closed = Not connected.
# $reason says why, such as "the server closed the connection".
connection-tab-lost = The connection was lost: { $reason }.
# Shown on the tab of an open connection whose saved settings changed after it was opened.
connection-outdated = The settings were changed. This connection still uses the ones it was opened with until it reconnects.
# Shown after saving changes to a connection that is open.
connection-outdated-title = "{ $name }" still uses its previous settings
connection-outdated-message = The new settings apply when it reconnects.
connection-lost-terminated = the server ended the session ({ $message })
connection-lost-network = a network error ({ $detail })
connection-lost-closed = the server closed the connection
connection-lost-other = the connection ended unexpectedly

## Command palette

# Placeholder of the search field at the top of the command palette.
palette-placeholder = Type a command
# Accessible name of the command palette's search field.
palette-label = Search commands
# Shown in the command palette when no command matches what was typed.
palette-no-match = No matching commands
# The comment at the top of the state file, where the app keeps what it remembers between runs,
# such as the commands recently run from the command palette. The file is rewritten by the app.
# Variables:
#   $app (String) - the product name, "Sextant". Never translate or hardcode it.
state-file-header =
    What { $app } remembers between runs, such as the commands you ran recently from the command
    palette. { $app } rewrites this file as you use it, so changes made here may be lost.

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
setting-fetch-size-keywords = rows batch page query grid
setting-fetch-limit = Result fetch limit
setting-fetch-limit-description = How many rows a result holds before fetching pauses. "Fetch more" then fetches as many again. A higher limit keeps more rows in memory.
setting-fetch-limit-keywords = rows maximum max cap pause more memory query grid
setting-confirm-destructive = Confirm destructive statements
setting-confirm-destructive-description = On protected connections, ask before running DROP, TRUNCATE, or UPDATE or DELETE without WHERE.
setting-confirm-destructive-keywords = safety protect production prod warn drop truncate delete update
setting-history-max-entries = Query history size
setting-history-max-entries-description = The most statements the query history keeps. When it is full, the oldest are removed first.
setting-history-max-entries-keywords = retention limit entries statements queries log keep
setting-history-max-age = Query history age
setting-history-max-age-description = How many days the query history keeps a statement before removing it.
setting-history-max-age-keywords = retention days old expire keep queries log
setting-sidebar-width = Sidebar width
setting-sidebar-width-description = The width of the connections sidebar, in pixels. Saved when you resize it.
setting-sidebar-width-keywords = layout panel pane size connections
setting-results-height = Results panel height
setting-results-height-description = The height of the results panel, in pixels. Saved when you resize it.
setting-results-height-keywords = layout panel pane size grid
setting-assistant-access = AI assistant access
setting-assistant-access-description = Let AI assistants such as Claude Code create, change and delete their own SQL scripts here, through MCP. They can't run SQL, and never see your own scripts, your data or your passwords. While it is off, nothing can connect.
setting-assistant-access-keywords = ai assistant mcp claude agent llm copilot model context protocol scripts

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

## Schema browser: the tree of a connection's schemas and objects, and the details of the
## selected object. Names of schemas, objects, columns and types, SQL, and messages from the
## server come from the database: never translate them.

# Accessible name of the tree of schemas and objects.
schema-tree-label = Schemas
# Folders under each schema, one per kind of object.
schema-kind-tables = Tables
schema-kind-views = Views
schema-kind-materialized-views = Materialized views
schema-kind-sequences = Sequences
schema-kind-functions = Functions
schema-kind-types = Types
# The folder above the schemas that lists the server's databases. Enter on a database opens
# it in a tab of its own.
schema-kind-databases = Databases
# Beside the database the connection is open on, in the list of databases.
schema-database-current = connected
# After a folder's name: how many objects it holds.
schema-folder-count = { $count }
# After a folder's name, when more objects remain to load: how many are loaded so far.
schema-folder-count-more = { $count }+
# A row in the tree while its objects load, and in the details panel while they load.
schema-loading = Loading…
# A row in the tree, and the details panel, when loading failed. $message is the reason.
schema-load-failed = Couldn't load: { $message }. Press Enter to try again.
# The reason loading failed when the connection was lost.
schema-load-connection-lost = the connection was lost
# The last row of a folder when more objects remain. Enter loads the next page.
schema-load-more = Load more
# Shown when the database has no schemas the user can see.
schema-empty = No schemas
# Above the tree while typing filters it. $filter is what was typed.
schema-filter = Filter: { $filter } (Esc clears)
# Shown when no loaded object matches the filter.
schema-filter-no-match = No loaded object contains "{ $filter }". Open its folder first, or use "Go to object".

# What kind of object is shown, above its name in the details and beside it in "Go to object".
schema-object-table = table
schema-object-partitioned-table = partitioned table
schema-object-partition = partition
schema-object-foreign-table = foreign table
schema-object-view = view
schema-object-materialized-view = materialized view
schema-object-sequence = sequence
schema-object-function = function
schema-object-procedure = procedure
schema-object-aggregate = aggregate function
schema-object-window-function = window function
schema-object-base-type = base type
schema-object-composite-type = composite type
schema-object-domain = domain
schema-object-enum = enum
schema-object-range-type = range type
schema-object-pseudo-type = pseudo-type
# Beside a materialized view that holds no data yet (never refreshed).
schema-object-not-populated = not populated

# Accessible name of the panel with the selected object's details.
schema-details-label = Details
# The details panel when nothing is selected.
schema-details-none = Select a table, view or other object to see its details.
schema-details-summary = Summary
schema-details-columns = Columns
# Primary key, foreign keys, unique, check and exclusion constraints.
schema-details-keys = Keys and constraints
schema-details-indexes = Indexes
# The SQL that creates the object.
schema-details-ddl = DDL
schema-column-not-null = not null
# $default is the default value's SQL expression.
schema-column-default = default { $default }
# $expression is the SQL expression a generated column is computed from.
schema-column-generated = generated from { $expression }
schema-column-identity = identity
# Beside a column that is part of the primary key.
schema-column-primary-key = primary key
schema-constraint-primary-key = primary key
schema-constraint-foreign-key = foreign key
schema-constraint-unique = unique
schema-constraint-check = check
schema-constraint-exclusion = exclusion
# A constraint added with NOT VALID, which existing rows may break.
schema-constraint-not-validated = not validated
schema-ddl-unsupported-dependent-type = This type has no DDL of its own: it comes with another object or is built into PostgreSQL.
schema-ddl-not-for-kind = DDL for this kind of object isn't generated yet.
# The planner's estimate of a table's row count.
schema-summary-rows = Estimated rows
schema-summary-rows-value = { NUMBER($rows, maximumFractionDigits: 0) }
schema-summary-arguments = Arguments
schema-summary-returns = Returns
schema-summary-language = Language
schema-summary-values = Values
schema-summary-base-type = Base type
schema-summary-subtype = Subtype
schema-summary-data-type = Data type

## Go to object: finds an object by name in every open connection

# Placeholder of the search field.
go-to-placeholder = Type a table, view or function name
# Accessible name of the search field.
go-to-label = Search database objects
# Shown when no object matches what was typed.
go-to-no-match = No matching objects
# Under the list while objects still load. $count is how many are searchable so far.
go-to-loading = Loading objects… { $count } so far
# Under the list once everything is loaded. $count is how many objects are searchable.
go-to-count = { $count ->
    [one] { $count } object
   *[other] { $count } objects
}

## Transactions: shown in the status bar for the active tab's connection, and the warning before
## an open transaction is closed. $name holds a connection's name; $detail is PostgreSQL's
## message, never translated.

# Each statement is saved as soon as it runs.
transaction-auto-commit = Auto-commit
# Changes wait for Commit.
transaction-manual-commit = Manual commit
# A transaction is open but has not changed anything yet.
transaction-open = transaction open
# A transaction is open and has changed data that is not saved until Commit.
transaction-uncommitted = uncommitted changes
# A statement in the open transaction failed: nothing more runs until it is rolled back.
transaction-failed = transaction failed, roll back
transaction-committing = committing…
transaction-rolling-back = rolling back…
# The buttons next to the transaction state in the status bar.
transaction-commit = Commit
transaction-rollback = Roll back
transaction-commit-failed = The commit failed: { $detail }
transaction-rollback-failed = The rollback failed: { $detail }
# Commit was asked for while the transaction failed: PostgreSQL would only roll it back.
transaction-commit-refused-failed = The transaction failed, so it can't be committed. Roll it back.

# The warning before closing or disconnecting a connection with an open transaction.
transaction-close-title = "{ $name }" has an open transaction
transaction-close-changes-title = "{ $name }" has uncommitted changes
# When its last tab closes. Confirming rolls the transaction back.
transaction-close-tab-description = Closing the last tab rolls the transaction back, and its changes are lost. To keep them, cancel and commit first.
transaction-close-tab-confirm = Roll back and close
# When it is disconnected. Confirming rolls the transaction back.
transaction-disconnect-description = Disconnecting rolls the transaction back, and its changes are lost. To keep them, cancel and commit first.
transaction-disconnect-confirm = Roll back and disconnect
# When it is closed and opened again, such as to use changed settings. Confirming rolls the transaction back.
transaction-reconnect-description = Reconnecting rolls the transaction back, and its changes are lost. To keep them, cancel and commit first.
transaction-reconnect-confirm = Roll back and reconnect
# When the window closes. Confirming rolls the transaction back.
transaction-close-window-description = Closing the window rolls the transaction back, and its changes are lost. To keep them, cancel and commit first.
transaction-close-window-confirm = Roll back and close
# When the app quits. Confirming rolls the transaction back.
transaction-quit-description = Quitting rolls the transaction back, and its changes are lost. To keep them, cancel and commit first.
transaction-quit-confirm = Roll back and quit

## Safety: the checks before statements run. $name holds a connection's name; $statement is the
## statement's number in what runs, from 1. Object and table names come from the SQL and are
## never translated.

# The confirmation before destructive statements run on a protected connection.
safety-confirm-title = Run destructive statements on "{ $name }"?
safety-confirm-run = Run them
# $object is the kind of object in SQL, such as "table" or "schema", as written in the statement.
safety-drop = Statement { $statement } drops { $object } { $names }.
safety-truncate = Statement { $statement } empties { $tables }.
safety-delete-all = Statement { $statement } deletes every row of { $table }: it has no WHERE.
safety-update-all = Statement { $statement } updates every row of { $table }: it has no WHERE.
safety-drop-columns = Statement { $statement } drops column { $columns } of { $table }.
# Shown instead of running statements that would make a read-only connection writable.
safety-read-only-refused = "{ $name }" is read-only: statement { $statement } would make it writable, so nothing ran.

## Query history and saved queries. $connection holds a connection's name.

# Commands.
command-search-queries = Search query history and saved queries
command-show-query-history = Show query history
command-show-saved-queries = Show saved queries
command-clear-query-history = Clear query history
command-save-query = Save query
command-open-query-in-new-editor = Open in new editor
command-delete-query = Delete
command-save-entry-as-query = Save as query
command-edit-saved-query = Rename and tag
# The button that puts the selected query into the editor worked in last.
queries-insert = Insert into editor
# Shown in place of a connection's name when the connection was deleted.
queries-deleted-connection = Deleted connection

# "Search queries", the palette-style dialog over saved queries and the history.
search-queries-placeholder = Search saved queries and history
search-queries-label = Search queries
search-queries-no-match = No saved query or history entry matches
# The second line of a saved query's row. $tags (String) - its tags, each with a leading #, or nothing;
# $text (String) - the start of its text.
search-saved-note = { $tags } { $text }

# The query history tab.
history-title = Query history
history-search-placeholder = Search the history: every word you type, in any order
history-search-label = Search the query history
history-empty = No statement in the history matches
# $reason (String) - why the history database could not be opened.
history-unavailable = The query history is not available: { $reason }
# How many entries are listed. $count (Number) - the number.
history-count = { $count ->
    [one] 1 statement
   *[other] { $count } statements
}
# When more entries match than are listed. $count (Number) - how many are listed.
history-more = The latest { $count } matching statements. Narrow the search to see older ones.
# The second line of an entry's row. $time (String) - when it ran; $duration (String) - how long
# it took; $outcome (String) - its row count or status.
history-entry-note = { $connection } · { $time } · { $duration } · { $outcome }
# $rows (Number) - rows returned or changed.
history-rows = { $rows ->
    [one] 1 row
   *[other] { $rows } rows
}
history-status-succeeded = Succeeded
history-status-failed = Failed
history-status-canceled = Canceled
# The filters' choices and names.
history-status-any = All statuses
history-connection-any = All connections
history-period-any = Any time
history-period-day = Last 24 hours
history-period-week = Last 7 days
history-period-month = Last 30 days
history-filter-connection = Connection
history-filter-status = Status
history-filter-period = Period
# The labels of the selected entry's details.
history-detail-connection = Connection
history-detail-time = Ran at
history-detail-duration = Duration
history-detail-status = Status
history-detail-rows = Rows
history-detail-error = Error
# The button that clears the history: of the connection the filter shows, or all of it.
history-clear-connection = Clear history of { $connection }
history-clear-all = Clear all history
# The confirmation before the history is cleared.
history-clear-connection-prompt = Clear the query history of "{ $connection }"?
history-clear-all-prompt = Clear the whole query history?
history-clear-detail = The statements are removed from this computer. Saved queries are kept.
history-clear-confirm = Clear history

# The saved queries tab.
saved-title = Saved queries
saved-search-placeholder = Search saved queries by name, tag or text
saved-search-label = Search saved queries
saved-empty = No saved query matches. Save one from an editor with "Save query".
saved-no-connection = Any connection
saved-no-tags = None
saved-detail-updated = Last changed

# The dialog that names and tags a query.
save-query-title = Save query
edit-query-title = Rename and tag query
save-query-name = Name
save-query-name-placeholder = What the query is for
save-query-name-missing = Give the query a name.
save-query-tags = Tags
save-query-tags-placeholder = Separated by commas or spaces, such as report, finance
save-query-save = Save
save-query-cancel = Cancel

## AI assistants: scripts that assistants create over MCP (Model Context Protocol). $client holds
## the name an assistant gives itself, such as "Claude Code"; $name holds a script's name, written
## by the assistant. Never translate those values, nor "MCP" and "sextant mcp".

# Commands.
command-set-up-assistant-access = Set up AI assistant access
command-turn-off-assistant-access = Turn off AI assistant access
command-restore-deleted-script = Restore deleted assistant script

# The tab title of a script an assistant created.
assistant-script-tab = { $name } · { $client }
# In the status line of a script's editor.
assistant-script-created-by = Created by { $client }
assistant-script-changed-by = Changed by { $client }
# The second line of a script's row in the saved queries.
assistant-script-note = { $client } · { $text }

# The short notifications when an assistant changes a script.
assistant-script-created = { $client } created the script "{ $name }".
assistant-script-changed = { $client } changed the script "{ $name }". Undo brings back the previous text.
assistant-script-deleted = { $client } deleted the script "{ $name }". "Restore deleted assistant script" brings it back.
assistant-script-restored = Restored the script "{ $name }".
assistant-script-none-deleted = No deleted assistant script to restore.
assistant-access-turned-off = AI assistant access is turned off. Assistants can no longer reach this app.
# Why access couldn't be turned on.
assistant-access-no-runtime-dir = This system has no private directory for the connection. On Linux, XDG_RUNTIME_DIR is not set.

# The setup dialog.
assistant-setup-title = Set up AI assistant access
assistant-setup-status-on = Access is on. Assistants configured as below can reach this app.
assistant-setup-status-starting = Turning access on…
assistant-setup-status-off = Access is off.
# $reason (String) - what the system reported.
assistant-setup-status-failed = Access could not be turned on: { $reason }
assistant-setup-explanation = Add the configuration below to your MCP client. Assistants can then create, change and delete their own SQL scripts here, and list your connections by name. They can't run SQL, and never see your own scripts, your data or your passwords. Scripts open in a background tab for you to review and run.
assistant-setup-config-label = Configuration for MCP clients that read a JSON file:
assistant-setup-command-label = Or, for Claude Code, run in a terminal:
assistant-setup-turn-off-hint = Turn access off at any time with "Turn off AI assistant access" or in the settings.
assistant-setup-copy-config = Copy configuration
assistant-setup-copy-command = Copy command
assistant-setup-close = Close

## Prompts: the questions that ask before something is lost, such as whether to save changes

# Accessible names of the icon that shows how serious the question is.
prompt-level-warning = Warning
prompt-level-critical = Error
# Commands of an open question. Tab and Shift-Tab move between its answers; Escape cancels.
command-prompt-next-answer = Question: move to the next answer
command-prompt-previous-answer = Question: move to the previous answer
command-prompt-cancel = Question: cancel

## Notifications: the short messages in a corner of the window

# Accessible names of the icon that shows what kind of notification it is.
notification-level-info = Information
notification-level-success = Success
notification-level-warning = Warning
notification-level-error = Error

## Product tour: a few steps, each pointing at one area of the window with its shortcuts. Each
## step has a short title and one or two sentences. The shortcuts follow as a list of commands.

# Where the tour is, shown next to the step's title.
# Variables:
#   $step (Number) - the step shown, from 1.
#   $count (Number) - how many steps the tour has.
tour-progress = { $step } of { $count }
# Ends the tour before its last step.
tour-skip = Skip tour
# Goes back to the previous step.
tour-back = Back
# Goes on to the next step.
tour-next = Next
# Ends the tour on its last step.
tour-done = Done
tour-connections-title = Connections
tour-connections-body = Your saved connections live in the sidebar. Create one, then open it to work on its databases.
tour-safety-title = Environment and safety
tour-safety-body = Tag a connection as development, staging or production, give it a color, or make it read-only. The status bar shows them for the tab you work in.
tour-editor-title = SQL editor
tour-editor-body = Write SQL in an editor tab. Run the statement at the cursor, the selected text, or the whole script.
tour-results-title = Results
tour-results-body = Rows appear here as they arrive. Copy any selection, or edit a cell and apply the changes.
tour-transactions-title = Transactions
tour-transactions-body = The status bar shows whether auto-commit is on and whether a transaction is open. A running query can be cancelled at any time.
tour-palette-title = Command palette
tour-palette-body = Every command is in the command palette, with its shortcut. Change any shortcut in the keyboard shortcuts view.
tour-queries-title = History and saved queries
tour-queries-body = Every query you run is kept in the history. Search it, run a query again, or save the ones you need often.
