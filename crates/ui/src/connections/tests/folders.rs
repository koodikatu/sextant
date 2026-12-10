//! Headless UI tests of folders in the connection list: navigating, collapsing and expanding,
//! creating, renaming and deleting folders, moving connections, searching, the form's folder
//! field, and what is remembered across a restart.

use std::path::Path;

use sextant_core::folder::FolderPath;

use super::*;

fn folder(name: &str) -> FolderPath {
    FolderPath::new(name).unwrap()
}

fn in_folder(name: &str, folder_name: &str) -> ConnectionProfile {
    let mut profile = profile(name, "db.example.test");
    profile.folder = Some(folder(folder_name));
    profile
}

impl Harness {
    fn outline(&self, cx: &mut TestAppContext) -> Vec<String> {
        let list = self.list(cx);
        cx.update(|cx| list.read(cx).outline(cx))
    }

    fn selection(&self, cx: &mut TestAppContext) -> Option<Selection> {
        let list = self.list(cx);
        cx.update(|cx| list.read(cx).selection(cx))
    }

    fn folders(&self, cx: &mut TestAppContext) -> Vec<FolderPath> {
        cx.update(|cx| manager(cx).read(cx).folders().to_vec())
    }

    fn folder_of(&self, cx: &mut TestAppContext, id: &ProfileId) -> Option<FolderPath> {
        cx.update(|cx| manager(cx).read(cx).profile(id)?.folder.clone())
    }

    async fn create_folder(&self, cx: &mut TestAppContext, name: &str) {
        let creating = cx.update(|cx| {
            manager(cx).update(cx, |manager, cx| manager.create_folder(folder(name), cx))
        });
        creating.await.unwrap();
        self.render(cx);
    }

    /// Reads the state file at `path`, as the app does at startup.
    async fn load_state(&self, cx: &mut TestAppContext, path: &Path) {
        let loading = cx.update(|cx| crate::app_state::load(path.to_path_buf(), cx));
        loading.await;
        self.render(cx);
    }
}

#[gpui_kit::test]
async fn the_arrows_move_through_folders_and_collapsed_folders_are_remembered(
    cx: &mut TestAppContext,
) {
    let app = Harness::open(cx).await;
    let state = app.dir.path().join("state.toml");
    std::fs::write(
        &state,
        "version = 3\n[palette]\nrecent = []\n[connections]\ncollapsed = [[\"Archive\"]]\n",
    )
    .unwrap();
    app.create(cx, in_folder("Orders", "Shop"), None).await;
    app.create(cx, in_folder("Catalog", "Shop"), None).await;
    app.create(cx, in_folder("Old", "Archive"), None).await;
    let billing = app
        .create(cx, profile("Billing", "billing.example.test"), None)
        .await;
    assert_eq!(
        app.outline(cx),
        [
            "▾ Archive (1)",
            "  Old",
            "▾ Shop (2)",
            "  Orders",
            "  Catalog",
            "Billing"
        ]
    );

    // What an earlier run collapsed is collapsed again.
    app.load_state(cx, &state).await;
    assert_eq!(
        app.outline(cx),
        [
            "▸ Archive (1)",
            "▾ Shop (2)",
            "  Orders",
            "  Catalog",
            "Billing"
        ]
    );
    assert_eq!(
        app.label(cx, "connection-folder-Archive").as_deref(),
        Some("Archive, folder, 1 connection, collapsed")
    );

    // Up and down move through folders and connections alike.
    app.focus_list(cx);
    assert_eq!(app.selected(cx), Some(billing), "just added");
    app.press(cx, "up up up up");
    assert_eq!(
        app.selection(cx),
        Some(Selection::Folder(folder("Archive")))
    );

    // Right expands, then moves in; left moves back out, then collapses.
    app.press(cx, "right");
    assert_eq!(app.outline(cx)[..2], ["▾ Archive (1)", "  Old"]);
    let saved = std::fs::read_to_string(&state).unwrap();
    assert!(!saved.contains("Archive"), "{saved}");
    app.press(cx, "right");
    assert!(matches!(app.selection(cx), Some(Selection::Connection(_))));
    assert_eq!(
        app.selected(cx).and_then(|id| app.folder_of(cx, &id)),
        Some(folder("Archive"))
    );
    app.press(cx, "left");
    assert_eq!(
        app.selection(cx),
        Some(Selection::Folder(folder("Archive")))
    );
    app.press(cx, "left");
    assert_eq!(app.outline(cx)[0], "▸ Archive (1)");
    let saved = std::fs::read_to_string(&state).unwrap();
    assert!(
        saved.contains("[connections]\ncollapsed = [\n    [\"Archive\"],\n]"),
        "{saved}"
    );

    // Enter opens and closes a folder, like a click.
    app.press(cx, "down enter");
    assert_eq!(app.outline(cx)[1], "▸ Shop (2)");
    app.press(cx, "enter");
    assert_eq!(app.outline(cx)[1], "▾ Shop (2)");
    app.click(cx, "connection-folder-Shop");
    assert_eq!(app.outline(cx)[1], "▸ Shop (2)");

    // While searching, the arrows move the cursor in the search field: "arcive", three steps
    // left, and "h" makes "archive".
    app.type_text(cx, "arcive");
    app.press(cx, "left left left");
    app.type_text(cx, "h");
    assert_eq!(app.outline(cx), ["▾ Archive (1)", "  Old"]);
    assert!(
        cx.update(|cx| crate::connections::folders::collapsed(cx))
            .contains(&folder("Shop")),
        "searching opens folders without forgetting they are collapsed"
    );
}

#[gpui_kit::test]
async fn folders_are_created_renamed_and_deleted_from_the_keyboard(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let orders = app.create(cx, in_folder("Orders", "Shop"), None).await;
    let catalog = app.create(cx, in_folder("Catalog", "Shop"), None).await;
    app.create(cx, profile("Billing", "billing.example.test"), None)
        .await;
    app.focus_list(cx);
    for action in [
        &NewFolder as &dyn gpui_kit::Action,
        &RenameFolder,
        &DeleteFolder,
        &MoveToFolder,
    ] {
        assert!(
            app.window(cx, |window, cx| window.is_action_available(action, cx)),
            "{} is in the command palette",
            action.name()
        );
    }

    // A new folder, named in a small dialog, is selected once it exists.
    app.press(cx, "secondary-alt-n");
    assert!(app.shows(cx, "folder-dialog"));
    assert!(app.focused(cx, "folder-name"));
    app.type_text(cx, "Archive");
    app.press(cx, "enter");
    assert!(!app.shows(cx, "folder-dialog"));
    assert_eq!(app.folders(cx), [folder("Archive"), folder("Shop")]);
    assert_eq!(app.outline(cx)[0], "▾ Archive (0)");
    assert_eq!(
        app.selection(cx),
        Some(Selection::Folder(folder("Archive")))
    );

    // A name that is taken, ignoring case, or empty keeps the dialog open and says why.
    app.focus_list(cx);
    app.press(cx, "secondary-alt-n");
    app.type_text(cx, "shop");
    app.press(cx, "enter");
    assert_eq!(
        app.label(cx, "folder-name-problem").as_deref(),
        Some("A folder named \"Shop\" already exists.")
    );
    app.press(cx, "secondary-a backspace");
    assert!(!app.shows(cx, "folder-name-problem"), "typing clears it");
    app.press(cx, "enter");
    assert_eq!(
        app.label(cx, "folder-name-problem").as_deref(),
        Some("Enter a name for the folder.")
    );
    app.press(cx, "escape");
    assert!(!app.shows(cx, "folder-dialog"));
    assert_eq!(app.folders(cx).len(), 2);

    // Shift-F2 renames the selected folder; its connections move along.
    app.focus_list(cx);
    app.press(cx, "down");
    assert_eq!(app.selection(cx), Some(Selection::Folder(folder("Shop"))));
    app.press(cx, "left");
    app.press(cx, "shift-f2");
    assert_eq!(app.value(cx, "folder-name").as_deref(), Some("Shop"));
    app.press(cx, "secondary-a");
    app.type_text(cx, "Clients");
    app.press(cx, "enter");
    assert_eq!(app.folders(cx), [folder("Archive"), folder("Clients")]);
    assert_eq!(app.folder_of(cx, &orders), Some(folder("Clients")));
    assert_eq!(app.folder_of(cx, &catalog), Some(folder("Clients")));
    assert_eq!(
        app.selection(cx),
        Some(Selection::Folder(folder("Clients")))
    );
    assert_eq!(app.outline(cx)[1], "▸ Clients (2)", "it stays collapsed");

    // F2, which edits a connection, renames a selected folder too.
    app.focus_list(cx);
    app.press(cx, "f2");
    assert_eq!(app.value(cx, "folder-name").as_deref(), Some("Clients"));
    app.press(cx, "escape");

    // Deleting a folder keeps its connections at the top level, and says so.
    app.focus_list(cx);
    app.press(cx, "secondary-alt-backspace");
    assert!(!app.shows(cx, "ok"), "nothing is lost: no confirmation");
    assert_eq!(app.folders(cx), [folder("Archive")]);
    assert_eq!(app.folder_of(cx, &orders), None);
    assert_eq!(app.folder_of(cx, &catalog), None);
    assert_eq!(app.profiles(cx).len(), 3);
    assert_eq!(
        app.label(cx, "connection-folder-deleted").as_deref(),
        Some("Deleted the folder \"Clients\". Its 2 connections moved to the top level.")
    );
    assert_eq!(
        app.outline(cx),
        ["▾ Archive (0)", "Orders", "Catalog", "Billing"]
    );
    assert!(
        cx.update(|cx| crate::connections::folders::collapsed(cx))
            .is_empty(),
        "a deleted folder is forgotten"
    );

    // The connection delete command deletes a selected folder as well.
    app.focus_list(cx);
    app.press(cx, "up");
    assert_eq!(
        app.selection(cx),
        Some(Selection::Folder(folder("Archive")))
    );
    app.press(cx, "secondary-shift-backspace");
    assert!(app.folders(cx).is_empty());
    assert_eq!(app.outline(cx), ["Orders", "Catalog", "Billing"]);
}

#[gpui_kit::test]
async fn connections_move_in_and_out_of_folders_with_the_picker(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let orders = app
        .create(cx, profile("Orders", "orders.example.test"), None)
        .await;
    app.create(cx, profile("Billing", "billing.example.test"), None)
        .await;
    app.create_folder(cx, "Clients").await;
    app.focus_list(cx);
    let list = app.list(cx);
    app.window(cx, |window, cx| {
        list.update(cx, |list, cx| list.select(&orders, window, cx))
    });
    app.render(cx);

    // The picker lists the top level, the folders and a new folder, and filters as one types.
    app.press(cx, "secondary-shift-m");
    assert!(app.shows(cx, "folder-picker"));
    app.type_text(cx, "cli");
    app.press(cx, "enter");
    assert!(!app.shows(cx, "folder-picker"));
    assert_eq!(app.folder_of(cx, &orders), Some(folder("Clients")));
    assert_eq!(app.outline(cx), ["▾ Clients (1)", "  Orders", "Billing"]);
    assert_eq!(app.selected(cx), Some(orders.clone()), "it stays selected");

    // A name no folder has creates that folder at once.
    app.focus_list(cx);
    app.press(cx, "secondary-shift-m");
    app.type_text(cx, "Archive");
    app.press(cx, "enter");
    assert_eq!(app.folders(cx), [folder("Archive"), folder("Clients")]);
    assert_eq!(app.folder_of(cx, &orders), Some(folder("Archive")));

    // "Top level" moves it out of any folder.
    app.focus_list(cx);
    app.press(cx, "secondary-shift-m");
    app.type_text(cx, "top");
    app.press(cx, "enter");
    assert_eq!(app.folder_of(cx, &orders), None);
    assert_eq!(
        app.outline(cx),
        ["▾ Archive (0)", "▾ Clients (0)", "Orders", "Billing"]
    );

    // "New folder…" asks for a name first.
    app.focus_list(cx);
    app.press(cx, "secondary-shift-m");
    app.press(cx, "down down down enter");
    assert!(!app.shows(cx, "folder-picker"));
    assert!(app.shows(cx, "folder-dialog"));
    app.type_text(cx, "Later");
    app.press(cx, "enter");
    assert_eq!(app.folder_of(cx, &orders), Some(folder("Later")));
    assert_eq!(app.selected(cx), Some(orders.clone()));
}

#[gpui_kit::test]
async fn search_shows_matches_under_their_folders(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    app.create(cx, in_folder("Orders", "Retail"), None).await;
    app.create(cx, in_folder("Catalog", "Retail"), None).await;
    app.create(cx, in_folder("Blog", "Internal"), None).await;
    app.create(cx, profile("Billing", "billing.example.test"), None)
        .await;
    app.create_folder(cx, "Archive").await;
    cx.update(|cx| crate::connections::folders::set_collapsed(&folder("Retail"), true, cx));
    app.render(cx);
    assert_eq!(
        app.outline(cx),
        [
            "▾ Archive (0)",
            "▾ Internal (1)",
            "  Blog",
            "▸ Retail (2)",
            "Billing"
        ]
    );

    app.focus_list(cx);
    app.type_text(cx, "cat");
    assert_eq!(app.outline(cx), ["▾ Retail (1)", "  Catalog"]);
    assert_eq!(app.shown_names(cx), ["Catalog"]);

    // A folder's name shows the whole folder, also an empty one.
    app.press(cx, "secondary-a");
    app.type_text(cx, "retail");
    assert_eq!(app.outline(cx), ["▾ Retail (2)", "  Orders", "  Catalog"]);
    app.press(cx, "secondary-a");
    app.type_text(cx, "arch");
    assert_eq!(app.outline(cx), ["▾ Archive (0)"]);
    app.press(cx, "secondary-a");
    app.type_text(cx, "nothing like it");
    assert!(app.outline(cx).is_empty());
    assert_eq!(
        app.label(cx, "connection-list-empty").as_deref(),
        Some("No matching connections")
    );

    app.press(cx, "secondary-a backspace");
    assert_eq!(app.outline(cx)[3], "▸ Retail (2)", "collapsed again");
}

#[gpui_kit::test]
async fn the_form_puts_a_connection_in_a_folder_and_duplicates_keep_it(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    app.create_folder(cx, "Clients").await;

    // A new connection starts in the folder selected in the list.
    app.focus_list(cx);
    assert_eq!(
        app.selection(cx),
        Some(Selection::Folder(folder("Clients")))
    );
    app.press(cx, "secondary-shift-n");
    assert_eq!(
        app.value(cx, "connection-field-folder").as_deref(),
        Some("Clients")
    );
    app.type_text(cx, "postgresql://app@db.example.test/shop");
    app.press(cx, "secondary-s");
    let profiles = app.profiles(cx);
    let [(id, saved)] = profiles.as_slice() else {
        panic!("one profile saved: {profiles:?}")
    };
    assert_eq!(saved.folder, Some(folder("Clients")));
    assert_eq!(app.selected(cx).as_ref(), Some(id));

    // Duplicating keeps the folder.
    app.focus_list(cx);
    app.press(cx, "secondary-d");
    let profiles = app.profiles(cx);
    assert_eq!(profiles.len(), 2);
    assert_eq!(profiles[1].1.folder, Some(folder("Clients")));
    assert_eq!(
        app.outline(cx),
        [
            "▾ Clients (2)",
            "  app@db.example.test/shop",
            "  app@db.example.test/shop (copy)"
        ]
    );

    // Editing moves it into another folder, created on the way, or out of any.
    app.focus_list(cx);
    app.press(cx, "f2");
    assert_eq!(
        app.value(cx, "connection-field-folder").as_deref(),
        Some("Clients")
    );
    app.window(cx, |window, cx| {
        window.click(element("connection-field-folder"), cx)
    });
    app.press(cx, "secondary-a");
    app.type_text(cx, "Staging");
    app.press(cx, "secondary-s");
    let copy = profiles[1].0.clone();
    assert_eq!(app.folder_of(cx, &copy), Some(folder("Staging")));
    assert_eq!(app.folders(cx), [folder("Clients"), folder("Staging")]);

    app.window(cx, |window, cx| open_editor(Some(copy.clone()), window, cx));
    app.render(cx);
    app.window(cx, |window, cx| {
        window.click(element("connection-field-folder"), cx)
    });
    app.press(cx, "secondary-a backspace secondary-s");
    assert_eq!(app.folder_of(cx, &copy), None);
}

#[gpui_kit::test]
async fn profiles_from_before_folders_load_at_the_top_level(cx: &mut TestAppContext) {
    let app = Harness::open_with(cx, |path| {
        std::fs::write(
            path,
            "version = 1\n\n[[connection]]\nid = \"a\"\nname = \"Shop\"\nhost = \"db.test\"\n\
             port = 5432\nsave_password = false\n",
        )
        .unwrap();
    })
    .await;
    assert_eq!(app.outline(cx), ["Shop"]);
    assert!(app.folders(cx).is_empty());
}

#[gpui_kit::test]
async fn the_scrollbar_leaves_the_end_of_each_folder_free(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    for i in 0..20 {
        let name = format!("Client {i:02}");
        app.create(cx, in_folder(&format!("Shop {i:02}"), &name), None)
            .await;
    }
    assert_eq!(app.outline(cx).len(), 40);

    let checked = app.window(cx, |window, _| {
        crate::list_gutter::assert_rows_clear_the_scrollbar(window, list::ROWS, list::ROWS)
    });
    assert!(
        (5..40).contains(&checked),
        "{checked} rows checked: the list scrolls"
    );
}

mod drag {
    //! Moving connections into and out of folders with the mouse.

    use gpui_kit::{
        Bounds, InputEvent as _, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
        MouseUpEvent, Pixels, Point, point, px,
    };
    use sextant_store::profiles::{PROFILES_FILE, ProfileStore};

    use super::*;
    use crate::connections::list::{DROP_TOP_LEVEL, PREVIEW_GAP};
    use crate::connections::tree::DropTarget;

    fn row_id(id: &ProfileId) -> String {
        format!("connection-{id}")
    }

    impl Harness {
        fn bounds(&self, cx: &mut TestAppContext, id: &str) -> Bounds<Pixels> {
            self.window(cx, |window, _| window.find(element(id)).bounds())
        }

        /// The empty space below the last row, `id`.
        fn below(&self, cx: &mut TestAppContext, id: &str) -> Point<Pixels> {
            let last = self.bounds(cx, id);
            let rows = self.bounds(cx, list::ROWS);
            let below = point(last.center().x, last.bottom() + px(20.));
            assert!(rows.contains(&below), "{below:?} is inside {rows:?}");
            below
        }

        fn mouse(&self, cx: &mut TestAppContext, event: gpui_kit::PlatformInput) {
            self.window(cx, |window, cx| {
                window.dispatch_event(event, cx);
                window.render_frame(cx);
            });
            self.render(cx);
        }

        /// Presses the mouse on the middle of `from` and moves it in steps to `to`, without
        /// letting go.
        fn drag_start(&self, cx: &mut TestAppContext, from: &str, to: Point<Pixels>) {
            let from = self.bounds(cx, from).center();
            self.drag_start_at(cx, from, to);
        }

        /// Presses the mouse at `from` and moves it in steps to `to`, without letting go.
        fn drag_start_at(&self, cx: &mut TestAppContext, from: Point<Pixels>, to: Point<Pixels>) {
            self.mouse(
                cx,
                MouseMoveEvent {
                    position: from,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                }
                .to_platform_input(),
            );
            self.mouse(
                cx,
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: from,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
            );
            for step in 1..=4 {
                let fraction = step as f32 / 4.;
                self.drag_move(
                    cx,
                    point(
                        from.x + (to.x - from.x) * fraction,
                        from.y + (to.y - from.y) * fraction,
                    ),
                );
            }
        }

        fn drag_move(&self, cx: &mut TestAppContext, to: Point<Pixels>) {
            self.mouse(
                cx,
                MouseMoveEvent {
                    position: to,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                }
                .to_platform_input(),
            );
        }

        fn release(&self, cx: &mut TestAppContext, at: Point<Pixels>) {
            self.mouse(
                cx,
                MouseUpEvent {
                    button: MouseButton::Left,
                    position: at,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }
                .to_platform_input(),
            );
        }

        /// Drags the row `from` to `to` and drops it there.
        fn drag_to(&self, cx: &mut TestAppContext, from: &str, to: Point<Pixels>) {
            self.drag_start(cx, from, to);
            self.release(cx, to);
        }

        fn center(&self, cx: &mut TestAppContext, id: &str) -> Point<Pixels> {
            self.bounds(cx, id).center()
        }

        fn drop_target(&self, cx: &mut TestAppContext) -> Option<DropTarget> {
            let list = self.list(cx);
            cx.update(|cx| list.read(cx).drop_target(cx))
        }

        /// The folder of `id` in the profile file, read again as at the next start.
        fn saved_folder(&self, id: &ProfileId) -> Option<FolderPath> {
            let store =
                ProfileStore::open(self.dir.path().join(PROFILES_FILE), FakeKeychain::default())
                    .unwrap();
            store.get(id).unwrap().folder.clone()
        }
    }

    #[gpui_kit::test]
    async fn connections_are_dragged_into_between_and_out_of_folders(cx: &mut TestAppContext) {
        let app = Harness::open(cx).await;
        let orders = app
            .create(cx, profile("Orders", "orders.example.test"), None)
            .await;
        let billing = app
            .create(cx, profile("Billing", "billing.example.test"), None)
            .await;
        let blog = app.create(cx, in_folder("Blog", "Internal"), None).await;
        app.create_folder(cx, "Clients").await;
        cx.update(|cx| crate::connections::folders::set_collapsed(&folder("Clients"), true, cx));
        app.render(cx);
        assert_eq!(
            app.outline(cx),
            [
                "▸ Clients (0)",
                "▾ Internal (1)",
                "  Blog",
                "Orders",
                "Billing"
            ]
        );

        // Onto a collapsed folder: in it goes, and the folder opens to show it, selected.
        let clients = app.center(cx, "connection-folder-Clients");
        app.drag_to(cx, &row_id(&orders), clients);
        assert_eq!(app.folder_of(cx, &orders), Some(folder("Clients")));
        assert_eq!(app.saved_folder(&orders), Some(folder("Clients")));
        assert_eq!(
            app.outline(cx),
            [
                "▾ Clients (1)",
                "  Orders",
                "▾ Internal (1)",
                "  Blog",
                "Billing"
            ]
        );
        assert_eq!(app.selected(cx), Some(orders.clone()));
        assert_eq!(app.drop_target(cx), None, "the drag is over");

        // Onto a connection in another folder: into that folder.
        let blog_row = app.center(cx, &row_id(&blog));
        app.drag_to(cx, &row_id(&orders), blog_row);
        assert_eq!(app.folder_of(cx, &orders), Some(folder("Internal")));
        assert_eq!(app.saved_folder(&orders), Some(folder("Internal")));
        assert_eq!(app.selected(cx), Some(orders.clone()));

        // Onto a connection at the top level: out of the folder.
        let billing_row = app.center(cx, &row_id(&billing));
        app.drag_to(cx, &row_id(&orders), billing_row);
        assert_eq!(app.folder_of(cx, &orders), None);
        assert_eq!(app.saved_folder(&orders), None);
        assert_eq!(
            app.outline(cx),
            [
                "▾ Clients (0)",
                "▾ Internal (1)",
                "  Blog",
                "Orders",
                "Billing"
            ]
        );

        // Onto the empty space below the list: out of the folder too.
        let below = app.below(cx, &row_id(&billing));
        app.drag_to(cx, &row_id(&blog), below);
        assert_eq!(app.folder_of(cx, &blog), None);
        assert_eq!(app.saved_folder(&blog), None);
        assert_eq!(app.selected(cx), Some(blog.clone()));
        let opened = cx.update(|cx| manager(cx).read(cx).state(&blog).is_some());
        assert!(!opened, "a drop opens nothing");
    }

    #[gpui_kit::test]
    async fn the_drop_target_is_highlighted_and_esc_or_the_same_place_change_nothing(
        cx: &mut TestAppContext,
    ) {
        let app = Harness::open(cx).await;
        let orders = app.create(cx, in_folder("Orders", "Shop"), None).await;
        let catalog = app.create(cx, in_folder("Catalog", "Shop"), None).await;
        let billing = app
            .create(cx, profile("Billing", "billing.example.test"), None)
            .await;
        app.create_folder(cx, "Archive").await;
        let saved = std::fs::read_to_string(app.dir.path().join(PROFILES_FILE)).unwrap();

        // While dragging, what would receive the connection is the drop target, and the top
        // level outlines the list. Its own folder receives nothing.
        let archive = app.center(cx, "connection-folder-Archive");
        app.drag_start(cx, &row_id(&orders), archive);
        assert!(app.shows(cx, "connection-drag-preview"));
        assert_eq!(
            app.drop_target(cx),
            Some(DropTarget::Folder(folder("Archive")))
        );
        assert!(!app.shows(cx, DROP_TOP_LEVEL));
        let catalog_row = app.center(cx, &row_id(&catalog));
        app.drag_move(cx, catalog_row);
        assert_eq!(app.drop_target(cx), None);
        let below = app.below(cx, &row_id(&billing));
        app.drag_move(cx, below);
        assert_eq!(app.drop_target(cx), Some(DropTarget::TopLevel));
        assert!(app.shows(cx, DROP_TOP_LEVEL));

        // Esc cancels: nothing is highlighted, and letting go moves nothing.
        app.press(cx, "escape");
        assert_eq!(app.drop_target(cx), None);
        assert!(!app.shows(cx, DROP_TOP_LEVEL));
        assert!(!app.shows(cx, "connection-drag-preview"));
        app.release(cx, below);
        assert_eq!(app.folder_of(cx, &orders), Some(folder("Shop")));

        // Dropped beside itself, in its own folder: nothing changes, nothing is written.
        app.drag_to(cx, &row_id(&orders), catalog_row);
        assert_eq!(app.folder_of(cx, &orders), Some(folder("Shop")));
        // Let go outside the list: nothing either.
        let outside = point(app.bounds(cx, list::ROWS).right() + px(40.), below.y);
        app.drag_to(cx, &row_id(&orders), outside);
        assert_eq!(app.folder_of(cx, &orders), Some(folder("Shop")));
        assert_eq!(app.drop_target(cx), None);
        assert_eq!(
            std::fs::read_to_string(app.dir.path().join(PROFILES_FILE)).unwrap(),
            saved
        );
    }

    #[gpui_kit::test]
    async fn the_drag_preview_follows_the_pointer_wherever_the_row_was_grabbed(
        cx: &mut TestAppContext,
    ) {
        let app = Harness::open(cx).await;
        let orders = app
            .create(cx, profile("Orders", "orders.example.test"), None)
            .await;
        let billing = app
            .create(cx, profile("Billing", "billing.example.test"), None)
            .await;
        app.create_folder(cx, "Archive").await;
        let row = app.bounds(cx, &row_id(&orders));
        // A folder and a connection that would receive the drop, the preview following the
        // pointer from one to the other.
        let targets = [
            app.bounds(cx, "connection-folder-Archive"),
            app.bounds(cx, &row_id(&billing)),
        ];
        let left_end = point(row.left() + px(4.), row.center().y);
        let right_end = point(row.right() - px(4.), row.center().y);
        assert!(
            right_end.x - left_end.x > px(100.),
            "the row is wide: {row:?}"
        );

        for grab in [left_end, right_end] {
            app.drag_start_at(cx, grab, targets[0].center());
            for target in targets {
                let pointer = point(target.left() + px(24.), target.center().y);
                app.drag_move(cx, pointer);
                let preview = app.bounds(cx, "connection-drag-preview");
                let off = preview.origin - (pointer + PREVIEW_GAP);
                assert!(
                    off.x.abs() < px(1.) && off.y.abs() < px(1.),
                    "grabbed at {grab:?}: the preview {preview:?} sits {PREVIEW_GAP:?} from the \
                     pointer {pointer:?}"
                );
                assert!(
                    !preview.intersects(&target) && !preview.contains(&pointer),
                    "grabbed at {grab:?}: the preview {preview:?} leaves the drop target \
                     {target:?} in view"
                );
            }
            app.press(cx, "escape");
            app.release(cx, grab);
        }
        assert_eq!(app.folder_of(cx, &orders), None);
    }

    #[gpui_kit::test]
    async fn connections_are_not_dragged_while_searching(cx: &mut TestAppContext) {
        let app = Harness::open(cx).await;
        let orders = app
            .create(cx, profile("Orders", "orders.example.test"), None)
            .await;
        app.create(cx, in_folder("Old orders", "Archive"), None)
            .await;
        app.focus_list(cx);
        app.type_text(cx, "orders");
        assert_eq!(app.outline(cx), ["▾ Archive (1)", "  Old orders", "Orders"]);

        let archive = app.center(cx, "connection-folder-Archive");
        app.drag_to(cx, &row_id(&orders), archive);
        assert_eq!(app.folder_of(cx, &orders), None);
        assert!(!app.shows(cx, "connection-drag-preview"));
    }
}
