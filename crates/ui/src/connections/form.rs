//! The connection form's model: the text in each field, the choices, validation, and filling the
//! form in from a pasted connection string.
//!
//! [`ConnectionForm`] knows nothing about gpui: the view mirrors its inputs into it and renders
//! its [`FormProblem`]s, so every rule here is tested without a window.

use std::collections::BTreeMap;
use std::path::PathBuf;

use sextant_core::connection::{
    ConnectionProfile, DEFAULT_PORT, Environment, FIELD_OPTIONS, ProfileColor, SECRET_OPTIONS,
    SslMode, TlsSettings,
};
use sextant_core::folder::{FolderError, FolderPath};
use sextant_core::secret::Secret;
use sextant_store::import::{ImportError, default_name, from_connection_string};
use sextant_store::profiles::PasswordChange;

/// The host a new connection starts with: most first connections are to a local server.
pub const DEFAULT_HOST: &str = "localhost";

/// A text field of the form.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    /// The name the connection is listed under.
    Name,
    /// The folder it is listed in; empty for the top level.
    Folder,
    /// Server host name, IP address or Unix socket directory.
    Host,
    /// Server port.
    Port,
    /// Database.
    Database,
    /// Role to log in as.
    User,
    /// Password.
    Password,
    /// Root certificate file (`sslrootcert`).
    RootCert,
    /// Client certificate file (`sslcert`).
    ClientCert,
    /// Client key file (`sslkey`).
    ClientKey,
    /// Certificate revocation list (`sslcrl`).
    Crl,
    /// Further libpq parameters, as `keyword=value` pairs.
    Options,
}

impl Field {
    /// Every text field, in the order the form shows them.
    pub const ALL: [Self; 12] = [
        Self::Name,
        Self::Folder,
        Self::Host,
        Self::Port,
        Self::Database,
        Self::User,
        Self::Password,
        Self::RootCert,
        Self::ClientCert,
        Self::ClientKey,
        Self::Crl,
        Self::Options,
    ];

    /// The fields that are folded away under "Advanced" until opened.
    pub const ADVANCED: [Self; 5] = [
        Self::RootCert,
        Self::ClientCert,
        Self::ClientKey,
        Self::Crl,
        Self::Options,
    ];

    fn index(self) -> usize {
        self as usize
    }
}

/// What is wrong with a field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldError {
    /// The field must not be empty.
    Required,
    /// The port is not a number from 1 to 65535.
    InvalidPort,
    /// The parameters don't follow libpq's `keyword=value` syntax.
    InvalidOptions,
    /// A parameter holds a secret, which belongs in the password field.
    SecretOption(String),
    /// A parameter that has its own field in the form.
    FieldOption(String),
    /// The folder name holds a line break, a tab or another control character.
    InvalidFolder,
}

/// A problem with one field. The form can't be saved or tested while it has any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormProblem {
    field: Field,
    error: FieldError,
}

impl FormProblem {
    /// The field with the problem.
    pub fn field(&self) -> Field {
        self.field
    }

    /// What is wrong with it.
    pub fn error(&self) -> &FieldError {
        &self.error
    }
}

/// What the form's protected switch means for the connection, explained under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protection {
    /// Protected because it is tagged production, with the mark left unset.
    Production,
    /// Protected because the user marked it.
    Marked,
    /// Not protected.
    Off,
    /// Tagged production, but the user turned the mark off.
    ProductionOff,
}

/// The values of the connection form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionForm {
    texts: [String; Field::ALL.len()],
    ssl_mode: SslMode,
    environment: Option<Environment>,
    read_only: bool,
    /// The protected mark; `None` follows the environment.
    protected: Option<bool>,
    keep_history: bool,
    save_password: bool,
    /// The color the user chose; `None` follows the environment.
    color: Option<ProfileColor>,
    /// Whether the form edits a saved profile, whose password stays as it is unless the
    /// password field is changed.
    editing: bool,
    password_edited: bool,
    /// Whether the name was filled in from a pasted string rather than typed, so the next paste
    /// may replace it.
    name_pasted: bool,
}

impl Default for ConnectionForm {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnectionForm {
    /// The form for a new connection: a local server on the default port, `sslmode=prefer`, no
    /// environment, and the password saved in the keychain.
    pub fn new() -> Self {
        let mut texts: [String; Field::ALL.len()] = Default::default();
        texts[Field::Host.index()] = DEFAULT_HOST.to_owned();
        texts[Field::Port.index()] = DEFAULT_PORT.to_string();
        Self {
            texts,
            ssl_mode: SslMode::default(),
            environment: None,
            read_only: false,
            protected: None,
            keep_history: true,
            save_password: true,
            color: None,
            editing: false,
            password_edited: false,
            name_pasted: false,
        }
    }

    /// The form for editing a saved profile. The password field starts empty, and the saved
    /// password is kept unless it is changed.
    pub fn edit(profile: &ConnectionProfile) -> Self {
        let mut form = Self::new();
        form.fill(profile);
        form.texts[Field::Name.index()] = profile.name.clone();
        form.texts[Field::Folder.index()] = profile
            .folder
            .as_ref()
            .map(|folder| folder.name().to_owned())
            .unwrap_or_default();
        form.environment = profile.environment;
        form.read_only = profile.read_only;
        form.protected = profile.protected;
        form.keep_history = profile.keep_history;
        form.save_password = profile.save_password;
        form.color = profile.color;
        form.editing = true;
        form
    }

    /// Whether the form edits a saved profile.
    pub fn is_editing(&self) -> bool {
        self.editing
    }

    /// The text of `field`.
    pub fn text(&self, field: Field) -> &str {
        &self.texts[field.index()]
    }

    /// Starts a new connection in `folder`, such as the folder selected in the list.
    #[must_use]
    pub fn in_folder(mut self, folder: Option<&FolderPath>) -> Self {
        self.texts[Field::Folder.index()] = folder
            .map(|folder| folder.name().to_owned())
            .unwrap_or_default();
        self
    }

    /// Changes the text of `field`.
    pub fn set_text(&mut self, field: Field, text: impl Into<String>) {
        let text = text.into();
        if text != self.texts[field.index()] {
            match field {
                Field::Password => self.password_edited = true,
                Field::Name => self.name_pasted = false,
                _ => {}
            }
        }
        self.texts[field.index()] = text;
    }

    /// The `sslmode`.
    pub fn ssl_mode(&self) -> SslMode {
        self.ssl_mode
    }

    /// Changes the `sslmode`.
    pub fn set_ssl_mode(&mut self, mode: SslMode) {
        self.ssl_mode = mode;
    }

    /// The environment, if one is chosen.
    pub fn environment(&self) -> Option<Environment> {
        self.environment
    }

    /// Chooses the environment.
    pub fn set_environment(&mut self, environment: Option<Environment>) {
        self.environment = environment;
    }

    /// Whether the connection is marked read-only.
    pub fn read_only(&self) -> bool {
        self.read_only
    }

    /// Marks the connection read-only, or not.
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    /// The color the user chose for the connection, if any. `None` marks the connection with its
    /// environment's color.
    pub fn color(&self) -> Option<ProfileColor> {
        self.color
    }

    /// Chooses the connection's color, or clears it with `None` so the environment's color
    /// marks the connection again.
    pub fn set_color(&mut self, color: Option<ProfileColor>) {
        self.color = color;
    }

    /// Whether the connection is protected: what the user set, or else whether the chosen
    /// environment is production.
    pub fn protected(&self) -> bool {
        self.protected.unwrap_or(self.is_production())
    }

    /// Marks the connection protected, or not. Choosing what the environment gives anyway
    /// clears the mark, so the connection follows its environment again.
    pub fn set_protected(&mut self, protected: bool) {
        self.protected = (protected != self.is_production()).then_some(protected);
    }

    /// What the protected switch means for the connection as the form stands.
    pub fn protection(&self) -> Protection {
        match (self.protected(), self.is_production(), self.protected) {
            (true, true, None) => Protection::Production,
            (true, _, _) => Protection::Marked,
            (false, true, _) => Protection::ProductionOff,
            (false, false, _) => Protection::Off,
        }
    }

    fn is_production(&self) -> bool {
        self.environment == Some(Environment::Production)
    }

    /// Whether the statements run on the connection are kept in the query history.
    pub fn keep_history(&self) -> bool {
        self.keep_history
    }

    /// Chooses whether the statements run on the connection are kept in the query history.
    pub fn set_keep_history(&mut self, keep: bool) {
        self.keep_history = keep;
    }

    /// Whether the password is saved in the keychain.
    pub fn save_password(&self) -> bool {
        self.save_password
    }

    /// Chooses whether the password is saved in the keychain.
    pub fn set_save_password(&mut self, save: bool) {
        self.save_password = save;
    }

    /// Fills the form in from a libpq connection string: a URI such as
    /// `postgresql://app@db.example/shop` or `keyword=value` pairs.
    ///
    /// Server, database, user, TLS settings and other parameters are replaced; the password
    /// too when the string has one. The name is filled in while it is empty or was filled in by
    /// an earlier paste. The
    /// environment, the color and the read-only switch stay as they are. Returns `true` when the string
    /// held a password. On error nothing changes.
    pub fn paste(&mut self, text: &str) -> Result<bool, ImportError> {
        let imported = from_connection_string(text)?;
        self.fill(&imported.profile);
        if self.name_pasted || self.text(Field::Name).trim().is_empty() {
            self.texts[Field::Name.index()] = imported.profile.name.clone();
            self.name_pasted = true;
        }
        let has_password = imported.password.is_some();
        if let Some(password) = imported.password {
            self.set_text(Field::Password, password.expose());
        }
        Ok(has_password)
    }

    /// Sets the server, database, user, TLS and option fields from `profile`.
    fn fill(&mut self, profile: &ConnectionProfile) {
        let path = |path: &Option<PathBuf>| {
            path.as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        };
        let texts = [
            (Field::Host, profile.host.clone()),
            (Field::Port, profile.port.to_string()),
            (Field::Database, profile.database.clone()),
            (Field::User, profile.user.clone()),
            (Field::RootCert, path(&profile.tls.root_cert)),
            (Field::ClientCert, path(&profile.tls.client_cert)),
            (Field::ClientKey, path(&profile.tls.client_key)),
            (Field::Crl, path(&profile.tls.crl)),
            (Field::Options, format_options(&profile.options)),
        ];
        for (field, text) in texts {
            self.texts[field.index()] = text;
        }
        self.ssl_mode = profile.tls.mode;
    }

    /// Whether anything in the advanced fields is set, so the view shows them open.
    pub fn has_advanced_settings(&self) -> bool {
        Field::ADVANCED
            .iter()
            .any(|field| !self.text(*field).trim().is_empty())
    }

    /// The name the connection gets when the name field is left empty.
    pub fn default_name(&self) -> String {
        let mut profile = ConnectionProfile::new("", self.text(Field::Host).trim());
        profile.port = self
            .text(Field::Port)
            .trim()
            .parse()
            .unwrap_or(DEFAULT_PORT);
        profile.user = self.text(Field::User).trim().to_owned();
        profile.database = self.text(Field::Database).trim().to_owned();
        default_name(&profile)
    }

    /// The profile the form describes, or every problem found, in the order of the fields.
    ///
    /// An empty name becomes [`ConnectionForm::default_name`], and an empty port the default
    /// port.
    pub fn profile(&self) -> Result<ConnectionProfile, Vec<FormProblem>> {
        let mut problems = Vec::new();
        let mut problem = |field, error| problems.push(FormProblem { field, error });

        let host = self.text(Field::Host).trim();
        if host.is_empty() {
            problem(Field::Host, FieldError::Required);
        }
        let port_text = self.text(Field::Port).trim();
        let port = if port_text.is_empty() {
            DEFAULT_PORT
        } else {
            match port_text.parse::<u16>() {
                Ok(port) if port > 0 => port,
                _ => {
                    problem(Field::Port, FieldError::InvalidPort);
                    DEFAULT_PORT
                }
            }
        };
        let options = match parse_options(self.text(Field::Options)) {
            Ok(options) => {
                for key in options.keys() {
                    if SECRET_OPTIONS.contains(&key.as_str()) {
                        problem(Field::Options, FieldError::SecretOption(key.clone()));
                    } else if FIELD_OPTIONS.contains(&key.as_str()) {
                        problem(Field::Options, FieldError::FieldOption(key.clone()));
                    }
                }
                options
            }
            Err(InvalidOptions) => {
                problem(Field::Options, FieldError::InvalidOptions);
                BTreeMap::new()
            }
        };
        let folder = match FolderPath::new(self.text(Field::Folder)) {
            Ok(folder) => Some(folder),
            Err(FolderError::EmptyName | FolderError::Depth) => None,
            Err(FolderError::ControlCharacter) => {
                problem(Field::Folder, FieldError::InvalidFolder);
                None
            }
        };
        if !problems.is_empty() {
            return Err(problems);
        }

        let path = |field| {
            let text = self.text(field).trim();
            (!text.is_empty()).then(|| PathBuf::from(text))
        };
        let name = match self.text(Field::Name).trim() {
            "" => self.default_name(),
            name => name.to_owned(),
        };
        Ok(ConnectionProfile {
            name,
            host: host.to_owned(),
            port,
            database: self.text(Field::Database).trim().to_owned(),
            user: self.text(Field::User).trim().to_owned(),
            save_password: self.save_password,
            tls: TlsSettings {
                mode: self.ssl_mode,
                root_cert: path(Field::RootCert),
                client_cert: path(Field::ClientCert),
                client_key: path(Field::ClientKey),
                crl: path(Field::Crl),
            },
            environment: self.environment,
            read_only: self.read_only,
            protected: self.protected,
            keep_history: self.keep_history,
            color: self.color,
            folder,
            options,
        })
    }

    /// The problems of the form; empty when it can be saved.
    pub fn problems(&self) -> Vec<FormProblem> {
        self.profile().err().unwrap_or_default()
    }

    /// The problem of `field`, if it has one.
    pub fn problem(&self, field: Field) -> Option<FieldError> {
        self.problems()
            .into_iter()
            .find(|problem| problem.field == field)
            .map(|problem| problem.error)
    }

    /// The password typed in the form, if any.
    pub fn password(&self) -> Option<Secret> {
        let text = self.text(Field::Password);
        (!text.is_empty()).then(|| Secret::new(text))
    }

    /// What saving the form does to the saved password: for a new connection, set the typed
    /// one; for an edited one, keep it unless the field was changed, and forget it when the
    /// field was cleared.
    pub fn password_change(&self) -> PasswordChange {
        match (self.editing && !self.password_edited, self.password()) {
            (true, _) => PasswordChange::Keep,
            (false, Some(password)) => PasswordChange::Set(password),
            (false, None) if self.editing => PasswordChange::Clear,
            (false, None) => PasswordChange::Keep,
        }
    }
}

/// Text that doesn't follow libpq's `keyword=value` syntax.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidOptions;

/// Parses libpq `keyword=value` pairs, separated by white space. Values may be single-quoted,
/// with `\'` and `\\` escapes, as in libpq. A keyword given twice keeps its last value.
pub fn parse_options(text: &str) -> Result<BTreeMap<String, String>, InvalidOptions> {
    let mut options = BTreeMap::new();
    let mut chars = text.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.peek().is_none() {
            return Ok(options);
        }
        let mut key = String::new();
        while let Some(c) = chars.next_if(|c| *c != '=' && !c.is_whitespace()) {
            key.push(c);
        }
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if key.is_empty() || chars.next() != Some('=') {
            return Err(InvalidOptions);
        }
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let mut value = String::new();
        if chars.next_if_eq(&'\'').is_some() {
            loop {
                match chars.next() {
                    Some('\'') => break,
                    Some('\\') => value.push(chars.next().ok_or(InvalidOptions)?),
                    Some(c) => value.push(c),
                    None => return Err(InvalidOptions),
                }
            }
        } else {
            while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
                if c == '\\' {
                    value.push(chars.next().ok_or(InvalidOptions)?);
                } else {
                    value.push(c);
                }
            }
        }
        options.insert(key, value);
    }
}

/// Writes options as libpq `keyword=value` pairs, quoting values that need it, so that
/// [`parse_options`] reads them back unchanged.
pub fn format_options(options: &BTreeMap<String, String>) -> String {
    options
        .iter()
        .map(|(key, value)| {
            let plain = !value.is_empty()
                && !value
                    .chars()
                    .any(|c| c.is_whitespace() || matches!(c, '\'' | '\\'));
            if plain {
                format!("{key}={value}")
            } else {
                let escaped = value.replace('\\', "\\\\").replace('\'', "\\'");
                format!("{key}='{escaped}'")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn form_with(fields: &[(Field, &str)]) -> ConnectionForm {
        let mut form = ConnectionForm::new();
        for (field, text) in fields {
            form.set_text(*field, *text);
        }
        form
    }

    #[test]
    fn the_folder_field_names_the_connections_folder() {
        let form = ConnectionForm::new();
        assert_eq!(form.text(Field::Folder), "");
        assert_eq!(form.profile().unwrap().folder, None);

        let form = form_with(&[(Field::Folder, "  Clients ")]);
        assert_eq!(
            form.profile().unwrap().folder,
            Some(FolderPath::new("Clients").unwrap())
        );
        let form = form_with(&[(Field::Folder, "   ")]);
        assert_eq!(
            form.profile().unwrap().folder,
            None,
            "blank is the top level"
        );

        let form = form_with(&[(Field::Folder, "two\tparts")]);
        assert_eq!(form.problem(Field::Folder), Some(FieldError::InvalidFolder));

        let clients = FolderPath::new("Clients").unwrap();
        let form = ConnectionForm::new().in_folder(Some(&clients));
        assert_eq!(form.text(Field::Folder), "Clients");
        let mut profile = form.profile().unwrap();
        assert_eq!(profile.folder.as_ref(), Some(&clients));
        assert_eq!(
            ConnectionForm::edit(&profile).text(Field::Folder),
            "Clients"
        );
        profile.folder = None;
        assert_eq!(ConnectionForm::edit(&profile).text(Field::Folder), "");
        assert_eq!(
            ConnectionForm::new().in_folder(None).text(Field::Folder),
            ""
        );
    }

    #[test]
    fn a_new_form_describes_a_local_server_with_a_default_name() {
        let form = ConnectionForm::new();
        assert!(!form.is_editing());
        assert_eq!(form.text(Field::Host), "localhost");
        assert_eq!(form.text(Field::Port), "5432");
        assert_eq!(form.ssl_mode(), SslMode::Prefer);
        assert!(form.save_password() && !form.read_only());
        assert!(form.keep_history(), "history is kept unless turned off");
        assert!(!form.protected());
        assert_eq!(form.protection(), Protection::Off);
        assert_eq!(form.environment(), None);
        assert_eq!(form.color(), None, "the environment's color marks it");
        assert!(!form.has_advanced_settings());

        let profile = form.profile().unwrap();
        assert_eq!(profile.name, "localhost");
        assert_eq!(profile.host, "localhost");
        assert_eq!(profile.port, DEFAULT_PORT);
        assert_eq!(profile.options, BTreeMap::new());
        assert_eq!(form.password(), None);
        assert_eq!(form.password_change(), PasswordChange::Keep);
    }

    #[test]
    fn a_color_can_be_chosen_changed_and_cleared() {
        let mut form = ConnectionForm::new();
        form.set_environment(Some(Environment::Staging));
        form.set_color(Some(ProfileColor::Teal));
        assert_eq!(form.color(), Some(ProfileColor::Teal));
        assert_eq!(form.profile().unwrap().color, Some(ProfileColor::Teal));

        form.set_color(Some(ProfileColor::Amber));
        assert_eq!(form.profile().unwrap().color, Some(ProfileColor::Amber));

        // The environment is independent of the color.
        form.set_environment(Some(Environment::Production));
        assert_eq!(form.color(), Some(ProfileColor::Amber));

        form.set_color(None);
        let profile = form.profile().unwrap();
        assert_eq!(profile.color, None);
        assert_eq!(profile.environment, Some(Environment::Production));

        // An edited profile starts with its color and can lose it.
        let mut saved = ConnectionProfile::new("Shop", "db.test");
        saved.color = Some(ProfileColor::Violet);
        let mut form = ConnectionForm::edit(&saved);
        assert_eq!(form.color(), Some(ProfileColor::Violet));
        form.set_color(None);
        assert_eq!(form.profile().unwrap().color, None);
    }

    #[test]
    fn the_protected_switch_follows_the_environment_until_it_is_set() {
        let mut form = ConnectionForm::new();
        form.set_environment(Some(Environment::Production));
        assert!(form.protected(), "production is protected");
        assert_eq!(form.protection(), Protection::Production);
        assert_eq!(form.profile().unwrap().protected, None);

        form.set_protected(false);
        assert!(!form.protected());
        assert_eq!(form.protection(), Protection::ProductionOff);
        let profile = form.profile().unwrap();
        assert_eq!(profile.protected, Some(false));
        assert!(!profile.is_protected());

        // Turning it back on is what production gives anyway: the mark is cleared.
        form.set_protected(true);
        assert_eq!(form.protection(), Protection::Production);
        assert_eq!(form.profile().unwrap().protected, None);

        form.set_environment(Some(Environment::Staging));
        assert!(!form.protected(), "unset, the mark follows the environment");
        assert_eq!(form.protection(), Protection::Off);
        form.set_protected(true);
        assert_eq!(form.protection(), Protection::Marked);
        let profile = form.profile().unwrap();
        assert_eq!(profile.protected, Some(true));
        assert!(profile.is_protected());

        // A mark the user set stays when the environment changes.
        form.set_environment(None);
        assert!(form.protected());
        form.set_environment(Some(Environment::Production));
        assert_eq!(form.protection(), Protection::Marked);
        form.set_protected(false);
        form.set_environment(Some(Environment::Development));
        assert_eq!(form.protection(), Protection::Off);
        form.set_protected(false);
        assert_eq!(form.profile().unwrap().protected, None);
    }

    #[test]
    fn editing_keeps_the_saved_mark() {
        let mut profile = ConnectionProfile::new("Shop copy", "db.test");
        profile.environment = Some(Environment::Staging);
        profile.protected = Some(true);
        let form = ConnectionForm::edit(&profile);
        assert!(form.protected());
        assert_eq!(form.protection(), Protection::Marked);
        assert_eq!(form.profile().unwrap().protected, Some(true));
    }

    #[test]
    fn the_default_name_follows_user_host_port_and_database() {
        let form = form_with(&[
            (Field::Host, " db.test "),
            (Field::Port, "6543"),
            (Field::User, "app"),
            (Field::Database, "shop"),
        ]);
        assert_eq!(form.default_name(), "app@db.test:6543/shop");
        assert_eq!(form.profile().unwrap().name, "app@db.test:6543/shop");

        let named = form_with(&[(Field::Name, "  Shop  ")]);
        assert_eq!(named.profile().unwrap().name, "Shop");
    }

    #[test]
    fn every_field_reaches_the_profile() {
        let mut form = form_with(&[
            (Field::Name, "Shop"),
            (Field::Host, "db.test"),
            (Field::Port, ""),
            (Field::Database, "shop"),
            (Field::User, "app"),
            (Field::RootCert, "/certs/root.crt"),
            (Field::ClientCert, "/certs/client.crt"),
            (Field::ClientKey, "/certs/client.key"),
            (Field::Crl, " "),
            (Field::Options, "application_name=shop connect_timeout=5"),
        ]);
        form.set_ssl_mode(SslMode::VerifyFull);
        form.set_environment(Some(Environment::Production));
        form.set_read_only(true);
        form.set_save_password(false);
        form.set_keep_history(false);
        assert!(form.has_advanced_settings());

        let profile = form.profile().unwrap();
        assert_eq!(profile.port, DEFAULT_PORT);
        assert_eq!(profile.tls.mode, SslMode::VerifyFull);
        assert_eq!(
            profile.tls.root_cert.as_deref(),
            Some(std::path::Path::new("/certs/root.crt"))
        );
        assert!(profile.tls.client_cert.is_some() && profile.tls.client_key.is_some());
        assert_eq!(profile.tls.crl, None);
        assert_eq!(profile.environment, Some(Environment::Production));
        assert!(profile.read_only && !profile.save_password);
        assert!(!profile.keep_history);
        assert_eq!(profile.options.get("connect_timeout").unwrap(), "5");
        assert_eq!(profile.validate(), Ok(()));
    }

    #[test]
    fn validation_reports_every_problem_by_field() {
        let form = form_with(&[
            (Field::Host, "  "),
            (Field::Port, "99999"),
            (Field::Options, "password=secret sslmode=require"),
        ]);
        let problems = form.problems();
        let found: Vec<_> = problems
            .iter()
            .map(|p| (p.field(), p.error().clone()))
            .collect();
        assert_eq!(
            found,
            [
                (Field::Host, FieldError::Required),
                (Field::Port, FieldError::InvalidPort),
                (Field::Options, FieldError::SecretOption("password".into())),
                (Field::Options, FieldError::FieldOption("sslmode".into())),
            ]
        );
        assert_eq!(form.problem(Field::Host), Some(FieldError::Required));
        assert_eq!(form.problem(Field::Name), None);

        for port in ["0", "-1", "port", "65536"] {
            let form = form_with(&[(Field::Port, port)]);
            assert_eq!(form.problem(Field::Port), Some(FieldError::InvalidPort));
        }
        let form = form_with(&[(Field::Options, "application_name")]);
        assert_eq!(
            form.problem(Field::Options),
            Some(FieldError::InvalidOptions)
        );
    }

    #[test]
    fn a_pasted_uri_fills_in_the_fields() {
        let mut form = ConnectionForm::new();
        form.set_environment(Some(Environment::Staging));
        form.set_color(Some(ProfileColor::Cyan));
        let had_password = form
            .paste(
                "postgresql://app:s%40cret@db.test:6543/shop\
                 ?sslmode=verify-full&sslrootcert=/certs/root.crt&application_name=shop",
            )
            .unwrap();
        assert!(had_password);
        assert_eq!(form.text(Field::Host), "db.test");
        assert_eq!(form.text(Field::Port), "6543");
        assert_eq!(form.text(Field::Database), "shop");
        assert_eq!(form.text(Field::User), "app");
        assert_eq!(form.text(Field::Password), "s@cret");
        assert_eq!(form.text(Field::RootCert), "/certs/root.crt");
        assert_eq!(form.text(Field::Options), "application_name=shop");
        assert_eq!(form.ssl_mode(), SslMode::VerifyFull);
        assert_eq!(form.text(Field::Name), "app@db.test:6543/shop");
        // What the URI doesn't say stays as it was.
        assert_eq!(form.environment(), Some(Environment::Staging));
        assert_eq!(form.color(), Some(ProfileColor::Cyan));
        assert_eq!(
            form.password_change(),
            PasswordChange::Set(Secret::new("s@cret"))
        );
    }

    #[test]
    fn pasting_keeps_a_typed_name_and_password() {
        let mut form = form_with(&[(Field::Name, "Mine"), (Field::Password, "typed")]);
        assert_eq!(form.paste("host=db.test dbname=shop"), Ok(false));
        assert_eq!(form.text(Field::Name), "Mine");
        assert_eq!(form.text(Field::Password), "typed");
        assert_eq!(form.text(Field::Host), "db.test");
    }

    #[test]
    fn a_pasted_name_follows_later_pastes_until_it_is_typed() {
        let mut form = ConnectionForm::new();
        form.paste("postgresql://db").unwrap();
        form.paste("postgresql://db.test/shop").unwrap();
        assert_eq!(form.text(Field::Name), "db.test/shop");
        form.set_text(Field::Name, "Shop");
        form.paste("postgresql://db.test/orders").unwrap();
        assert_eq!(form.text(Field::Name), "Shop");
    }

    #[test]
    fn a_bad_paste_changes_nothing() {
        let mut form = form_with(&[(Field::Host, "db.test")]);
        let before = form.clone();
        assert_eq!(form.paste(""), Err(ImportError::Empty));
        assert_eq!(
            form.paste("postgresql://a,b/shop"),
            Err(ImportError::MultipleHosts)
        );
        assert!(matches!(
            form.paste("postgresql://db.test:http/shop"),
            Err(ImportError::InvalidPort(_))
        ));
        assert_eq!(form, before);
    }

    #[test]
    fn editing_keeps_the_saved_password_unless_it_is_changed() {
        let mut profile = ConnectionProfile::new("Shop", "db.test");
        profile.environment = Some(Environment::Production);
        profile.read_only = true;
        profile.save_password = false;
        profile.color = Some(ProfileColor::Violet);
        profile
            .options
            .insert("options".into(), "-c search_path=app".into());

        let mut form = ConnectionForm::edit(&profile);
        assert!(form.is_editing());
        assert_eq!(form.text(Field::Password), "");
        assert_eq!(form.text(Field::Options), "options='-c search_path=app'");
        assert_eq!(form.profile().unwrap(), profile);
        assert_eq!(form.password_change(), PasswordChange::Keep);

        form.set_text(Field::Password, "new");
        assert_eq!(
            form.password_change(),
            PasswordChange::Set(Secret::new("new"))
        );
        form.set_text(Field::Password, "");
        assert_eq!(form.password_change(), PasswordChange::Clear);
    }

    #[test]
    fn options_parse_like_libpq() {
        let parsed = parse_options("  a=1   b = 'two words' c='it\\'s' d=x\\ y e='' ").unwrap();
        let expected: BTreeMap<String, String> = [
            ("a", "1"),
            ("b", "two words"),
            ("c", "it's"),
            ("d", "x y"),
            ("e", ""),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        assert_eq!(parsed, expected);
        assert_eq!(parse_options("a=1 a=2").unwrap()["a"], "2");
        for bad in ["a", "=1", "a='open", "a=\\", "a='x\\"] {
            assert_eq!(parse_options(bad), Err(InvalidOptions), "{bad}");
        }
        assert_eq!(
            format_options(&expected),
            "a=1 b='two words' c='it\\'s' d='x y' e=''"
        );
    }

    proptest! {
        #[test]
        fn options_round_trip(
            options in proptest::collection::btree_map("[a-z_]{1,12}", ".{0,16}", 0..6)
        ) {
            prop_assert_eq!(parse_options(&format_options(&options)), Ok(options));
        }

        #[test]
        fn parsing_options_never_panics(text in ".{0,64}") {
            let _ = parse_options(&text);
        }

        #[test]
        fn a_saved_profile_survives_the_form(
            name in "[A-Za-z][A-Za-z0-9 ]{0,10}",
            host in "[a-z][a-z0-9.-]{0,12}",
            port in 1u16..,
            database in "[a-z_]{0,8}",
            user in "[a-z_]{0,8}",
            mode in proptest::sample::select(SslMode::ALL.to_vec()),
            environment in proptest::option::of(proptest::sample::select(Environment::ALL.to_vec())),
            read_only: bool,
            protected: Option<bool>,
            keep_history: bool,
            save_password: bool,
            options in proptest::collection::btree_map("application_name|connect_timeout", "[ -~]{0,8}", 0..2),
        ) {
            let mut profile = ConnectionProfile::new(name.trim(), host);
            profile.port = port;
            profile.database = database;
            profile.user = user;
            profile.tls.mode = mode;
            profile.environment = environment;
            profile.read_only = read_only;
            profile.protected = protected;
            profile.keep_history = keep_history;
            profile.save_password = save_password;
            profile.options = options;
            prop_assume!(!profile.name.is_empty());
            prop_assert_eq!(ConnectionForm::edit(&profile).profile(), Ok(profile));
        }

        #[test]
        fn a_uri_with_any_parts_fills_in_those_parts(
            host in "[a-z][a-z0-9-]{0,12}",
            port in 1u16..,
            database in "[a-z_][a-z0-9_]{0,8}",
            user in "[a-z_][a-z0-9_]{0,8}",
            mode in proptest::sample::select(SslMode::ALL.to_vec()),
        ) {
            let mut form = ConnectionForm::new();
            let uri = format!("postgresql://{user}@{host}:{port}/{database}?sslmode={mode}");
            prop_assert_eq!(form.paste(&uri), Ok(false));
            prop_assert_eq!(form.text(Field::Host), host.as_str());
            prop_assert_eq!(form.text(Field::Port), port.to_string());
            prop_assert_eq!(form.text(Field::Database), database.as_str());
            prop_assert_eq!(form.text(Field::User), user.as_str());
            prop_assert_eq!(form.ssl_mode(), mode);
            prop_assert!(form.problems().is_empty());
        }
    }
}
