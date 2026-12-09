//! The libpq connection service file, `pg_service.conf`: named sections of `keyword=value`
//! lines.

use std::fs;
use std::io;
use std::path::Path;

use super::{Import, SkipReason, Skipped, build_profile};

/// Imports every service in a `pg_service.conf` file as a profile named after the service.
///
/// Follows libpq's syntax: `[name]` starts a service, `keyword=value` lines set its connection
/// parameters, and lines starting with `#` are comments. Values are taken as written, without
/// quotes or escapes. When a name appears twice, the first service wins, as in libpq. A
/// service with a malformed line or invalid settings is skipped as a whole.
pub fn import_services(text: &str) -> Import {
    let mut import = Import::default();
    let mut seen: Vec<String> = Vec::new();
    let mut current: Option<Section> = None;
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            finish(current.take(), &mut import);
            let Some(name) = header.strip_suffix(']').filter(|name| !name.is_empty()) else {
                import.skipped.push(Skipped {
                    line: number,
                    reason: SkipReason::Malformed,
                });
                continue;
            };
            let duplicate = seen.iter().any(|other| other == name);
            if duplicate {
                import.skipped.push(Skipped {
                    line: number,
                    reason: SkipReason::DuplicateService,
                });
            } else {
                seen.push(name.to_owned());
            }
            current = Some(Section {
                name: name.to_owned(),
                line: number,
                params: Vec::new(),
                malformed: false,
                ignored: duplicate,
            });
            continue;
        }
        // Lines before the first section belong to no service: libpq never reads them.
        let Some(section) = current.as_mut() else {
            continue;
        };
        match line.split_once('=') {
            Some((key, value)) => section
                .params
                .push((key.trim().to_owned(), value.trim().to_owned())),
            None => section.malformed = true,
        }
    }
    finish(current, &mut import);
    import
}

/// Reads and imports the service file at `path`. The file is only read.
pub fn import_service_file(path: &Path) -> io::Result<Import> {
    Ok(import_services(&fs::read_to_string(path)?))
}

struct Section {
    name: String,
    line: usize,
    params: Vec<(String, String)>,
    malformed: bool,
    /// A later duplicate of an earlier service, already reported.
    ignored: bool,
}

fn finish(section: Option<Section>, import: &mut Import) {
    let Some(section) = section else { return };
    if section.ignored {
        return;
    }
    let skip = |reason| Skipped {
        line: section.line,
        reason,
    };
    if section.malformed {
        import.skipped.push(skip(SkipReason::Malformed));
        return;
    }
    match build_profile(Some(section.name.clone()), section.params) {
        Ok(profile) => import.profiles.push(profile),
        Err(err) => import.skipped.push(skip(SkipReason::Invalid(err))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::ImportError;
    use proptest::prelude::*;
    use sextant_core::connection::SslMode;
    use sextant_core::secret::Secret;

    #[test]
    fn imports_each_service() {
        let text = "\
host=ignored
# Shop databases
[shop]
host=db.test
port = 6432
dbname=shop
user=app
password=pw
sslmode=verify-full
application_name=report

[local]
dbname=dev
";
        let import = import_services(text);
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        assert_eq!(import.profiles.len(), 2);

        let shop = &import.profiles[0];
        assert_eq!(shop.profile.name, "shop");
        assert_eq!(
            (shop.profile.host.as_str(), shop.profile.port),
            ("db.test", 6432)
        );
        assert_eq!(shop.profile.user, "app");
        assert_eq!(shop.profile.tls.mode, SslMode::VerifyFull);
        assert_eq!(shop.profile.options["application_name"], "report");
        assert_eq!(shop.password, Some(Secret::new("pw")));

        let local = &import.profiles[1];
        assert_eq!(local.profile.name, "local");
        assert_eq!(local.profile.host, "localhost");
        assert_eq!(local.password, None);
    }

    #[test]
    fn skips_broken_and_duplicate_services() {
        let text = "\
[ok]
host=a
[broken]
host
[]
[bad port]
port=x
[ok]
host=b
[unterminated
";
        let import = import_services(text);
        let names: Vec<_> = import.profiles.iter().map(|p| &p.profile.name).collect();
        assert_eq!(names, ["ok"]);
        assert_eq!(
            import.profiles[0].profile.host, "a",
            "the first service wins"
        );
        let skipped: Vec<_> = import
            .skipped
            .iter()
            .map(|s| (s.line, s.reason.clone()))
            .collect();
        assert_eq!(
            skipped,
            [
                (3, SkipReason::Malformed),
                (5, SkipReason::Malformed),
                (6, SkipReason::Invalid(ImportError::InvalidPort("x".into()))),
                (8, SkipReason::DuplicateService),
                (10, SkipReason::Malformed),
            ]
        );
    }

    #[test]
    fn reads_files_without_changing_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pg_service.conf");
        let text = "[shop]\nhost=db.test\n";
        fs::write(&path, text).unwrap();
        assert_eq!(import_service_file(&path).unwrap().profiles.len(), 1);
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert!(import_service_file(&dir.path().join("missing")).is_err());
    }

    proptest! {
        #[test]
        fn services_round_trip(
            services in proptest::collection::btree_map(
                "[a-z][a-z0-9_]{0,10}",
                ("[a-z][a-z0-9.-]{0,15}", 1u16.., "[^\\s#=\\[][^\\r\\n]{0,15}"),
                0..5,
            ),
        ) {
            let text: String = services
                .iter()
                .map(|(name, (host, port, db))| {
                    format!("[{name}]\nhost={host}\nport={port}\ndbname={db}\n\n")
                })
                .collect();
            let import = import_services(&text);
            prop_assert!(import.skipped.is_empty());
            prop_assert_eq!(import.profiles.len(), services.len());
            for (imported, (name, (host, port, db))) in import.profiles.iter().zip(&services) {
                prop_assert_eq!(&imported.profile.name, name);
                prop_assert_eq!(&imported.profile.host, host);
                prop_assert_eq!(imported.profile.port, *port);
                prop_assert_eq!(&imported.profile.database, db.trim());
            }
        }

        #[test]
        fn parsing_never_panics(text in "\\PC{0,120}") {
            let _ = import_services(&text);
        }
    }
}
