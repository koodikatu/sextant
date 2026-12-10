//! Importing profiles from what libpq users already have: connection strings, `~/.pgpass` and
//! `pg_service.conf`.
//!
//! The files are only read, never changed. Imported passwords come back as
//! [`Secret`]s next to the profile, ready for the keychain; they never end up in the profile.
//! Error and skip reports never contain a password either.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

use sextant_core::connection::{
    ConnectionProfile, DEFAULT_PORT, ProfileError, SECRET_OPTIONS, SslMode, UnknownSslMode,
};
use sextant_core::secret::Secret;

mod conninfo;
mod pgpass;
mod service;

pub use conninfo::from_connection_string;
pub use pgpass::{PgpassEntry, PgpassField, PgpassFile, import_pgpass, import_pgpass_file};
pub use service::{import_service_file, import_services};

/// A profile read from libpq configuration, with the password that came with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedProfile {
    /// The profile's settings.
    pub profile: ConnectionProfile,
    /// The password, if the source had one. It belongs in the keychain, never in a file.
    pub password: Option<Secret>,
}

/// What an import of a whole file found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Import {
    /// The profiles that could be imported.
    pub profiles: Vec<ImportedProfile>,
    /// The parts of the file that were skipped, and why.
    pub skipped: Vec<Skipped>,
}

/// A part of a file that was not imported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    /// The line it starts on, counted from 1.
    pub line: usize,
    /// Why it was skipped.
    pub reason: SkipReason,
}

/// Why part of a file was not imported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// The line doesn't follow the file's syntax.
    Malformed,
    /// A `.pgpass` line matches any host (`*`), so it doesn't say where to connect.
    AnyHost,
    /// A `.pgpass` line matches any user (`*`), so it doesn't say who to log in as.
    AnyUser,
    /// A service with this name came earlier in the file. libpq uses the first one.
    DuplicateService,
    /// The settings are not valid.
    Invalid(ImportError),
}

/// Why a connection string or a service can't be imported. Never contains a password.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ImportError {
    /// There is nothing to import.
    #[error("the connection string is empty")]
    Empty,
    /// The URI doesn't follow libpq's URI syntax.
    #[error("the connection URI is not valid")]
    InvalidUri,
    /// A `%` escape in the URI is not valid, or doesn't decode to text.
    #[error("the connection URI contains an invalid %-escape")]
    InvalidPercentEncoding,
    /// A keyword/value string doesn't follow libpq's syntax.
    #[error("the connection string is not valid: expected `keyword=value` pairs")]
    InvalidKeywordValue,
    /// A quoted value is never closed.
    #[error("the connection string has an unterminated quoted value")]
    UnterminatedQuote,
    /// More than one host or port: profiles connect to a single server.
    #[error("connections to several hosts are not supported")]
    MultipleHosts,
    /// The port is not a number from 1 to 65535.
    #[error("`{0}` is not a valid port")]
    InvalidPort(String),
    /// The `sslmode` is not one of libpq's.
    #[error(transparent)]
    InvalidSslMode(#[from] UnknownSslMode),
    /// The resulting profile is not valid.
    #[error(transparent)]
    Profile(#[from] ProfileError),
}

/// Builds a profile from libpq connection parameters, in the order they were given: later
/// values win, as in libpq. Parameters with an empty value are ignored. Unknown parameters are
/// kept as profile options, except secrets such as `sslpassword`, which are dropped.
///
/// The profile is named `name`, or after its user, host, port and database. A missing host
/// becomes `localhost`. Without an `sslmode`, an `sslrootcert` of `system` means `verify-full`,
/// as in libpq 16 and later.
fn build_profile(
    name: Option<String>,
    params: impl IntoIterator<Item = (String, String)>,
) -> Result<ImportedProfile, ImportError> {
    let mut profile = ConnectionProfile::new(String::new(), String::new());
    let mut password = None;
    let mut port = None;
    let mut sslmode = None;
    let mut options = BTreeMap::new();
    for (key, value) in params {
        if value.is_empty() {
            continue;
        }
        match key.as_str() {
            "host" => profile.host = value,
            "port" => port = Some(value),
            "dbname" => profile.database = value,
            "user" => profile.user = value,
            "password" => password = Some(Secret::new(value)),
            "sslmode" => sslmode = Some(value.parse::<SslMode>()?),
            "sslrootcert" => profile.tls.root_cert = Some(PathBuf::from(value)),
            "sslcert" => profile.tls.client_cert = Some(PathBuf::from(value)),
            "sslkey" => profile.tls.client_key = Some(PathBuf::from(value)),
            "sslcrl" => profile.tls.crl = Some(PathBuf::from(value)),
            key if SECRET_OPTIONS.contains(&key) => {}
            _ => {
                options.insert(key, value);
            }
        }
    }
    if profile.host.is_empty() {
        profile.host = options
            .get("hostaddr")
            .cloned()
            .unwrap_or_else(|| String::from("localhost"));
    }
    if profile.host.contains(',') || options.get("hostaddr").is_some_and(|a| a.contains(',')) {
        return Err(ImportError::MultipleHosts);
    }
    if let Some(port) = port {
        if port.contains(',') {
            return Err(ImportError::MultipleHosts);
        }
        profile.port = match port.trim().parse::<u16>() {
            Ok(number) if number > 0 => number,
            _ => return Err(ImportError::InvalidPort(port)),
        };
    }
    profile.tls.mode = match sslmode {
        Some(mode) => mode,
        None if profile.tls.uses_system_roots() => SslMode::VerifyFull,
        None => SslMode::default(),
    };
    profile.options = options;
    profile.name = name.unwrap_or_else(|| default_name(&profile));
    profile.validate()?;
    Ok(ImportedProfile { profile, password })
}

/// A name for a profile without one: `user@host:port/database`, leaving out what is unset or the
/// default.
pub fn default_name(profile: &ConnectionProfile) -> String {
    let mut name = String::new();
    if !profile.user.is_empty() {
        name.push_str(&profile.user);
        name.push('@');
    }
    name.push_str(&profile.host);
    if profile.port != DEFAULT_PORT {
        name.push(':');
        name.push_str(&profile.port.to_string());
    }
    if !profile.database.is_empty() {
        name.push('/');
        name.push_str(&profile.database);
    }
    name
}

/// The `.pgpass` file libpq reads: `$PGPASSFILE`, or `~/.pgpass`. Environment variables are
/// read through `var`.
pub fn pgpass_path(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    var("PGPASSFILE")
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|home| PathBuf::from(home).join(".pgpass")))
}

/// The service files libpq reads, in the order it reads them: the user's (`$PGSERVICEFILE`, or
/// `~/.pg_service.conf`), then the system-wide one in `$PGSYSCONFDIR` when that is set.
/// Environment variables are read through `var`.
pub fn service_file_paths(var: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let user = var("PGSERVICEFILE")
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|home| PathBuf::from(home).join(".pg_service.conf")));
    let system = var("PGSYSCONFDIR").map(|dir| PathBuf::from(dir).join("pg_service.conf"));
    user.into_iter().chain(system).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn params(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn build(pairs: &[(&str, &str)]) -> Result<ImportedProfile, ImportError> {
        build_profile(None, params(pairs))
    }

    #[test]
    fn parameters_map_to_profile_fields() {
        let imported = build(&[
            ("host", "db.test"),
            ("port", "6432"),
            ("dbname", "shop"),
            ("user", "app"),
            ("password", "pw"),
            ("sslmode", "verify-full"),
            ("sslrootcert", "/certs/root.crt"),
            ("sslcert", "/certs/client.crt"),
            ("sslkey", "/certs/client.key"),
            ("sslcrl", "/certs/root.crl"),
            ("sslpassword", "key-passphrase"),
            ("application_name", "report"),
            ("connect_timeout", "5"),
        ])
        .unwrap();
        let p = &imported.profile;
        assert_eq!(p.name, "app@db.test:6432/shop");
        assert_eq!((p.host.as_str(), p.port), ("db.test", 6432));
        assert_eq!((p.database.as_str(), p.user.as_str()), ("shop", "app"));
        assert_eq!(p.tls.mode, SslMode::VerifyFull);
        assert_eq!(p.tls.root_cert, Some(PathBuf::from("/certs/root.crt")));
        assert_eq!(p.tls.client_cert, Some(PathBuf::from("/certs/client.crt")));
        assert_eq!(p.tls.client_key, Some(PathBuf::from("/certs/client.key")));
        assert_eq!(p.tls.crl, Some(PathBuf::from("/certs/root.crl")));
        assert_eq!(
            p.options,
            BTreeMap::from([
                ("application_name".into(), "report".into()),
                ("connect_timeout".into(), "5".into()),
            ])
        );
        assert_eq!(imported.password, Some(Secret::new("pw")));
        assert!(!format!("{imported:?}").contains("key-passphrase"));
    }

    #[test]
    fn missing_parameters_get_libpq_defaults() {
        let imported = build(&[]).unwrap();
        assert_eq!(imported.profile.name, "localhost");
        assert_eq!(imported.profile.host, "localhost");
        assert_eq!(imported.profile.port, DEFAULT_PORT);
        assert_eq!(imported.password, None);

        let imported = build(&[("hostaddr", "192.0.2.1"), ("host", "")]).unwrap();
        assert_eq!(imported.profile.host, "192.0.2.1");

        let named = build_profile(Some("Mine".into()), params(&[])).unwrap();
        assert_eq!(named.profile.name, "Mine");
    }

    #[test]
    fn system_root_certificates_default_to_verify_full_as_in_libpq() {
        let sslmode = |pairs: &[(&str, &str)]| build(pairs).unwrap().profile.tls.mode;
        // Without an sslmode, libpq 16+ asks for full verification, wherever the sslrootcert
        // comes in the parameters, and also when the sslmode is given empty.
        assert_eq!(sslmode(&[("sslrootcert", "system")]), SslMode::VerifyFull);
        assert_eq!(
            sslmode(&[("sslmode", ""), ("sslrootcert", "system")]),
            SslMode::VerifyFull
        );
        // An explicit sslmode is kept, even a weak one: connecting reports it, so the profile
        // can still be imported and fixed.
        for mode in SslMode::ALL {
            assert_eq!(
                sslmode(&[("sslrootcert", "system"), ("sslmode", mode.as_str())]),
                mode
            );
            assert_eq!(
                sslmode(&[("sslmode", mode.as_str()), ("sslrootcert", "system")]),
                mode
            );
        }
        // Only `system` itself: a root certificate file leaves libpq's usual default.
        assert_eq!(
            sslmode(&[("sslrootcert", "/certs/root.crt")]),
            SslMode::default()
        );
        // A later sslrootcert replaces `system`, and with it the stricter default.
        assert_eq!(
            sslmode(&[
                ("sslrootcert", "system"),
                ("sslrootcert", "/certs/root.crt")
            ]),
            SslMode::default()
        );
    }

    #[test]
    fn later_parameters_win() {
        let imported =
            build(&[("host", "a"), ("host", "b"), ("port", "1"), ("port", "2")]).unwrap();
        assert_eq!(
            (imported.profile.host.as_str(), imported.profile.port),
            ("b", 2)
        );
    }

    #[test]
    fn invalid_parameters_are_reported() {
        assert_eq!(build(&[("host", "a,b")]), Err(ImportError::MultipleHosts));
        assert_eq!(
            build(&[("hostaddr", "192.0.2.1,192.0.2.2")]),
            Err(ImportError::MultipleHosts)
        );
        assert_eq!(build(&[("port", "1,2")]), Err(ImportError::MultipleHosts));
        for port in ["0", "65536", "x"] {
            assert_eq!(
                build(&[("port", port)]),
                Err(ImportError::InvalidPort(port.into()))
            );
        }
        assert_eq!(
            build(&[("sslmode", "on")]),
            Err(ImportError::InvalidSslMode(UnknownSslMode("on".into())))
        );
        assert_eq!(
            build(&[("", "x")]),
            Err(ImportError::Profile(ProfileError::EmptyOptionName))
        );
        assert_eq!(
            ImportError::InvalidPort("x".into()).to_string(),
            "`x` is not a valid port"
        );
    }

    fn env(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let vars: HashMap<String, OsString> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), OsString::from(v)))
            .collect();
        move |key| vars.get(key).cloned()
    }

    #[test]
    fn libpq_file_locations() {
        assert_eq!(
            pgpass_path(env(&[("HOME", "/home/me")])),
            Some(PathBuf::from("/home/me/.pgpass"))
        );
        assert_eq!(
            pgpass_path(env(&[("HOME", "/home/me"), ("PGPASSFILE", "/pw")])),
            Some(PathBuf::from("/pw"))
        );
        assert_eq!(pgpass_path(env(&[])), None);

        assert_eq!(
            service_file_paths(env(&[("HOME", "/home/me")])),
            [PathBuf::from("/home/me/.pg_service.conf")]
        );
        assert_eq!(
            service_file_paths(env(&[
                ("HOME", "/home/me"),
                ("PGSERVICEFILE", "/services.conf"),
                ("PGSYSCONFDIR", "/etc/pg"),
            ])),
            [
                PathBuf::from("/services.conf"),
                PathBuf::from("/etc/pg/pg_service.conf")
            ]
        );
        assert!(service_file_paths(env(&[])).is_empty());
    }
}
