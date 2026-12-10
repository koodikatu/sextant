//! Connection profiles: everything needed to open a connection, except the password.
//!
//! A [`ConnectionProfile`] is what the user saves: where the server is, who to log in as, how to
//! secure the connection, and how the connection is marked in the UI. It never holds the
//! password. Passwords live in the OS keychain and are handed around as
//! [`Secret`](crate::secret::Secret)s, separately from the profile (development rules §6).

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use crate::folder::FolderPath;

/// The port PostgreSQL listens on unless told otherwise.
pub const DEFAULT_PORT: u16 = 5432;

/// Connection options that hold secrets. They are never kept in [`ConnectionProfile::options`],
/// so they can never reach the profile file.
pub const SECRET_OPTIONS: [&str; 2] = ["password", "sslpassword"];

/// libpq parameters that have their own field in [`ConnectionProfile`], so they don't belong in
/// [`ConnectionProfile::options`].
pub const FIELD_OPTIONS: [&str; 9] = [
    "host",
    "port",
    "dbname",
    "user",
    "sslmode",
    "sslrootcert",
    "sslcert",
    "sslkey",
    "sslcrl",
];

/// The stable identity of a saved profile.
///
/// It never changes when the profile is renamed or edited, so it is also what the profile's
/// keychain entry is filed under.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProfileId(String);

impl ProfileId {
    /// Wraps an identifier. The store creates identifiers; other code only passes them on.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The identifier as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The identity of the saved profile `saved` opened on another database of its server,
    /// `database` (ADR 0023): the saved id, a slash and the database's name. Saved ids never
    /// contain a slash, so it is no saved profile's, and [`ProfileId::on_database_of`] gives the
    /// saved id and the database back, also in a later run of the app.
    pub fn on_database(saved: &ProfileId, database: &str) -> Self {
        Self(format!("{saved}/{database}"))
    }

    /// The saved profile and the database this id names, when it is one that
    /// [`ProfileId::on_database`] made; `None` for a saved profile's own id.
    pub fn on_database_of(&self) -> Option<(ProfileId, &str)> {
        let (saved, database) = self.0.split_once('/')?;
        (!saved.is_empty() && !database.is_empty()).then(|| (ProfileId::new(saved), database))
    }
}

impl fmt::Display for ProfileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// How much TLS the connection insists on: libpq's `sslmode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SslMode {
    /// Never use TLS.
    Disable,
    /// Try without TLS first, then with it.
    Allow,
    /// Try TLS first, then without it. libpq's default.
    #[default]
    Prefer,
    /// Require TLS, but don't check the server certificate.
    Require,
    /// Require TLS and a server certificate signed by a trusted authority.
    VerifyCa,
    /// Like [`SslMode::VerifyCa`], and the certificate must also match the host name.
    VerifyFull,
}

impl SslMode {
    /// Every mode, from the least to the most strict.
    pub const ALL: [Self; 6] = [
        Self::Disable,
        Self::Allow,
        Self::Prefer,
        Self::Require,
        Self::VerifyCa,
        Self::VerifyFull,
    ];

    /// The libpq spelling of the mode, such as `verify-full`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disable => "disable",
            Self::Allow => "allow",
            Self::Prefer => "prefer",
            Self::Require => "require",
            Self::VerifyCa => "verify-ca",
            Self::VerifyFull => "verify-full",
        }
    }

    /// Whether the connection may end up unencrypted. The UI warns about these.
    pub fn allows_plaintext(self) -> bool {
        matches!(self, Self::Disable | Self::Allow | Self::Prefer)
    }
}

impl fmt::Display for SslMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A value that is not one of libpq's `sslmode` values.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "`{0}` is not an sslmode (expected disable, allow, prefer, require, verify-ca or verify-full)"
)]
pub struct UnknownSslMode(pub String);

impl FromStr for SslMode {
    type Err = UnknownSslMode;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|mode| mode.as_str() == s)
            .ok_or_else(|| UnknownSslMode(s.to_owned()))
    }
}

/// The root certificate value that means "trust the operating system's certificate
/// authorities", as in libpq 16 and later. Only `sslmode` [`SslMode::VerifyFull`] may be used
/// with it, and it is libpq's default `sslmode` when none is given.
pub const SYSTEM_ROOT_CERT: &str = "system";

/// TLS settings: the `sslmode` and the certificate files libpq reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TlsSettings {
    /// How much TLS to insist on.
    pub mode: SslMode,
    /// Certificate authorities to trust for the server certificate (`sslrootcert`).
    pub root_cert: Option<PathBuf>,
    /// Client certificate (`sslcert`).
    pub client_cert: Option<PathBuf>,
    /// Private key of the client certificate (`sslkey`).
    pub client_key: Option<PathBuf>,
    /// Certificate revocation list (`sslcrl`).
    pub crl: Option<PathBuf>,
}

impl TlsSettings {
    /// Whether the root certificate is [`SYSTEM_ROOT_CERT`], the operating system's
    /// certificate authorities, rather than a file. Only the exact value counts, as in libpq.
    pub fn uses_system_roots(&self) -> bool {
        self.root_cert
            .as_deref()
            .is_some_and(|path| path.as_os_str() == SYSTEM_ROOT_CERT)
    }
}

/// Which kind of environment a connection points at. Shown in color wherever the connection
/// appears, so production is never mistaken for anything else.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Environment {
    /// A developer's own or a shared development database.
    Development,
    /// A staging or test environment.
    Staging,
    /// Production.
    Production,
}

impl Environment {
    /// Every environment, in order of increasing risk.
    pub const ALL: [Self; 3] = [Self::Development, Self::Staging, Self::Production];

    /// A stable, untranslated key for files and lookups, such as `production`.
    pub fn key(self) -> &'static str {
        match self {
            Self::Development => "development",
            Self::Staging => "staging",
            Self::Production => "production",
        }
    }

    /// The environment for a [`Environment::key`].
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|env| env.key() == key)
    }
}

/// A color the user picks for a connection, overriding its environment's color.
///
/// These name the theme's hues rather than holding color values, so a profile looks right in
/// both themes and keeps its contrast (ADR 0006).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProfileColor {
    /// Blue.
    Blue,
    /// Teal.
    Teal,
    /// Green.
    Green,
    /// Amber.
    Amber,
    /// Orange.
    Orange,
    /// Red.
    Red,
    /// Violet.
    Violet,
    /// Cyan.
    Cyan,
}

impl ProfileColor {
    /// Every color.
    pub const ALL: [Self; 8] = [
        Self::Blue,
        Self::Teal,
        Self::Green,
        Self::Amber,
        Self::Orange,
        Self::Red,
        Self::Violet,
        Self::Cyan,
    ];

    /// A stable, untranslated key for files and lookups, such as `teal`.
    pub fn key(self) -> &'static str {
        match self {
            Self::Blue => "blue",
            Self::Teal => "teal",
            Self::Green => "green",
            Self::Amber => "amber",
            Self::Orange => "orange",
            Self::Red => "red",
            Self::Violet => "violet",
            Self::Cyan => "cyan",
        }
    }

    /// The color for a [`ProfileColor::key`].
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|color| color.key() == key)
    }
}

/// A saved connection: everything needed to connect except the password.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionProfile {
    /// The name the user knows the connection by.
    pub name: String,
    /// Server host name, IP address, or Unix socket directory.
    pub host: String,
    /// Server port.
    pub port: u16,
    /// Database to connect to. Empty means libpq's default: the same as the user name.
    pub database: String,
    /// Role to log in as. Empty means libpq's default: the operating system user name.
    pub user: String,
    /// Whether the password is saved in the OS keychain. When it isn't, it is asked for when
    /// connecting and kept in memory until the app quits.
    pub save_password: bool,
    /// TLS mode and certificate files.
    pub tls: TlsSettings,
    /// The environment the connection points at, if the user set one.
    pub environment: Option<Environment>,
    /// Whether the connection refuses to change data.
    pub read_only: bool,
    /// Whether destructive statements need the user's confirmation, set by the user. `None`
    /// follows the environment: production is protected, the others are not. See
    /// [`ConnectionProfile::is_protected`].
    pub protected: Option<bool>,
    /// Whether the statements run on the connection are recorded in the query history. Turned
    /// off, nothing run on it is kept, for example on production.
    pub keep_history: bool,
    /// A color that overrides the environment's color.
    pub color: Option<ProfileColor>,
    /// The folder the connection is listed in, in the sidebar. `None` lists it at the top level.
    pub folder: Option<FolderPath>,
    /// Further libpq connection parameters, such as `application_name` or `connect_timeout`.
    /// Never one of [`SECRET_OPTIONS`] or [`FIELD_OPTIONS`].
    pub options: BTreeMap<String, String>,
}

impl ConnectionProfile {
    /// A profile with the given name and host, and defaults for everything else: port 5432,
    /// libpq's default database and user, `sslmode=prefer`, a saved password, no environment,
    /// and a query history.
    pub fn new(name: impl Into<String>, host: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            host: host.into(),
            port: DEFAULT_PORT,
            database: String::new(),
            user: String::new(),
            save_password: true,
            tls: TlsSettings::default(),
            environment: None,
            read_only: false,
            protected: None,
            keep_history: true,
            color: None,
            folder: None,
            options: BTreeMap::new(),
        }
    }

    /// Whether destructive statements on this connection need the user's confirmation: what
    /// the user set in [`ConnectionProfile::protected`], or else whether the connection is
    /// tagged [`Environment::Production`].
    pub fn is_protected(&self) -> bool {
        self.protected
            .unwrap_or(self.environment == Some(Environment::Production))
    }

    /// Whether the connection is protected without being tagged production. Production shows
    /// its own color, so only these connections need a separate "protected" tag.
    pub fn is_protected_outside_production(&self) -> bool {
        self.is_protected() && self.environment != Some(Environment::Production)
    }

    /// Whether connecting with `other` opens the same session as connecting with this profile:
    /// the server, database, role, TLS settings, read-only mode and extra options are equal.
    ///
    /// The other settings (name, environment, color, folder, protection, query history and
    /// whether the password is saved) don't change the session: an open connection follows them at
    /// once. A connection opened with this profile needs to be opened again to use `other`
    /// only when this returns `false`.
    pub fn connects_like(&self, other: &Self) -> bool {
        // Listing every field, so a new one has to be sorted into one group or the other.
        let Self {
            name: _,
            host,
            port,
            database,
            user,
            save_password: _,
            tls,
            environment: _,
            read_only,
            protected: _,
            keep_history: _,
            color: _,
            folder: _,
            options,
        } = self;
        *host == other.host
            && *port == other.port
            && *database == other.database
            && *user == other.user
            && *tls == other.tls
            && *read_only == other.read_only
            && *options == other.options
    }

    /// Checks that the profile can be saved and used. Returns the first problem found.
    pub fn validate(&self) -> Result<(), ProfileError> {
        if self.name.trim().is_empty() {
            return Err(ProfileError::EmptyName);
        }
        if self.host.trim().is_empty() {
            return Err(ProfileError::EmptyHost);
        }
        if self.port == 0 {
            return Err(ProfileError::InvalidPort);
        }
        for key in self.options.keys() {
            if key.trim().is_empty() {
                return Err(ProfileError::EmptyOptionName);
            }
            if SECRET_OPTIONS.contains(&key.as_str()) {
                return Err(ProfileError::SecretOption(key.clone()));
            }
            if FIELD_OPTIONS.contains(&key.as_str()) {
                return Err(ProfileError::FieldOption(key.clone()));
            }
        }
        Ok(())
    }
}

/// Why a profile can't be saved.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProfileError {
    /// The name is empty.
    #[error("the connection needs a name")]
    EmptyName,
    /// The host is empty.
    #[error("the connection needs a host")]
    EmptyHost,
    /// The port is 0.
    #[error("the port must be between 1 and 65535")]
    InvalidPort,
    /// An option has an empty name.
    #[error("a connection option has no name")]
    EmptyOptionName,
    /// An option would hold a secret, which belongs in the keychain.
    #[error("the `{0}` option holds a secret and can't be saved in a profile")]
    SecretOption(String),
    /// An option duplicates one of the profile's own fields.
    #[error("the `{0}` option has its own field in the profile")]
    FieldOption(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> ConnectionProfile {
        ConnectionProfile::new("Shop", "db.test")
    }

    #[test]
    fn new_profile_has_libpq_defaults() {
        let profile = profile();
        assert_eq!(profile.name, "Shop");
        assert_eq!(profile.host, "db.test");
        assert_eq!(profile.port, DEFAULT_PORT);
        assert_eq!(profile.tls, TlsSettings::default());
        assert_eq!(profile.tls.mode, SslMode::Prefer);
        assert!(profile.save_password);
        assert!(!profile.read_only);
        assert_eq!(profile.protected, None);
        assert!(profile.keep_history);
        assert!(!profile.is_protected());
        assert_eq!((profile.environment, profile.color), (None, None));
        assert!(profile.database.is_empty() && profile.user.is_empty());
        assert_eq!(profile.validate(), Ok(()));
    }

    #[test]
    fn only_settings_used_when_connecting_need_a_new_connection() {
        let opened = profile();
        assert!(opened.connects_like(&opened.clone()));

        // These change the session: the open connection keeps the old ones.
        let session_changes: [fn(&mut ConnectionProfile); 8] = [
            |p| p.host = "replica.test".into(),
            |p| p.port = 6432,
            |p| p.database = "orders".into(),
            |p| p.user = "reporting".into(),
            |p| p.tls.mode = SslMode::VerifyFull,
            |p| p.tls.root_cert = Some(PathBuf::from("ca.pem")),
            |p| p.read_only = true,
            |p| {
                p.options
                    .insert("application_name".into(), "reports".into());
            },
        ];
        for change in session_changes {
            let mut edited = opened.clone();
            change(&mut edited);
            assert!(!opened.connects_like(&edited), "{edited:?}");
            assert!(!edited.connects_like(&opened), "{edited:?}");
        }

        // These apply to the open connection at once.
        let live_changes: [fn(&mut ConnectionProfile); 7] = [
            |p| p.name = "Shop (old)".into(),
            |p| p.folder = crate::folder::FolderPath::new("Clients").ok(),
            |p| p.environment = Some(Environment::Production),
            |p| p.color = Some(ProfileColor::Teal),
            |p| p.protected = Some(true),
            |p| p.keep_history = false,
            |p| p.save_password = false,
        ];
        for change in live_changes {
            let mut edited = opened.clone();
            change(&mut edited);
            assert!(opened.connects_like(&edited), "{edited:?}");
        }
    }

    #[test]
    fn validation_rejects_missing_fields() {
        let mut p = profile();
        p.name = "  ".into();
        assert_eq!(p.validate(), Err(ProfileError::EmptyName));

        let mut p = profile();
        p.host = String::new();
        assert_eq!(p.validate(), Err(ProfileError::EmptyHost));

        let mut p = profile();
        p.port = 0;
        assert_eq!(p.validate(), Err(ProfileError::InvalidPort));
    }

    #[test]
    fn validation_keeps_secrets_and_fields_out_of_options() {
        let with_option = |key: &str| {
            let mut p = profile();
            p.options.insert(key.into(), "x".into());
            p.validate()
        };
        assert_eq!(with_option("application_name"), Ok(()));
        assert_eq!(with_option(" "), Err(ProfileError::EmptyOptionName));
        for key in SECRET_OPTIONS {
            assert_eq!(
                with_option(key),
                Err(ProfileError::SecretOption(key.into()))
            );
        }
        for key in FIELD_OPTIONS {
            assert_eq!(with_option(key), Err(ProfileError::FieldOption(key.into())));
        }
    }

    #[test]
    fn profile_errors_explain_the_problem() {
        assert_eq!(
            ProfileError::SecretOption("password".into()).to_string(),
            "the `password` option holds a secret and can't be saved in a profile"
        );
        assert!(ProfileError::EmptyName.to_string().contains("name"));
    }

    #[test]
    fn sslmode_round_trips_through_its_libpq_spelling() {
        for mode in SslMode::ALL {
            assert_eq!(mode.as_str().parse(), Ok(mode));
            assert_eq!(mode.to_string(), mode.as_str());
        }
        assert_eq!("verify-full".parse(), Ok(SslMode::VerifyFull));
        assert_eq!(
            "VERIFY-FULL".parse::<SslMode>(),
            Err(UnknownSslMode("VERIFY-FULL".into()))
        );
        assert!(
            UnknownSslMode("tls".into())
                .to_string()
                .starts_with("`tls` is not an sslmode")
        );
    }

    #[test]
    fn only_strict_sslmodes_guarantee_encryption() {
        let plaintext: Vec<_> = SslMode::ALL
            .into_iter()
            .filter(|mode| mode.allows_plaintext())
            .collect();
        assert_eq!(
            plaintext,
            [SslMode::Disable, SslMode::Allow, SslMode::Prefer]
        );
    }

    #[test]
    fn only_the_exact_value_system_means_the_systems_roots() {
        let with_root = |root: Option<&str>| TlsSettings {
            root_cert: root.map(PathBuf::from),
            ..TlsSettings::default()
        };
        assert!(with_root(Some(SYSTEM_ROOT_CERT)).uses_system_roots());
        for root in [
            None,
            Some("System"),
            Some("./system"),
            Some("/certs/system"),
        ] {
            assert!(!with_root(root).uses_system_roots(), "{root:?}");
        }
    }

    #[test]
    fn environment_and_color_keys_round_trip() {
        for env in Environment::ALL {
            assert_eq!(Environment::from_key(env.key()), Some(env));
        }
        for color in ProfileColor::ALL {
            assert_eq!(ProfileColor::from_key(color.key()), Some(color));
        }
        assert_eq!(Environment::from_key("prod"), None);
        let mut profile = ConnectionProfile::new("shop", "db.test");
        for env in Environment::ALL {
            profile.environment = Some(env);
            assert_eq!(profile.is_protected(), env == Environment::Production);
        }
        assert_eq!(ProfileColor::from_key("pink"), None);
    }

    #[test]
    fn the_protected_mark_overrides_the_environment() {
        let mut profile = ConnectionProfile::new("shop", "db.test");
        for env in [None].into_iter().chain(Environment::ALL.map(Some)) {
            profile.environment = env;
            let production = env == Some(Environment::Production);

            profile.protected = None;
            assert_eq!(
                profile.is_protected(),
                production,
                "{env:?} follows the environment"
            );
            assert!(!profile.is_protected_outside_production());

            profile.protected = Some(true);
            assert!(profile.is_protected(), "{env:?} marked protected");
            assert_eq!(profile.is_protected_outside_production(), !production);

            profile.protected = Some(false);
            assert!(!profile.is_protected(), "{env:?} with the mark turned off");
            assert!(!profile.is_protected_outside_production());
        }
    }

    #[test]
    fn profile_id_is_opaque_text() {
        let id = ProfileId::new("0b6c");
        assert_eq!(id.as_str(), "0b6c");
        assert_eq!(id.to_string(), "0b6c");
        assert_eq!(id, ProfileId::new(String::from("0b6c")));
        assert_eq!(
            id.on_database_of(),
            None,
            "a saved id names no other database"
        );
    }

    #[test]
    fn an_id_on_another_database_names_its_saved_profile_and_database() {
        let saved = ProfileId::new("0b6c");
        let id = ProfileId::on_database(&saved, "archive");
        assert_eq!(id.as_str(), "0b6c/archive");
        assert_eq!(id.on_database_of(), Some((saved.clone(), "archive")));
        // A database name may itself contain a slash: the saved id never does.
        let id = ProfileId::on_database(&saved, "a/b");
        assert_eq!(id.on_database_of(), Some((saved, "a/b")));
        assert_eq!(ProfileId::new("/archive").on_database_of(), None);
        assert_eq!(ProfileId::new("0b6c/").on_database_of(), None);
    }

    proptest::proptest! {
        #[test]
        fn ids_on_other_databases_round_trip(
            saved in "[0-9a-f-]{1,36}",
            database in "\\PC{1,63}",
        ) {
            let saved = ProfileId::new(saved);
            let id = ProfileId::on_database(&saved, &database);
            proptest::prop_assert_eq!(id.on_database_of(), Some((saved, database.as_str())));
        }
    }
}
