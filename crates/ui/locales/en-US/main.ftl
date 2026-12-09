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
