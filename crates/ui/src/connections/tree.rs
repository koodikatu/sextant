//! The model of the connection list: saved connections grouped in folders, filtered by the
//! search, with folders collapsed or expanded and one entry selected.
//!
//! [`ConnectionTree`] knows nothing about gpui. The list view hands it the connections, the
//! folders and which of them are collapsed, and draws its [`Entry`]s; every rule about what is
//! shown and what the arrow keys do is here, tested without a window.
//!
//! - Folders come first, sorted by name, each followed by its connections while it is expanded.
//!   The connections at the top level follow. Connections keep the order they were created in.
//! - While searching, a connection is shown when every word typed appears in its name, host,
//!   database, user, environment or the name of its folder. A folder is shown, expanded, when it
//!   holds a match or its own name matches; others are hidden.
//! - A connection dragged over the list goes where the entry under the pointer is: into a folder
//!   row's folder, into the folder of a connection in a folder, and to the top level over a
//!   connection outside any folder or the empty space below the entries. A drop that would leave
//!   it where it is has no target. Dragging is off while searching.

use std::collections::BTreeSet;

use sextant_core::connection::{ConnectionProfile, ProfileId};
use sextant_core::folder::FolderPath;

/// Whether a connection in the list is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowState {
    /// Not open.
    Closed,
    /// Being opened.
    Connecting,
    /// Open.
    Open,
    /// The last attempt failed, or the connection was lost.
    Failed,
}

/// One saved connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// The connection's id.
    pub id: ProfileId,
    /// Its settings, with the folder it is in.
    pub profile: ConnectionProfile,
    /// Whether it is open.
    pub state: RowState,
    /// The name of its environment in the user's language, for searching.
    pub environment_name: String,
}

impl Row {
    /// Where the connection goes: `user@host:port/database`, leaving out what is unset.
    pub fn target(&self) -> String {
        sextant_store::import::default_name(&self.profile)
    }
}

/// Whether a connection matches what was typed in the search field: every word appears in its
/// name, host, database, user, environment or folder, ignoring case.
pub fn matches(profile: &ConnectionProfile, environment: &str, query: &str) -> bool {
    let haystack = [
        profile.name.as_str(),
        profile.host.as_str(),
        profile.database.as_str(),
        profile.user.as_str(),
        environment,
        profile.environment.map_or("", |env| env.key()),
        profile.folder.as_ref().map_or("", FolderPath::name),
    ]
    .join("\n")
    .to_lowercase();
    query
        .split_whitespace()
        .all(|word| haystack.contains(&word.to_lowercase()))
}

/// Whether every word typed appears in a folder's name, ignoring case.
fn folder_matches(folder: &FolderPath, query: &str) -> bool {
    let name = folder.name().to_lowercase();
    query
        .split_whitespace()
        .all(|word| name.contains(&word.to_lowercase()))
}

/// One line of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    /// A folder.
    Folder {
        /// The folder.
        folder: FolderPath,
        /// How many connections it shows when expanded: all of them, or the matches while
        /// searching.
        count: usize,
        /// Whether its connections are shown under it.
        expanded: bool,
    },
    /// A connection.
    Connection {
        /// Its index in [`ConnectionTree::rows`].
        row: usize,
        /// Whether it is shown inside a folder.
        nested: bool,
    },
}

/// What is selected in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// A folder.
    Folder(FolderPath),
    /// A connection.
    Connection(ProfileId),
}

/// What an arrow key asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Arrow {
    /// Expand this folder.
    Expand(FolderPath),
    /// Collapse this folder.
    Collapse(FolderPath),
    /// The selection moved.
    Moved,
    /// Nothing: the key is left to the search field.
    Ignored,
}

/// Where a dragged connection would be dropped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropTarget {
    /// Out of any folder.
    TopLevel,
    /// Into this folder.
    Folder(FolderPath),
}

impl DropTarget {
    /// The folder the connection ends up in: `None` for the top level.
    pub fn folder(&self) -> Option<&FolderPath> {
        match self {
            Self::TopLevel => None,
            Self::Folder(folder) => Some(folder),
        }
    }
}

/// Where the pointer is while a connection is dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragPlace {
    /// Over the entry at this index.
    Entry(usize),
    /// Over the empty space below the entries.
    Below,
    /// Anywhere else: nothing would receive the connection.
    Outside,
}

/// A connection being dragged, and where it would go.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Drag {
    id: ProfileId,
    target: Option<DropTarget>,
}

/// The connection list's model.
#[derive(Debug, Default)]
pub struct ConnectionTree {
    rows: Vec<Row>,
    /// Every folder, sorted by name.
    folders: Vec<FolderPath>,
    collapsed: BTreeSet<FolderPath>,
    query: String,
    entries: Vec<Entry>,
    /// Index into `entries`.
    selected: Option<usize>,
    /// Whether there were connections or folders before, so additions can be told apart.
    filled: bool,
    /// The connection being dragged, if one is.
    drag: Option<Drag>,
}

impl ConnectionTree {
    /// An empty list.
    pub fn new() -> Self {
        Self::default()
    }

    /// The connections, in the order they were created.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The lines shown, in order.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The connection of the entry at `index`, if it is one.
    pub fn row_at(&self, index: usize) -> Option<&Row> {
        match self.entries.get(index)? {
            Entry::Connection { row, .. } => self.rows.get(*row),
            Entry::Folder { .. } => None,
        }
    }

    /// Whether something is typed in the search field.
    pub fn is_searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    /// Whether there are neither connections nor folders.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.folders.is_empty()
    }

    /// The index of the selected entry.
    pub fn selected_index(&self) -> Option<usize> {
        self.selected
    }

    /// What is selected.
    pub fn selection(&self) -> Option<Selection> {
        self.selection_at(self.selected?)
    }

    fn selection_at(&self, index: usize) -> Option<Selection> {
        match self.entries.get(index)? {
            Entry::Folder { folder, .. } => Some(Selection::Folder(folder.clone())),
            Entry::Connection { row, .. } => {
                Some(Selection::Connection(self.rows.get(*row)?.id.clone()))
            }
        }
    }

    /// The selected connection, when a connection is selected.
    pub fn selected_connection(&self) -> Option<ProfileId> {
        match self.selection()? {
            Selection::Connection(id) => Some(id),
            Selection::Folder(_) => None,
        }
    }

    /// The selected folder, when a folder is selected.
    pub fn selected_folder(&self) -> Option<FolderPath> {
        match self.selection()? {
            Selection::Folder(folder) => Some(folder),
            Selection::Connection(_) => None,
        }
    }

    /// The folder the folder commands act on: the selected folder, or the folder of the
    /// selected connection.
    pub fn current_folder(&self) -> Option<FolderPath> {
        match self.selection()? {
            Selection::Folder(folder) => Some(folder),
            Selection::Connection(id) => self.row(&id)?.profile.folder.clone(),
        }
    }

    fn row(&self, id: &ProfileId) -> Option<&Row> {
        self.rows.iter().find(|row| &row.id == id)
    }

    /// Selects the entry at `index`, or nothing.
    pub fn select_index(&mut self, index: Option<usize>) {
        self.selected = index.filter(|index| *index < self.entries.len());
    }

    /// Selects `selection` if it is shown. Returns whether it is.
    pub fn select(&mut self, selection: &Selection) -> bool {
        match self.position(selection) {
            Some(index) => {
                self.selected = Some(index);
                true
            }
            None => false,
        }
    }

    /// The index of the entry of `selection`, if it is shown.
    pub fn position(&self, selection: &Selection) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| match (entry, selection) {
                (Entry::Folder { folder, .. }, Selection::Folder(selected)) => folder == selected,
                (Entry::Connection { row, .. }, Selection::Connection(id)) => {
                    self.rows.get(*row).is_some_and(|row| &row.id == id)
                }
                _ => false,
            })
    }

    /// Takes over new connections, folders and collapsed folders.
    ///
    /// The selection stays on the same entry. A connection that was just added is selected; so
    /// is a folder that was just added (or renamed), unless the selected connection was moved
    /// into it. When the selected entry is gone, the one now at its place is selected.
    pub fn set_rows(
        &mut self,
        rows: Vec<Row>,
        folders: Vec<FolderPath>,
        collapsed: BTreeSet<FolderPath>,
    ) {
        let previous_index = self.selected;
        let mut selection = self.selection();
        if self.filled {
            let added_rows: Vec<&ProfileId> = rows
                .iter()
                .map(|row| &row.id)
                .filter(|id| self.row(id).is_none())
                .collect();
            let added_folders: Vec<&FolderPath> = folders
                .iter()
                .filter(|folder| !self.folders.contains(folder))
                .collect();
            if let [added] = added_rows.as_slice() {
                selection = Some(Selection::Connection((*added).clone()));
            } else if let [added] = added_folders.as_slice() {
                let selected_moved_in = match &selection {
                    Some(Selection::Connection(id)) => rows
                        .iter()
                        .any(|row| &row.id == id && row.profile.folder.as_ref() == Some(*added)),
                    _ => false,
                };
                if !selected_moved_in {
                    selection = Some(Selection::Folder((*added).clone()));
                }
            }
        }
        // Until there is something, nothing counts as added: the file may still be loading.
        self.filled = !rows.is_empty() || !folders.is_empty();
        self.rows = rows;
        self.folders = folders;
        self.collapsed = collapsed;
        self.rebuild(selection, previous_index);
    }

    /// Takes over the collapsed folders.
    pub fn set_collapsed(&mut self, collapsed: BTreeSet<FolderPath>) {
        self.collapsed = collapsed;
        self.rebuild(self.selection(), self.selected);
    }

    /// Takes over what is typed in the search field.
    pub fn set_query(&mut self, query: &str) {
        query.clone_into(&mut self.query);
        if self.is_searching() {
            self.drag = None;
        }
        self.rebuild(self.selection(), None);
    }

    /// The arrow to the right: expands the selected folder, or moves into it when it is
    /// expanded. Ignored while searching, where it moves the cursor in the search field.
    pub fn move_right(&mut self) -> Arrow {
        if self.is_searching() {
            return Arrow::Ignored;
        }
        let Some(index) = self.selected else {
            return Arrow::Ignored;
        };
        match self.entries.get(index) {
            Some(Entry::Folder {
                folder,
                expanded: false,
                ..
            }) => Arrow::Expand(folder.clone()),
            Some(Entry::Folder {
                count,
                expanded: true,
                ..
            }) if *count > 0 => {
                self.selected = Some(index + 1);
                Arrow::Moved
            }
            _ => Arrow::Ignored,
        }
    }

    /// The arrow to the left: collapses the selected folder, or moves from a connection in a
    /// folder to its folder. Ignored while searching, where it moves the cursor in the search
    /// field.
    pub fn move_left(&mut self) -> Arrow {
        if self.is_searching() {
            return Arrow::Ignored;
        }
        let Some(index) = self.selected else {
            return Arrow::Ignored;
        };
        match self.entries.get(index) {
            Some(Entry::Folder {
                folder,
                expanded: true,
                ..
            }) => Arrow::Collapse(folder.clone()),
            Some(Entry::Connection { nested: true, .. }) => {
                let parent = self.entries[..index]
                    .iter()
                    .rposition(|entry| matches!(entry, Entry::Folder { .. }));
                self.selected = parent;
                Arrow::Moved
            }
            _ => Arrow::Ignored,
        }
    }

    /// The folder to collapse or expand when the selected folder is opened (Enter or a click):
    /// the folder, and whether to collapse it. `None` when no folder is selected, and while
    /// searching, where every folder is shown expanded.
    pub fn toggle(&self) -> Option<(FolderPath, bool)> {
        match self.entries.get(self.selected?)? {
            Entry::Folder {
                folder, expanded, ..
            } if !self.is_searching() => Some((folder.clone(), *expanded)),
            _ => None,
        }
    }

    /// The names of the connections shown, in order.
    pub fn shown_names(&self) -> Vec<String> {
        (0..self.entries.len())
            .filter_map(|index| self.row_at(index))
            .map(|row| row.profile.name.clone())
            .collect()
    }

    /// The entries in a compact text form, for tests and logs: `▸ Name (count)` for a collapsed
    /// folder, `▾ Name (count)` for an expanded one, and connection names, indented inside a
    /// folder.
    pub fn outline(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|entry| match entry {
                Entry::Folder {
                    folder,
                    count,
                    expanded,
                } => {
                    let arrow = if *expanded { '▾' } else { '▸' };
                    format!("{arrow} {} ({count})", folder.name())
                }
                Entry::Connection { row, nested } => {
                    let name = self
                        .rows
                        .get(*row)
                        .map_or("", |row| row.profile.name.as_str());
                    if *nested {
                        format!("  {name}")
                    } else {
                        name.to_owned()
                    }
                }
            })
            .collect()
    }

    /// Whether a connection can be dragged: not while searching, where the list shows only part
    /// of each folder.
    pub fn can_drag(&self) -> bool {
        !self.is_searching()
    }

    /// Starts dragging the connection `id`, with no target yet. Ignored when it can't be
    /// dragged or isn't in the list.
    pub fn start_drag(&mut self, id: ProfileId) {
        if self.can_drag() && self.row(&id).is_some() {
            self.drag = Some(Drag { id, target: None });
        }
    }

    /// The connection being dragged.
    pub fn dragging(&self) -> Option<&ProfileId> {
        self.drag.as_ref().map(|drag| &drag.id)
    }

    /// Takes over where the pointer is while dragging. Returns whether the target changed.
    pub fn drag_over(&mut self, place: DragPlace) -> bool {
        let Some(drag) = &self.drag else {
            return false;
        };
        let target = match place {
            DragPlace::Entry(index) => self.target_at(index),
            DragPlace::Below => Some(DropTarget::TopLevel),
            DragPlace::Outside => None,
        };
        // Where the connection is now receives nothing: dropping there changes nothing. Nor
        // does anything receive a connection that is gone meanwhile.
        let current = self.row(&drag.id).map(|row| row.profile.folder.as_ref());
        let target = current.and_then(|current| target.filter(|target| target.folder() != current));
        let changed = drag.target != target;
        if let Some(drag) = &mut self.drag {
            drag.target = target;
        }
        changed
    }

    /// Where the entry at `index` sends a connection dropped on it.
    fn target_at(&self, index: usize) -> Option<DropTarget> {
        match self.entries.get(index)? {
            Entry::Folder { folder, .. } => Some(DropTarget::Folder(folder.clone())),
            Entry::Connection { row, .. } => Some(
                self.rows
                    .get(*row)?
                    .profile
                    .folder
                    .clone()
                    .map_or(DropTarget::TopLevel, DropTarget::Folder),
            ),
        }
    }

    /// What would receive the dragged connection if it were dropped now. `None` when nothing is
    /// dragged, the pointer is outside the list, or the drop would change nothing.
    pub fn drop_target(&self) -> Option<&DropTarget> {
        self.drag.as_ref()?.target.as_ref()
    }

    /// Whether the entry at `index` belongs to the drop target, so it is highlighted: the
    /// target folder and the connections shown in it, or every connection at the top level.
    pub fn is_drop_target(&self, index: usize) -> bool {
        let Some(target) = self.drop_target() else {
            return false;
        };
        match self.entries.get(index) {
            Some(Entry::Folder { folder, .. }) => target.folder() == Some(folder),
            Some(Entry::Connection { row, .. }) => self
                .rows
                .get(*row)
                .is_some_and(|row| row.profile.folder.as_ref() == target.folder()),
            None => false,
        }
    }

    /// Ends the drag with a drop: the connection to move and the folder it goes to (`None` for
    /// the top level), or `None` when the drop changes nothing.
    pub fn drop_dragged(&mut self) -> Option<(ProfileId, Option<FolderPath>)> {
        let drag = self.drag.take()?;
        let target = drag.target?;
        Some((drag.id, target.folder().cloned()))
    }

    /// Ends the drag without a drop. Returns whether one was going on.
    pub fn cancel_drag(&mut self) -> bool {
        self.drag.take().is_some()
    }

    /// Recomputes the entries, then selects `selection` if it is shown; else, for a connection
    /// hidden in a collapsed folder, that folder; else the entry at `fallback`, or the first.
    fn rebuild(&mut self, selection: Option<Selection>, fallback: Option<usize>) {
        let searching = self.is_searching();
        let query = self.query.as_str();
        let mut folders: Vec<&FolderPath> = self.folders.iter().collect();
        for row in &self.rows {
            if let Some(folder) = &row.profile.folder
                && !folders.contains(&folder)
            {
                folders.push(folder);
            }
        }
        folders.sort();

        let shown = |row: &Row| matches(&row.profile, &row.environment_name, query);
        let mut entries = Vec::new();
        for folder in folders {
            let members: Vec<usize> = self
                .rows
                .iter()
                .enumerate()
                .filter(|(_, row)| row.profile.folder.as_ref() == Some(folder) && shown(row))
                .map(|(index, _)| index)
                .collect();
            if searching && members.is_empty() && !folder_matches(folder, query) {
                continue;
            }
            let expanded = searching || !self.collapsed.contains(folder);
            entries.push(Entry::Folder {
                folder: folder.clone(),
                count: members.len(),
                expanded,
            });
            if expanded {
                entries.extend(
                    members
                        .into_iter()
                        .map(|row| Entry::Connection { row, nested: true }),
                );
            }
        }
        entries.extend(
            self.rows
                .iter()
                .enumerate()
                .filter(|(_, row)| row.profile.folder.is_none() && shown(row))
                .map(|(row, _)| Entry::Connection { row, nested: false }),
        );
        self.entries = entries;

        let hidden_in = selection.as_ref().and_then(|selection| match selection {
            Selection::Connection(id) => self
                .row(id)
                .and_then(|row| row.profile.folder.clone())
                .map(Selection::Folder),
            Selection::Folder(_) => None,
        });
        let last = self.entries.len().checked_sub(1);
        self.selected = selection
            .and_then(|selection| self.position(&selection))
            .or_else(|| hidden_in.and_then(|folder| self.position(&folder)))
            .or_else(|| fallback.zip(last).map(|(index, last)| index.min(last)))
            .or_else(|| last.map(|_| 0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_core::connection::Environment;

    fn folder(name: &str) -> FolderPath {
        FolderPath::new(name).unwrap()
    }

    fn row(id: &str, name: &str, folder_name: Option<&str>) -> Row {
        let mut profile = ConnectionProfile::new(name, "localhost");
        profile.folder = folder_name.map(folder);
        Row {
            id: ProfileId::new(id),
            profile,
            state: RowState::Closed,
            environment_name: String::new(),
        }
    }

    fn folders(names: &[&str]) -> Vec<FolderPath> {
        let mut folders: Vec<FolderPath> = names.iter().map(|name| folder(name)).collect();
        folders.sort();
        folders
    }

    /// Two folders with connections, an empty one, and two connections at the top level.
    fn tree() -> ConnectionTree {
        let mut tree = ConnectionTree::new();
        tree.set_rows(
            vec![
                row("1", "Orders", Some("Shop")),
                row("2", "Billing", None),
                row("3", "Blog", Some("internal")),
                row("4", "Catalog", Some("Shop")),
                row("5", "Reports", None),
            ],
            folders(&["Shop", "internal", "Empty"]),
            BTreeSet::new(),
        );
        tree
    }

    #[test]
    fn search_matches_every_word_in_any_field() {
        let mut profile = ConnectionProfile::new("Shop", "db.example.test");
        profile.database = "orders".into();
        profile.user = "app".into();
        profile.environment = Some(Environment::Production);
        profile.folder = Some(folder("Clients"));

        for query in [
            "",
            "shop",
            "SHOP",
            "example",
            "orders",
            "app",
            "prod",
            "Produktion",
            "clients",
        ] {
            assert!(matches(&profile, "Produktion", query), "{query}");
        }
        assert!(matches(&profile, "", "shop orders"));
        assert!(matches(&profile, "", "client shop"));
        assert!(!matches(&profile, "", "shop staging"));
        assert!(!matches(&profile, "", "billing"));
    }

    #[test]
    fn folders_come_first_sorted_by_name_with_connections_in_their_order() {
        let tree = tree();
        assert_eq!(
            tree.outline(),
            [
                "▾ Empty (0)",
                "▾ internal (1)",
                "  Blog",
                "▾ Shop (2)",
                "  Orders",
                "  Catalog",
                "Billing",
                "Reports",
            ]
        );
        assert_eq!(
            tree.shown_names(),
            ["Blog", "Orders", "Catalog", "Billing", "Reports"]
        );
        assert_eq!(tree.selection(), Some(Selection::Folder(folder("Empty"))));
        assert!(!tree.is_empty());
        assert!(ConnectionTree::new().is_empty());
    }

    #[test]
    fn a_connection_in_an_unknown_folder_still_shows_under_it() {
        let mut tree = ConnectionTree::new();
        tree.set_rows(
            vec![row("1", "Orders", Some("Shop"))],
            Vec::new(),
            BTreeSet::new(),
        );
        assert_eq!(tree.outline(), ["▾ Shop (1)", "  Orders"]);
    }

    #[test]
    fn collapsed_folders_hide_their_connections_but_count_them() {
        let mut tree = tree();
        tree.select(&Selection::Connection(ProfileId::new("4")));
        tree.set_collapsed(BTreeSet::from([folder("Shop")]));
        assert_eq!(
            tree.outline(),
            [
                "▾ Empty (0)",
                "▾ internal (1)",
                "  Blog",
                "▸ Shop (2)",
                "Billing",
                "Reports",
            ]
        );
        // The selected connection is hidden: its folder is selected instead.
        assert_eq!(tree.selection(), Some(Selection::Folder(folder("Shop"))));
        assert_eq!(tree.current_folder(), Some(folder("Shop")));
        assert_eq!(tree.toggle(), Some((folder("Shop"), false)));
    }

    #[test]
    fn search_shows_matches_under_their_folders_and_hides_the_rest() {
        let mut tree = tree();
        tree.set_collapsed(BTreeSet::from([folder("Shop")]));
        tree.set_query("cat");
        assert!(tree.is_searching());
        // Collapsed folders open while searching, with the number of matches.
        assert_eq!(tree.outline(), ["▾ Shop (1)", "  Catalog"]);
        assert_eq!(tree.toggle(), None, "nothing to toggle while searching");

        tree.set_query("or");
        assert_eq!(tree.outline(), ["▾ Shop (1)", "  Orders", "Reports"]);

        // A folder's name matches: the whole folder shows, and an empty folder too.
        tree.set_query("SHOP");
        assert_eq!(tree.outline(), ["▾ Shop (2)", "  Orders", "  Catalog"]);
        tree.set_query("empt");
        assert_eq!(tree.outline(), ["▾ Empty (0)"]);
        // Words can match the folder and the connection.
        tree.set_query("shop cat");
        assert_eq!(tree.outline(), ["▾ Shop (1)", "  Catalog"]);

        tree.set_query("nothing");
        assert!(tree.entries().is_empty());
        assert_eq!(tree.selection(), None);

        tree.set_query("");
        assert_eq!(tree.outline()[3], "▸ Shop (2)", "collapsed again");
    }

    #[test]
    fn the_arrows_move_through_folders_and_collapse_and_expand_them() {
        let mut tree = tree();
        // Down to "internal".
        tree.select_index(Some(1));
        assert_eq!(tree.move_left(), Arrow::Collapse(folder("internal")));
        // Right on an expanded folder moves to its first connection.
        assert_eq!(tree.move_right(), Arrow::Moved);
        assert_eq!(tree.selected_connection(), Some(ProfileId::new("3")));
        assert_eq!(tree.current_folder(), Some(folder("internal")));
        // Right on a connection does nothing; left goes back to its folder.
        assert_eq!(tree.move_right(), Arrow::Ignored);
        assert_eq!(tree.move_left(), Arrow::Moved);
        assert_eq!(tree.selected_folder(), Some(folder("internal")));

        tree.set_collapsed(BTreeSet::from([folder("internal")]));
        assert_eq!(tree.selected_folder(), Some(folder("internal")));
        assert_eq!(tree.move_left(), Arrow::Ignored, "already collapsed");
        assert_eq!(tree.move_right(), Arrow::Expand(folder("internal")));

        // An empty, expanded folder has nothing to move into.
        tree.select_index(Some(0));
        assert_eq!(tree.move_right(), Arrow::Ignored);
        // A connection at the top level has no folder to go back to.
        tree.select(&Selection::Connection(ProfileId::new("5")));
        assert_eq!(tree.move_left(), Arrow::Ignored);
        assert_eq!(tree.current_folder(), None);
        assert_eq!(tree.toggle(), None);

        // While searching, the arrows belong to the search field.
        tree.set_query("shop");
        tree.select_index(Some(0));
        assert_eq!(tree.move_left(), Arrow::Ignored);
        assert_eq!(tree.move_right(), Arrow::Ignored);
        tree.select_index(None);
        tree.set_query("");
        tree.select_index(None);
        assert_eq!(tree.move_left(), Arrow::Ignored);
        assert_eq!(tree.move_right(), Arrow::Ignored);
    }

    #[test]
    fn new_rows_keep_the_selection_and_select_what_was_just_added() {
        let mut tree = tree();
        tree.select(&Selection::Connection(ProfileId::new("2")));
        let mut rows = tree.rows().to_vec();
        let mut folders = folders(&["Shop", "internal", "Empty"]);

        // A connection was added: it is selected.
        rows.push(row("6", "Search", None));
        tree.set_rows(rows.clone(), folders.clone(), BTreeSet::new());
        assert_eq!(tree.selected_connection(), Some(ProfileId::new("6")));

        // A folder was added: it is selected.
        folders = self::folders(&["Shop", "internal", "Empty", "New"]);
        tree.set_rows(rows.clone(), folders.clone(), BTreeSet::new());
        assert_eq!(tree.selected_folder(), Some(folder("New")));

        // The selected connection moved into a new folder: it stays selected.
        tree.select(&Selection::Connection(ProfileId::new("6")));
        rows[5].profile.folder = Some(folder("Fresh"));
        folders = self::folders(&["Shop", "internal", "Empty", "New", "Fresh"]);
        tree.set_rows(rows.clone(), folders.clone(), BTreeSet::new());
        assert_eq!(tree.selected_connection(), Some(ProfileId::new("6")));

        // A folder was renamed: the new name is selected.
        tree.select(&Selection::Folder(folder("New")));
        folders = self::folders(&["Shop", "internal", "Empty", "Newer", "Fresh"]);
        tree.set_rows(rows.clone(), folders.clone(), BTreeSet::new());
        assert_eq!(tree.selected_folder(), Some(folder("Newer")));

        // The selected folder was deleted: the entry now at its place is selected.
        let index = tree.selected_index().unwrap();
        folders.retain(|f| f != &folder("Newer"));
        tree.set_rows(rows.clone(), folders.clone(), BTreeSet::new());
        assert_eq!(tree.selected_index(), Some(index));

        // Everything is gone: nothing is selected.
        tree.set_rows(Vec::new(), Vec::new(), BTreeSet::new());
        assert_eq!(tree.selection(), None);
        assert_eq!(tree.current_folder(), None);
    }

    #[test]
    fn selecting_by_index_stays_within_the_entries() {
        let mut tree = tree();
        tree.select_index(Some(99));
        assert_eq!(tree.selected_index(), None);
        assert!(!tree.select(&Selection::Connection(ProfileId::new("missing"))));
        assert!(tree.row_at(0).is_none(), "the first entry is a folder");
        assert_eq!(
            tree.row_at(2).map(|row| row.target()),
            Some("localhost".into())
        );
    }

    fn at(tree: &ConnectionTree, selection: Selection) -> usize {
        tree.position(&selection).unwrap()
    }

    fn connection(id: &str) -> Selection {
        Selection::Connection(ProfileId::new(id))
    }

    #[test]
    fn a_dragged_connection_targets_the_folder_or_the_top_level_under_the_pointer() {
        let mut tree = tree();
        let shop = at(&tree, Selection::Folder(folder("Shop")));
        let empty = at(&tree, Selection::Folder(folder("Empty")));
        let blog = at(&tree, connection("3"));
        let reports = at(&tree, connection("5"));
        assert!(
            !tree.drag_over(DragPlace::Entry(shop)),
            "nothing is dragged"
        );
        assert_eq!(tree.drop_target(), None);

        tree.start_drag(ProfileId::new("2"));
        assert_eq!(tree.dragging(), Some(&ProfileId::new("2")));
        // Onto a folder row: that folder, collapsed or not.
        assert!(tree.drag_over(DragPlace::Entry(empty)));
        assert_eq!(
            tree.drop_target(),
            Some(&DropTarget::Folder(folder("Empty")))
        );
        assert!(
            !tree.drag_over(DragPlace::Entry(empty)),
            "the same target again"
        );
        // Onto a connection in a folder: its folder.
        tree.drag_over(DragPlace::Entry(blog));
        assert_eq!(
            tree.drop_target(),
            Some(&DropTarget::Folder(folder("internal")))
        );
        assert!(tree.is_drop_target(at(&tree, Selection::Folder(folder("internal")))));
        assert!(tree.is_drop_target(blog));
        assert!(!tree.is_drop_target(shop));
        assert!(!tree.is_drop_target(reports));
        assert!(!tree.is_drop_target(99));
        // Outside the list: nothing.
        assert!(tree.drag_over(DragPlace::Outside));
        assert_eq!(tree.drop_target(), None);
        assert!(!tree.is_drop_target(blog));
        // Billing is at the top level already: the top level receives nothing.
        tree.drag_over(DragPlace::Entry(reports));
        assert_eq!(tree.drop_target(), None);
        tree.drag_over(DragPlace::Below);
        assert_eq!(tree.drop_target(), None);
        tree.drag_over(DragPlace::Entry(99));
        assert_eq!(tree.drop_target(), None);

        tree.drag_over(DragPlace::Entry(shop));
        assert_eq!(
            tree.drop_dragged(),
            Some((ProfileId::new("2"), Some(folder("Shop"))))
        );
        assert_eq!(tree.dragging(), None);
        assert_eq!(tree.drop_dragged(), None, "the drag is over");
    }

    #[test]
    fn a_connection_in_a_folder_is_dragged_out_or_left_where_it_is() {
        let mut tree = tree();
        let shop = at(&tree, Selection::Folder(folder("Shop")));
        let catalog = at(&tree, connection("4"));
        let reports = at(&tree, connection("5"));
        tree.start_drag(ProfileId::new("1"));
        // Its own folder, or a connection beside it: nothing would change.
        tree.drag_over(DragPlace::Entry(shop));
        assert_eq!(tree.drop_target(), None);
        tree.drag_over(DragPlace::Entry(catalog));
        assert_eq!(tree.drop_target(), None);
        // A connection at the top level, or the space below the list: out of the folder.
        tree.drag_over(DragPlace::Entry(reports));
        assert_eq!(tree.drop_target(), Some(&DropTarget::TopLevel));
        assert!(tree.is_drop_target(reports));
        assert!(tree.is_drop_target(at(&tree, connection("2"))));
        assert!(!tree.is_drop_target(catalog));
        assert!(!tree.is_drop_target(shop));
        tree.drag_over(DragPlace::Outside);
        tree.drag_over(DragPlace::Below);
        assert_eq!(tree.drop_target(), Some(&DropTarget::TopLevel));
        assert_eq!(tree.drop_dragged(), Some((ProfileId::new("1"), None)));

        // A drop where it already is moves nothing.
        tree.start_drag(ProfileId::new("1"));
        tree.drag_over(DragPlace::Entry(catalog));
        assert_eq!(tree.drop_dragged(), None);

        // A cancelled drag moves nothing either.
        tree.start_drag(ProfileId::new("1"));
        tree.drag_over(DragPlace::Entry(reports));
        assert!(tree.cancel_drag());
        assert!(!tree.cancel_drag());
        assert_eq!(tree.drop_dragged(), None);
    }

    #[test]
    fn nothing_is_dragged_while_searching_or_once_gone() {
        let mut tree = tree();
        tree.start_drag(ProfileId::new("missing"));
        assert_eq!(tree.dragging(), None);

        tree.start_drag(ProfileId::new("1"));
        tree.set_query("orders");
        assert!(!tree.can_drag());
        assert_eq!(tree.dragging(), None, "typing a search ends the drag");
        tree.start_drag(ProfileId::new("1"));
        assert_eq!(tree.dragging(), None);

        tree.set_query("");
        tree.start_drag(ProfileId::new("1"));
        tree.drag_over(DragPlace::Below);
        assert_eq!(tree.drop_target(), Some(&DropTarget::TopLevel));
        // The dragged connection is deleted meanwhile: nothing receives it.
        tree.set_rows(
            vec![row("2", "Billing", None)],
            folders(&["Shop"]),
            BTreeSet::new(),
        );
        assert!(tree.drag_over(DragPlace::Entry(0)));
        assert_eq!(tree.drop_target(), None);
        assert_eq!(tree.drop_dragged(), None);
    }
}
