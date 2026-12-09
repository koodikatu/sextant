//! Types that hold secrets and can't print them.
//!
//! Passwords and connection strings must never reach logs, crash reports or error messages
//! (development rules §6). Their `Debug` and `Display` output hides the secret, so they can be
//! logged, formatted with `{:?}` or embedded in other `Debug` types safely. The secret itself is
//! only reachable through an explicit, greppable `expose` call.

use std::fmt;

/// What a hidden secret is shown as.
pub const REDACTED: &str = "***";

/// A secret value, such as a password, that never prints itself.
///
/// `Debug` and `Display` show [`REDACTED`] instead of the value. Use [`Secret::expose`] only at
/// the point where the secret is handed to the system that needs it (the keychain, the
/// PostgreSQL driver), never to format it.
///
/// ```
/// use sextant_core::secret::Secret;
///
/// let password = Secret::new("hunter2");
/// assert_eq!(format!("{password:?}"), "Secret(***)");
/// assert_eq!(password.to_string(), "***");
/// assert_eq!(password.expose(), "hunter2");
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wraps a secret value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The secret value. Never log or display it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl From<String> for Secret {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secret({REDACTED})")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

/// A libpq connection string, which may contain a password.
///
/// Both libpq forms are understood: URIs (`postgresql://user:password@host/db?password=…`) and
/// keyword/value strings (`host=db user=me password='…'`). `Debug` and `Display` show the string
/// with every password replaced by [`REDACTED`], so the rest stays useful in logs. When the
/// string is malformed, everything from the point where a password might start is hidden: the
/// redaction errs on the side of hiding too much.
///
/// ```
/// use sextant_core::secret::ConnectionString;
///
/// let uri = ConnectionString::new("postgresql://app:hunter2@db.example/shop");
/// assert_eq!(uri.to_string(), "postgresql://app:***@db.example/shop");
///
/// let kv = ConnectionString::new("host=db.example password='hunter 2' user=app");
/// assert_eq!(kv.to_string(), "host=db.example password=*** user=app");
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct ConnectionString(String);

impl ConnectionString {
    /// Wraps a connection string.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The full connection string, password included. Never log or display it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The connection string with every password replaced by [`REDACTED`].
    pub fn redacted(&self) -> String {
        redact_connection_string(&self.0)
    }
}

impl From<String> for ConnectionString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Debug for ConnectionString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ConnectionString")
            .field(&self.redacted())
            .finish()
    }
}

impl fmt::Display for ConnectionString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.redacted())
    }
}

/// Returns `conninfo` with every password replaced by [`REDACTED`].
///
/// Accepts both libpq forms (see [`ConnectionString`]). Use it for any text that may contain a
/// connection string, such as a driver error message, before it is logged or shown.
pub fn redact_connection_string(conninfo: &str) -> String {
    const SCHEMES: [&str; 2] = ["postgresql://", "postgres://"];
    match SCHEMES.iter().find(|s| conninfo.starts_with(*s)) {
        Some(scheme) => redact_uri(scheme, &conninfo[scheme.len()..]),
        None => redact_keyword_value(conninfo),
    }
}

/// Redacts `scheme` + `rest`: the password in the user info, and `password` query parameters.
fn redact_uri(scheme: &str, rest: &str) -> String {
    let (before_query, query) = match rest.split_once('?') {
        Some((before, query)) => (before, Some(query)),
        None => (rest, None),
    };

    let mut out = String::with_capacity(scheme.len() + rest.len());
    out.push_str(scheme);
    // The user info ends at the last `@` before the query. libpq stops at the first `@` or `/`,
    // but an unencoded `@` or `/` in a password would then leak, so this hides more than libpq
    // would read as the password rather than less.
    match before_query.rsplit_once('@') {
        Some((userinfo, host_and_path)) => {
            match userinfo.split_once(':') {
                Some((user, _password)) => {
                    out.push_str(user);
                    out.push(':');
                    out.push_str(REDACTED);
                }
                None => out.push_str(userinfo),
            }
            out.push('@');
            out.push_str(host_and_path);
        }
        None => out.push_str(before_query),
    }

    if let Some(query) = query {
        out.push('?');
        let params: Vec<String> = query
            .split('&')
            .map(|param| match param.split_once('=') {
                Some((key, _value)) if key == "password" => format!("{key}={REDACTED}"),
                _ => param.to_owned(),
            })
            .collect();
        out.push_str(&params.join("&"));
    }
    out
}

/// Redacts the value of every `password` keyword in a libpq keyword/value string.
///
/// Follows libpq's grammar: keywords and values are separated by `=` with optional whitespace,
/// values are either single-quoted or end at whitespace, and a backslash escapes the next
/// character in both. Anything after a syntax error is hidden.
fn redact_keyword_value(conninfo: &str) -> String {
    let mut out = String::with_capacity(conninfo.len());
    let mut rest = conninfo;
    loop {
        let trimmed = rest.trim_start();
        out.push_str(&rest[..rest.len() - trimmed.len()]);
        rest = trimmed;
        if rest.is_empty() {
            return out;
        }

        let key_len = rest
            .find(|c: char| c == '=' || c.is_whitespace())
            .unwrap_or(rest.len());
        let (key, after_key) = rest.split_at(key_len);
        out.push_str(key);

        let after_space = after_key.trim_start();
        let Some(after_eq) = after_space.strip_prefix('=') else {
            // A keyword without `=`: libpq rejects the string. Hide whatever follows, since it
            // might be a password.
            if !after_key.is_empty() {
                out.push_str(&after_key[..after_key.len() - after_space.len()]);
                out.push_str(REDACTED);
            }
            return out;
        };
        let value = after_eq.trim_start();
        out.push_str(&after_key[..after_key.len() - after_space.len()]);
        out.push('=');
        out.push_str(&after_eq[..after_eq.len() - value.len()]);

        let Some(value_len) = value_len(value) else {
            // An unterminated quote: the rest is one broken value.
            out.push_str(REDACTED);
            return out;
        };
        if key == "password" {
            out.push_str(REDACTED);
        } else {
            out.push_str(&value[..value_len]);
        }
        rest = &value[value_len..];
    }
}

/// The length in bytes of the keyword/value value at the start of `value`, quotes included, or
/// `None` when a quote is never closed.
fn value_len(value: &str) -> Option<usize> {
    let quoted = value.starts_with('\'');
    let mut chars = value.char_indices().skip(usize::from(quoted));
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '\'' if quoted => return Some(i + 1),
            c if !quoted && c.is_whitespace() => return Some(i),
            _ => {}
        }
    }
    (!quoted).then_some(value.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn secret_debug_and_display_hide_the_value() {
        let secret = Secret::new("hunter2");
        assert_eq!(format!("{secret:?}"), "Secret(***)");
        assert_eq!(format!("{secret:#?}"), "Secret(***)");
        assert_eq!(secret.to_string(), "***");
        assert_eq!(format!("{secret:>20}"), "***");
    }

    #[test]
    fn secret_exposes_its_value_on_request() {
        let secret = Secret::from(String::from("hunter2"));
        assert_eq!(secret.expose(), "hunter2");
        assert_eq!(secret.clone(), Secret::new("hunter2"));
    }

    #[test]
    fn secret_inside_a_derived_debug_stays_hidden() {
        #[derive(Debug)]
        #[allow(dead_code)] // Only read through `Debug`.
        struct Login {
            user: &'static str,
            password: Secret,
        }
        let login = Login {
            user: "app",
            password: Secret::new("hunter2"),
        };
        let shown = format!("{login:?} {login:#?}");
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(shown.contains("app"));
    }

    #[test]
    fn connection_string_debug_and_display_are_redacted() {
        let conn = ConnectionString::new("postgres://app:hunter2@localhost:5432/shop");
        assert_eq!(conn.to_string(), "postgres://app:***@localhost:5432/shop");
        assert_eq!(
            format!("{conn:?}"),
            r#"ConnectionString("postgres://app:***@localhost:5432/shop")"#
        );
        assert_eq!(conn.expose(), "postgres://app:hunter2@localhost:5432/shop");
        assert_eq!(
            ConnectionString::from(conn.expose().to_owned()),
            conn.clone()
        );
    }

    #[test]
    fn uri_redaction() {
        let cases = [
            ("postgresql://", "postgresql://"),
            ("postgresql://localhost", "postgresql://localhost"),
            (
                "postgresql://app@localhost/db",
                "postgresql://app@localhost/db",
            ),
            (
                "postgresql://app:pw@localhost",
                "postgresql://app:***@localhost",
            ),
            ("postgresql://:pw@localhost", "postgresql://:***@localhost"),
            (
                "postgresql://app:@localhost",
                "postgresql://app:***@localhost",
            ),
            (
                "postgresql://app:pw@h1:5432,h2:5433/db?sslmode=require",
                "postgresql://app:***@h1:5432,h2:5433/db?sslmode=require",
            ),
            // Unencoded `@` and `/` in the password are still hidden.
            (
                "postgresql://app:p@w/d@host/db",
                "postgresql://app:***@host/db",
            ),
            (
                "postgresql://localhost/db?user=app&password=pw&sslmode=disable",
                "postgresql://localhost/db?user=app&password=***&sslmode=disable",
            ),
            (
                "postgresql://app:pw@localhost?password=pw2&password=pw3",
                "postgresql://app:***@localhost?password=***&password=***",
            ),
            (
                "postgresql://localhost?password",
                "postgresql://localhost?password",
            ),
            (
                "postgresql://localhost?passwordx=1&",
                "postgresql://localhost?passwordx=1&",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(redact_connection_string(input), expected, "input: {input}");
        }
    }

    #[test]
    fn keyword_value_redaction() {
        let cases = [
            ("", ""),
            ("   ", "   "),
            ("host=localhost", "host=localhost"),
            ("password=pw", "password=***"),
            ("host=a password=pw user=b", "host=a password=*** user=b"),
            ("password = pw  dbname=x", "password = ***  dbname=x"),
            ("password='p w' user=b", "password=*** user=b"),
            (r"password='p\'w' user=b", "password=*** user=b"),
            (r"password=p\ w user=b", "password=*** user=b"),
            ("password='' user=b", "password=*** user=b"),
            // libpq skips the space and reads `user=b` as the password.
            ("password= user=b", "password= ***"),
            ("password=", "password=***"),
            (
                "application_name='my app' host=x",
                "application_name='my app' host=x",
            ),
            ("\thost=a\npassword=pw\n", "\thost=a\npassword=***\n"),
            // Malformed: everything that might be a password is hidden.
            ("password 'pw'", "password ***"),
            ("host=a password", "host=a password"),
            ("password='pw user=b", "password=***"),
            ("host='a password=pw", "host=***"),
            (r"password=pw\", "password=***"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                redact_connection_string(input),
                expected,
                "input: {input:?}"
            );
        }
    }

    /// Characters libpq accepts in a host name, user or database name in these tests.
    const NAME: &str = "[a-z][a-z0-9_.-]{0,15}";

    /// Quotes a keyword/value value the way libpq expects.
    fn quote(value: &str) -> String {
        let escaped = value.replace('\\', r"\\").replace('\'', r"\'");
        format!("'{escaped}'")
    }

    /// Percent-encodes everything except unreserved URI characters.
    fn percent_encode(value: &str) -> String {
        value
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    char::from(b).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect()
    }

    proptest! {
        #[test]
        fn secret_never_prints_its_value(value in "\\PC{1,40}") {
            let secret = Secret::new(value.clone());
            prop_assert_eq!(format!("{secret:?}"), "Secret(***)");
            prop_assert_eq!(secret.to_string(), REDACTED);
            prop_assert_eq!(secret.expose(), value);
        }

        #[test]
        fn quoted_keyword_value_password_is_redacted(
            host in NAME,
            user in NAME,
            password in "\\PC{0,40}",
        ) {
            let conninfo = format!("host={host} password={} user={user}", quote(&password));
            let conn = ConnectionString::new(conninfo.clone());
            prop_assert_eq!(conn.to_string(), format!("host={host} password=*** user={user}"));
            prop_assert_eq!(conn.expose(), conninfo);
        }

        #[test]
        fn uri_password_is_redacted(
            host in NAME,
            user in NAME,
            db in NAME,
            password in "\\PC{0,40}",
        ) {
            let encoded = percent_encode(&password);
            let uri = format!("postgresql://{user}:{encoded}@{host}/{db}?password={encoded}");
            prop_assert_eq!(
                redact_connection_string(&uri),
                format!("postgresql://{user}:***@{host}/{db}?password=***")
            );
        }

        #[test]
        fn redaction_is_total_and_idempotent(input in "\\PC{0,80}") {
            // Arbitrary text, including broken quotes, escapes and multi-byte characters, never
            // panics, and redacting twice changes nothing more.
            let once = redact_connection_string(&input);
            prop_assert_eq!(redact_connection_string(&once), once);
        }

        #[test]
        fn keyword_value_without_password_is_unchanged(
            pairs in proptest::collection::vec((NAME, "[a-zA-Z0-9_.:/-]{0,12}"), 0..6),
        ) {
            let conninfo: Vec<String> = pairs
                .iter()
                .filter(|(key, _)| key != "password")
                .map(|(key, value)| format!("{key}={value}"))
                .collect();
            let conninfo = conninfo.join(" ");
            prop_assert_eq!(redact_connection_string(&conninfo), conninfo);
        }
    }
}
