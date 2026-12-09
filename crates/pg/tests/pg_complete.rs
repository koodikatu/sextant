//! Completion against a real server: names are quoted exactly as the server needs, the search
//! path is the one the user's sessions get, and suggestions come from a schema model loaded
//! by the introspector. Runs against every supported major version.

use sextant_core::schema::{Oid, Page, PageRequest, Schema};
use sextant_pg::complete::{self, SchemaIndex, SchemaObjects, SuggestionKind};
use sextant_pg::test_support::TestDatabase;
use sextant_pg::{Connection, Introspector, Operation, QueryError, Runtime};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

/// A database with some synthetic tables, and a connection to it.
struct Fixture {
    db: TestDatabase,
    admin: tokio_postgres::Client,
    runtime: Runtime,
    connection: Connection,
}

impl Fixture {
    async fn new(sql: &str) -> TestResult<Self> {
        let db = TestDatabase::create().await?;
        let admin = db.connect().await?;
        admin.batch_execute(sql).await?;
        let runtime = Runtime::new()?;
        let connection = runtime.connect(db.connect_params()).await?;
        Ok(Self {
            db,
            admin,
            runtime,
            connection,
        })
    }

    fn introspector(&self) -> Introspector {
        self.connection.introspector()
    }
}

async fn all_pages<T>(
    load: impl Fn(PageRequest) -> Operation<Page<T>, QueryError>,
) -> Result<Vec<T>, QueryError> {
    let mut items = Vec::new();
    let mut request = Some(PageRequest::first(10_000));
    while let Some(current) = request {
        let page = load(current).await?;
        request = page.next_request(10_000);
        items.extend(page.items);
    }
    Ok(items)
}

/// Loads what completion needs up front, as the editor does: the search path, the schemas,
/// and the objects of the searched schemas.
async fn load_index(introspector: &Introspector) -> TestResult<SchemaIndex> {
    let mut index = SchemaIndex::new(introspector.search_path().await?);
    let schemas: Vec<Schema> = all_pages(|page| introspector.schemas(page)).await?;
    index.set_schemas(&schemas);
    for oid in index.searched_schemas() {
        load_schema(introspector, &mut index, oid).await?;
    }
    Ok(index)
}

async fn load_schema(
    introspector: &Introspector,
    index: &mut SchemaIndex,
    oid: Oid,
) -> TestResult<()> {
    let tables = all_pages(|page| introspector.tables(oid, page)).await?;
    let views = all_pages(|page| introspector.views(oid, page)).await?;
    let matviews = all_pages(|page| introspector.materialized_views(oid, page)).await?;
    let functions = all_pages(|page| introspector.functions(oid, page)).await?;
    index.set_objects(
        oid,
        SchemaObjects::new(&tables, &views, &matviews, &functions),
    );
    Ok(())
}

/// Completes at the `|` in `marked`, loading what the index reports missing first, as the
/// editor does.
async fn complete_at(
    introspector: &Introspector,
    index: &mut SchemaIndex,
    marked: &str,
) -> TestResult<complete::Completions> {
    let cursor = marked.find('|').ok_or("no cursor")?;
    let text = marked.replacen('|', "", 1);
    for _ in 0..3 {
        let completions = complete::complete(index, &text, cursor, 100).ok_or("nothing")?;
        if completions.missing_columns.is_empty() && completions.missing_schemas.is_empty() {
            return Ok(completions);
        }
        for oid in completions.missing_schemas {
            load_schema(introspector, index, oid).await?;
        }
        for oid in completions.missing_columns {
            let columns = introspector.columns(oid).await?;
            index.set_columns(oid, &columns);
        }
    }
    Err("completion kept asking for more".into())
}

fn labels(completions: &complete::Completions) -> Vec<&str> {
    completions
        .suggestions
        .iter()
        .map(|s| s.label.as_str())
        .collect()
}

#[tokio::test]
async fn names_are_quoted_exactly_as_the_server_quotes_them() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    let rows = client
        .query(
            "SELECT word, catcode::text, quote_ident(word) FROM pg_get_keywords()",
            &[],
        )
        .await
        .unwrap();
    assert!(rows.len() > 400);
    let version: i32 = client
        .query_one("SELECT current_setting('server_version_num')::int", &[])
        .await
        .unwrap()
        .get(0);
    for row in rows {
        let word: String = row.get(0);
        let category: String = row.get(1);
        let quoted: String = row.get(2);
        // Names are quoted when any supported server needs it, so on an older server a few
        // key words that it has as unreserved are quoted too.
        let newer = complete::RESERVED_SINCE_17.contains(&word.as_str());
        assert_eq!(
            complete::is_quoted_keyword(&word),
            category != "U" || newer,
            "category of {word}"
        );
        if newer && version >= 170_000 {
            assert_ne!(category, "U", "{word} is reserved since 17");
        }
        if category == "U" && newer {
            assert_eq!(quoted, word, "{word} needs no quotes on this server");
            assert_eq!(complete::quote_identifier(&word), format!("\"{word}\""));
        } else {
            assert_eq!(complete::quote_identifier(&word), quoted, "quoting {word}");
        }
    }
    for name in [
        "orders",
        "Orders",
        "order items",
        "_x1",
        "1x",
        "a$b",
        "say \"hi\"",
        "café",
        "ÉTÉ",
        "x-y",
    ] {
        let quoted: String = client
            .query_one("SELECT quote_ident($1)", &[&name])
            .await
            .unwrap()
            .get(0);
        assert_eq!(complete::quote_identifier(name), quoted, "quoting {name}");
    }
}

#[tokio::test]
async fn the_search_path_is_the_one_the_users_sessions_get() {
    let fixture = Fixture::new("CREATE SCHEMA sales; CREATE SCHEMA \"Mixed Case\"")
        .await
        .unwrap();
    let user = fixture.db.connect_params().user;
    assert_eq!(
        fixture.introspector().search_path().await.unwrap(),
        [user.as_str(), "public"]
    );
    fixture
        .admin
        .batch_execute(&format!(
            "ALTER DATABASE {} SET search_path = Sales, \"Mixed Case\", \"$user\", public",
            complete::quote_identifier(fixture.db.name())
        ))
        .await
        .unwrap();
    // A new connection gets the database's setting, and the metadata session's own
    // `search_path` doesn't change what is reported.
    let connection = fixture
        .runtime
        .connect(fixture.db.connect_params())
        .await
        .unwrap();
    let introspector = connection.introspector();
    introspector.schemas(PageRequest::default()).await.unwrap();
    assert_eq!(
        introspector.search_path().await.unwrap(),
        ["sales", "Mixed Case", user.as_str(), "public"]
    );
}

#[tokio::test]
async fn suggestions_come_from_the_loaded_catalog() {
    let fixture = Fixture::new(
        r#"
        CREATE TABLE public.orders (id bigint, customer_id integer, placed_at timestamptz);
        CREATE TABLE public.customers (id integer, "Full Name" text, email text);
        CREATE TABLE public."Order Items" (order_id bigint, sku text);
        CREATE TABLE public."order" (n integer);
        CREATE VIEW public.big_orders AS SELECT * FROM public.orders WHERE id > 100;
        CREATE SCHEMA archive;
        CREATE TABLE archive.old_orders (id bigint, archived_on date);
        CREATE FUNCTION public.order_total(bigint) RETURNS numeric LANGUAGE sql
            AS 'SELECT 0::numeric';
        "#,
    )
    .await
    .unwrap();
    let introspector = fixture.introspector();
    let mut index = load_index(&introspector).await.unwrap();

    // Tables of the search path, with names quoted where they must be.
    let found = complete_at(&introspector, &mut index, "SELECT * FROM ord|")
        .await
        .unwrap();
    assert_eq!(labels(&found)[..3], ["order", "orders", "Order Items"]);
    assert!(labels(&found).contains(&"big_orders"));
    // Functions don't go where a table does.
    assert!(!labels(&found).contains(&"order_total"));
    // Every inserted name means that table to the server.
    for suggestion in &found.suggestions {
        if suggestion.kind == SuggestionKind::Table || suggestion.kind == SuggestionKind::View {
            fixture
                .admin
                .simple_query(&format!("SELECT * FROM {} LIMIT 0", suggestion.insert))
                .await
                .unwrap_or_else(|err| panic!("{}: {err}", suggestion.insert));
        }
    }

    // Columns after an alias, loaded when first needed.
    let found = complete_at(
        &introspector,
        &mut index,
        "SELECT c.| FROM orders o JOIN customers c ON c.id = o.customer_id",
    )
    .await
    .unwrap();
    assert_eq!(labels(&found), ["id", "Full Name", "email"]);
    assert_eq!(found.suggestions[1].insert, "\"Full Name\"");
    assert_eq!(found.suggestions[0].detail.as_deref(), Some("integer"));

    // Columns in WHERE, of every table in scope.
    let found = complete_at(
        &introspector,
        &mut index,
        "SELECT * FROM orders o JOIN customers c ON true WHERE pl|",
    )
    .await
    .unwrap();
    assert_eq!(labels(&found)[0], "placed_at");

    // A schema not on the search path loads when named.
    let found = complete_at(&introspector, &mut index, "SELECT * FROM archive.|")
        .await
        .unwrap();
    assert_eq!(labels(&found), ["old_orders"]);
    let found = complete_at(
        &introspector,
        &mut index,
        "SELECT a.| FROM archive.old_orders a",
    )
    .await
    .unwrap();
    assert_eq!(labels(&found), ["id", "archived_on"]);

    // Functions of the search path, the user's and the built-in ones.
    let found = complete_at(&introspector, &mut index, "SELECT order_t| FROM orders")
        .await
        .unwrap();
    assert_eq!(labels(&found)[0], "order_total");
    assert_eq!(found.suggestions[0].detail.as_deref(), Some("numeric"));
    let found = complete_at(&introspector, &mut index, "SELECT coun| FROM orders")
        .await
        .unwrap();
    assert_eq!(labels(&found)[0], "count");
    assert_eq!(found.suggestions[0].kind, SuggestionKind::Aggregate);
}

#[tokio::test]
async fn completes_among_ten_thousand_tables() {
    const TABLES: usize = 10_000;
    let fixture = Fixture::new("SELECT 1").await.unwrap();
    // Committing every thousand tables keeps the lock table from filling up.
    fixture
        .admin
        .batch_execute(&format!(
            "DO $$
             BEGIN
                 FOR i IN 1..{TABLES} LOOP
                     EXECUTE format('CREATE TABLE public.t%s (id int, v%s text)',
                                    lpad(i::text, 5, '0'), i);
                     IF i % 1000 = 0 THEN COMMIT; END IF;
                 END LOOP;
             END $$"
        ))
        .await
        .unwrap();
    let introspector = fixture.introspector();
    let mut index = load_index(&introspector).await.unwrap();

    let found = complete_at(&introspector, &mut index, "SELECT * FROM t0999|")
        .await
        .unwrap();
    assert_eq!(labels(&found)[0], "t09990");
    let found = complete_at(&introspector, &mut index, "SELECT x.| FROM t04242 x")
        .await
        .unwrap();
    assert_eq!(labels(&found), ["id", "v4242"]);
}
