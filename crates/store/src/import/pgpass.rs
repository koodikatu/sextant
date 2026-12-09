//! The libpq password file, `~/.pgpass`: `hostname:port:database:username:password` per line.

use std::fs;
use std::io;
use std::path::Path;

use sextant_core::connection::DEFAULT_PORT;
use sextant_core::secret::Secret;

use super::{Import, ImportedProfile, SkipReason, Skipped, build_profile};

/// One of the first four fields of a `.pgpass` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PgpassField {
    /// `*`: matches anything.
    Any,
    /// A literal value.
    Value(String),
}

/// One line of a `.pgpass` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PgpassEntry {
    /// The host name.
    pub host: PgpassField,
    /// The port.
    pub port: PgpassField,
    /// The database.
    pub database: PgpassField,
    /// The user name.
    pub user: PgpassField,
    /// The password.
    pub password: Secret,
}

/// A parsed `.pgpass` file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PgpassFile {
    /// The entries, in file order, with the line each one is on.
    pub entries: Vec<(usize, PgpassEntry)>,
    /// Lines that are neither entries, comments nor blank: libpq ignores them.
    pub malformed_lines: Vec<usize>,
}

impl PgpassFile {
    /// Parses a `.pgpass` file the way libpq reads it.
    ///
    /// Lines starting with `#` and blank lines are comments. In each field, `\` escapes the
    /// next character, so `\:` is a colon and `\\` a backslash. A field that is exactly `*`
    /// matches anything. The password ends at the next unescaped `:` or the end of the line.
    pub fn parse(text: &str) -> Self {
        let mut file = Self::default();
        for (index, line) in text.lines().enumerate() {
            let number = index + 1;
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            match parse_line(line) {
                Some(entry) => file.entries.push((number, entry)),
                None => file.malformed_lines.push(number),
            }
        }
        file
    }
}

fn parse_line(line: &str) -> Option<PgpassEntry> {
    let mut chars = line.chars();
    let mut field = || -> Option<PgpassField> {
        let mut value = String::new();
        let mut escaped_any = false;
        loop {
            match chars.next()? {
                ':' => break,
                '\\' => {
                    escaped_any = true;
                    value.push(chars.next()?);
                }
                c => value.push(c),
            }
        }
        Some(if value == "*" && !escaped_any {
            PgpassField::Any
        } else {
            PgpassField::Value(value)
        })
    };
    let host = field()?;
    let port = field()?;
    let database = field()?;
    let user = field()?;

    let mut password = String::new();
    while let Some(c) = chars.next() {
        match c {
            ':' => break,
            '\\' => password.push(chars.next().unwrap_or('\\')),
            c => password.push(c),
        }
    }
    Some(PgpassEntry {
        host,
        port,
        database,
        user,
        password: Secret::new(password),
    })
}

/// Turns `.pgpass` entries into profiles, one per entry that names a host and a user.
///
/// An entry for any port (`*`) uses port 5432; one for any database uses libpq's default
/// database. Entries for any host or any user are skipped, as are malformed lines.
pub fn import_pgpass(file: &PgpassFile) -> Import {
    let mut import = Import::default();
    import
        .skipped
        .extend(file.malformed_lines.iter().map(|&line| Skipped {
            line,
            reason: SkipReason::Malformed,
        }));
    for (line, entry) in &file.entries {
        let skip = |reason| Skipped {
            line: *line,
            reason,
        };
        let (PgpassField::Value(host), PgpassField::Value(user)) = (&entry.host, &entry.user)
        else {
            let reason = if entry.host == PgpassField::Any {
                SkipReason::AnyHost
            } else {
                SkipReason::AnyUser
            };
            import.skipped.push(skip(reason));
            continue;
        };
        let value = |field: &PgpassField, default: &str| match field {
            PgpassField::Any => default.to_owned(),
            PgpassField::Value(value) => value.clone(),
        };
        let params = [
            ("host".to_owned(), host.clone()),
            (
                "port".to_owned(),
                value(&entry.port, &DEFAULT_PORT.to_string()),
            ),
            ("dbname".to_owned(), value(&entry.database, "")),
            ("user".to_owned(), user.clone()),
        ];
        match build_profile(None, params) {
            Ok(profile) => import.profiles.push(ImportedProfile {
                password: Some(entry.password.clone()),
                ..profile
            }),
            Err(err) => import.skipped.push(skip(SkipReason::Invalid(err))),
        }
    }
    import.skipped.sort_by_key(|skipped| skipped.line);
    import
}

/// Reads and imports the `.pgpass` file at `path`. The file is only read.
pub fn import_pgpass_file(path: &Path) -> io::Result<Import> {
    let text = fs::read_to_string(path)?;
    Ok(import_pgpass(&PgpassFile::parse(&text)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::ImportError;
    use proptest::prelude::*;

    fn value(text: &str) -> PgpassField {
        PgpassField::Value(text.into())
    }

    #[test]
    fn parses_like_libpq() {
        let text = "\
# comment
db.test:5432:shop:app:pw1

*:*:*:admin:pw2\r
h\\:x:5433:\\*:u\\\\:p\\:w:ignored
broken:line
h:1:d:u:trailing\\
h:1:d:u:
";
        let file = PgpassFile::parse(text);
        assert_eq!(file.malformed_lines, [6]);
        let entries: Vec<_> = file
            .entries
            .iter()
            .map(|(line, e)| (*line, e.clone()))
            .collect();
        assert_eq!(entries.len(), 5);
        assert_eq!(
            entries[0],
            (
                2,
                PgpassEntry {
                    host: value("db.test"),
                    port: value("5432"),
                    database: value("shop"),
                    user: value("app"),
                    password: Secret::new("pw1"),
                }
            )
        );
        let any = &entries[1].1;
        assert_eq!(
            (&any.host, &any.port, &any.database, &any.user),
            (
                &PgpassField::Any,
                &PgpassField::Any,
                &PgpassField::Any,
                &value("admin")
            )
        );
        assert_eq!(any.password, Secret::new("pw2"));
        let escaped = &entries[2].1;
        assert_eq!(escaped.host, value("h:x"));
        assert_eq!(escaped.database, value("*"), "an escaped star is literal");
        assert_eq!(escaped.user, value("u\\"));
        assert_eq!(escaped.password, Secret::new("p:w"));
        assert_eq!(entries[3].1.password, Secret::new("trailing\\"));
        assert_eq!(entries[4].1.password, Secret::new(""));
    }

    #[test]
    fn imports_entries_that_name_a_host_and_user() {
        let file = PgpassFile::parse(
            "db.test:6432:shop:app:pw1\n*:5432:shop:app:pw2\nh:*:*:*:pw3\nh:*:*:app:pw4\nh:port:d:u:pw5\nbad\n",
        );
        let import = import_pgpass(&file);
        assert_eq!(import.profiles.len(), 2);
        let first = &import.profiles[0];
        assert_eq!(first.profile.name, "app@db.test:6432/shop");
        assert_eq!(first.profile.port, 6432);
        assert_eq!(first.password, Some(Secret::new("pw1")));
        let second = &import.profiles[1];
        assert_eq!(second.profile.port, DEFAULT_PORT);
        assert!(second.profile.database.is_empty());
        assert_eq!(second.password, Some(Secret::new("pw4")));

        let skipped: Vec<_> = import
            .skipped
            .iter()
            .map(|s| (s.line, s.reason.clone()))
            .collect();
        assert_eq!(
            skipped,
            [
                (2, SkipReason::AnyHost),
                (3, SkipReason::AnyUser),
                (
                    5,
                    SkipReason::Invalid(ImportError::InvalidPort("port".into()))
                ),
                (6, SkipReason::Malformed),
            ]
        );
    }

    #[test]
    fn reads_files_without_changing_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".pgpass");
        let text = "db.test:5432:shop:app:pw\n";
        fs::write(&path, text).unwrap();
        let import = import_pgpass_file(&path).unwrap();
        assert_eq!(import.profiles.len(), 1);
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert!(import_pgpass_file(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn parsed_entries_never_show_the_password() {
        let file = PgpassFile::parse("h:1:d:u:hunter2\n");
        let shown = format!("{file:?} {:?}", import_pgpass(&file));
        assert!(!shown.contains("hunter2"), "{shown}");
    }

    fn escape(value: &str) -> String {
        value.replace('\\', "\\\\").replace(':', "\\:")
    }

    fn field() -> impl Strategy<Value = PgpassField> {
        prop_oneof![
            1 => Just(PgpassField::Any),
            4 => "[^\\r\\n]{0,12}".prop_map(PgpassField::Value),
        ]
    }

    fn write_field(field: &PgpassField) -> String {
        match field {
            PgpassField::Any => String::from("*"),
            PgpassField::Value(v) if v == "*" => String::from("\\*"),
            // A leading `#` would make the line a comment.
            PgpassField::Value(v) if v.starts_with('#') => format!("\\{}", escape(v)),
            PgpassField::Value(v) => escape(v),
        }
    }

    proptest! {
        #[test]
        fn entries_round_trip(
            entries in proptest::collection::vec(
                (field(), field(), field(), field(), "[^\\r\\n]{0,20}"),
                0..6,
            ),
        ) {
            let text: String = entries
                .iter()
                .map(|(host, port, db, user, password)| {
                    format!(
                        "{}:{}:{}:{}:{}\n",
                        write_field(host),
                        write_field(port),
                        write_field(db),
                        write_field(user),
                        escape(password),
                    )
                })
                .collect();
            let file = PgpassFile::parse(&text);
            prop_assert!(file.malformed_lines.is_empty());
            let parsed: Vec<_> = file.entries.into_iter().map(|(_, entry)| entry).collect();
            let expected: Vec<_> = entries
                .into_iter()
                .map(|(host, port, database, user, password)| PgpassEntry {
                    host,
                    port,
                    database,
                    user,
                    password: Secret::new(password),
                })
                .collect();
            prop_assert_eq!(parsed, expected);
        }

        #[test]
        fn parsing_never_panics(text in "\\PC{0,120}") {
            let file = PgpassFile::parse(&text);
            let _ = import_pgpass(&file);
        }
    }
}
