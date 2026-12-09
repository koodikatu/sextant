//! libpq connection strings: URIs (`postgresql://…`) and keyword/value strings (`host=… …`).

use super::{ImportError, ImportedProfile, build_profile};

const SCHEMES: [&str; 2] = ["postgresql://", "postgres://"];

/// Imports a libpq connection string, in either form: a URI such as
/// `postgresql://app@db.example:5432/shop?sslmode=require`, or keyword/value pairs such as
/// `host=db.example dbname=shop`. The password, if the string has one, comes back next to the
/// profile.
pub fn from_connection_string(text: &str) -> Result<ImportedProfile, ImportError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ImportError::Empty);
    }
    let params = match SCHEMES.iter().find(|scheme| text.starts_with(**scheme)) {
        Some(scheme) => parse_uri(&text[scheme.len()..])?,
        None => parse_keyword_value(text)?,
    };
    build_profile(None, params)
}

/// Parses the part of a URI after the scheme into parameters, following libpq:
/// `[user[:password]@][host][:port][/dbname][?param=value&…]`. Query parameters come last, so
/// they override the parts before them.
fn parse_uri(rest: &str) -> Result<Vec<(String, String)>, ImportError> {
    let (before_query, query) = match rest.split_once('?') {
        Some((before, query)) => (before, Some(query)),
        None => (rest, None),
    };
    let (authority, path) =
        before_query.split_at(before_query.find('/').unwrap_or(before_query.len()));

    let mut params = Vec::new();
    let hostspec = match authority.split_once('@') {
        Some((userinfo, hostspec)) => {
            let (user, password) = match userinfo.split_once(':') {
                Some((user, password)) => (user, Some(password)),
                None => (userinfo, None),
            };
            params.push(("user".to_owned(), percent_decode(user)?));
            if let Some(password) = password {
                params.push(("password".to_owned(), percent_decode(password)?));
            }
            hostspec
        }
        None => authority,
    };

    let (host, port) = split_host_port(hostspec)?;
    params.push(("host".to_owned(), percent_decode(host)?));
    if let Some(port) = port {
        params.push(("port".to_owned(), percent_decode(port)?));
    }
    if let Some(dbname) = path.strip_prefix('/') {
        params.push(("dbname".to_owned(), percent_decode(dbname)?));
    }

    for pair in query.into_iter().flat_map(|q| q.split('&')) {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').ok_or(ImportError::InvalidUri)?;
        let (key, value) = (percent_decode(key)?, percent_decode(value)?);
        // libpq accepts the JDBC-style `ssl=true` and reads it as `sslmode=require`.
        if key == "ssl" && value == "true" {
            params.push(("sslmode".to_owned(), "require".to_owned()));
        } else {
            params.push((key, value));
        }
    }
    Ok(params)
}

/// Splits `host[:port]` or `[ipv6][:port]`. A comma means several hosts.
fn split_host_port(hostspec: &str) -> Result<(&str, Option<&str>), ImportError> {
    if hostspec.contains(',') {
        return Err(ImportError::MultipleHosts);
    }
    if let Some(bracketed) = hostspec.strip_prefix('[') {
        let (host, after) = bracketed.split_once(']').ok_or(ImportError::InvalidUri)?;
        return match after {
            "" => Ok((host, None)),
            _ => match after.strip_prefix(':') {
                Some(port) => Ok((host, Some(port))),
                None => Err(ImportError::InvalidUri),
            },
        };
    }
    Ok(match hostspec.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (hostspec, None),
    })
}

/// Decodes `%XX` escapes. The result must be valid UTF-8 without NUL bytes, as in libpq.
fn percent_decode(text: &str) -> Result<String, ImportError> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes
                .get(i + 1..i + 3)
                .ok_or(ImportError::InvalidPercentEncoding)?;
            let hex = std::str::from_utf8(hex).map_err(|_| ImportError::InvalidPercentEncoding)?;
            let byte =
                u8::from_str_radix(hex, 16).map_err(|_| ImportError::InvalidPercentEncoding)?;
            if byte == 0 {
                return Err(ImportError::InvalidPercentEncoding);
            }
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ImportError::InvalidPercentEncoding)
}

/// Parses libpq's keyword/value form: `keyword = value` pairs separated by whitespace. Values
/// are single-quoted or end at whitespace; a backslash escapes the next character in both.
fn parse_keyword_value(text: &str) -> Result<Vec<(String, String)>, ImportError> {
    let mut params = Vec::new();
    let mut chars = text.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.peek().is_none() {
            return Ok(params);
        }
        let mut key = String::new();
        while let Some(c) = chars.next_if(|c| *c != '=' && !c.is_whitespace()) {
            key.push(c);
        }
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if key.is_empty() || chars.next() != Some('=') {
            return Err(ImportError::InvalidKeywordValue);
        }
        while chars.next_if(|c| c.is_whitespace()).is_some() {}

        let mut value = String::new();
        if chars.next_if_eq(&'\'').is_some() {
            loop {
                match chars.next() {
                    Some('\\') => value.push(chars.next().ok_or(ImportError::UnterminatedQuote)?),
                    Some('\'') => break,
                    Some(c) => value.push(c),
                    None => return Err(ImportError::UnterminatedQuote),
                }
            }
        } else {
            while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
                if c == '\\' {
                    if let Some(escaped) = chars.next() {
                        value.push(escaped);
                    }
                } else {
                    value.push(c);
                }
            }
        }
        params.push((key, value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use sextant_core::connection::{DEFAULT_PORT, SslMode};
    use sextant_core::secret::Secret;
    use std::collections::BTreeMap;

    fn import(text: &str) -> ImportedProfile {
        from_connection_string(text).unwrap()
    }

    #[test]
    fn full_uri() {
        let imported = import(
            "postgresql://app:s%40cret@db.test:6432/shop?sslmode=verify-ca&application_name=r%201",
        );
        let p = &imported.profile;
        assert_eq!(p.name, "app@db.test:6432/shop");
        assert_eq!((p.host.as_str(), p.port), ("db.test", 6432));
        assert_eq!((p.user.as_str(), p.database.as_str()), ("app", "shop"));
        assert_eq!(p.tls.mode, SslMode::VerifyCa);
        assert_eq!(
            p.options,
            BTreeMap::from([("application_name".into(), "r 1".into())])
        );
        assert_eq!(imported.password, Some(Secret::new("s@cret")));
    }

    #[test]
    fn short_uris_use_defaults() {
        let p = import("postgres://").profile;
        assert_eq!((p.host.as_str(), p.port), ("localhost", DEFAULT_PORT));
        assert!(p.user.is_empty() && p.database.is_empty());

        let p = import("postgresql://db.test").profile;
        assert_eq!(p.host, "db.test");
        let p = import("postgresql:///shop").profile;
        assert_eq!(
            (p.host.as_str(), p.database.as_str()),
            ("localhost", "shop")
        );
        let p = import("postgresql://app@/shop?").profile;
        assert_eq!((p.user.as_str(), p.host.as_str()), ("app", "localhost"));
        let p = import("postgresql://db.test:/").profile;
        assert_eq!(p.port, DEFAULT_PORT);
    }

    #[test]
    fn uri_hosts() {
        let p = import("postgresql://[2001:db8::1]:5433/shop").profile;
        assert_eq!((p.host.as_str(), p.port), ("2001:db8::1", 5433));
        let p = import("postgresql://[::1]").profile;
        assert_eq!(p.host, "::1");
        // A Unix socket directory, percent-encoded or as a query parameter.
        let p = import("postgresql://%2Fvar%2Frun%2Fpostgresql/shop").profile;
        assert_eq!(p.host, "/var/run/postgresql");
        let p = import("postgresql:///shop?host=/tmp&port=5433").profile;
        assert_eq!((p.host.as_str(), p.port), ("/tmp", 5433));
    }

    #[test]
    fn uri_query_overrides_and_jdbc_ssl() {
        let p = import("postgresql://a@h/d?user=b&dbname=e&ssl=true&&").profile;
        assert_eq!((p.user.as_str(), p.database.as_str()), ("b", "e"));
        assert_eq!(p.tls.mode, SslMode::Require);
    }

    #[test]
    fn invalid_uris() {
        fn err(text: &str) -> ImportError {
            from_connection_string(text).unwrap_err()
        }
        assert_eq!(err("  "), ImportError::Empty);
        assert_eq!(err("postgresql://h1,h2/db"), ImportError::MultipleHosts);
        assert_eq!(err("postgresql://[::1/db"), ImportError::InvalidUri);
        assert_eq!(err("postgresql://[::1]x/db"), ImportError::InvalidUri);
        assert_eq!(err("postgresql://h/db?sslmode"), ImportError::InvalidUri);
        assert_eq!(
            err("postgresql://h:port/db"),
            ImportError::InvalidPort("port".into())
        );
        for bad in ["%", "%4", "%zz", "%00", "%ff", "%c3%"] {
            assert_eq!(
                err(&format!("postgresql://app:{bad}@h/db")),
                ImportError::InvalidPercentEncoding,
                "{bad}"
            );
        }
    }

    #[test]
    fn errors_never_show_the_password() {
        for text in [
            "postgresql://app:hunter2%zz@h/db",
            "postgresql://app:hunter2@h:x/db",
            "host=h password='hunter2",
            "host=h hunter2",
        ] {
            let err = from_connection_string(text).unwrap_err();
            let shown = format!("{err} {err:?}");
            assert!(!shown.contains("hunter2"), "{shown}");
        }
    }

    #[test]
    fn keyword_value_strings() {
        let imported = import(
            r"host=db.test port = 6432 dbname='my shop' user=app password='it\'s \\ secret' sslmode=require",
        );
        let p = &imported.profile;
        assert_eq!((p.host.as_str(), p.port), ("db.test", 6432));
        assert_eq!((p.database.as_str(), p.user.as_str()), ("my shop", "app"));
        assert_eq!(p.tls.mode, SslMode::Require);
        assert_eq!(imported.password, Some(Secret::new(r"it's \ secret")));

        let p = import(r"host=a\ b  password= ").profile;
        assert_eq!(p.host, "a b");
        let imported = import(r"host=h password=x\");
        assert_eq!(imported.password, Some(Secret::new("x")));
    }

    #[test]
    fn invalid_keyword_value_strings() {
        let err = |text| from_connection_string(text).unwrap_err();
        assert_eq!(err("host"), ImportError::InvalidKeywordValue);
        assert_eq!(err("host db"), ImportError::InvalidKeywordValue);
        assert_eq!(err("=db"), ImportError::InvalidKeywordValue);
        assert_eq!(err("host='db"), ImportError::UnterminatedQuote);
        assert_eq!(err(r"host='db\"), ImportError::UnterminatedQuote);
    }

    /// Host names, user names and database names that need no escaping in these tests.
    const NAME: &str = "[a-z][a-z0-9_.-]{0,15}";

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

    fn quote(value: &str) -> String {
        format!("'{}'", value.replace('\\', r"\\").replace('\'', r"\'"))
    }

    proptest! {
        #[test]
        fn uri_round_trips(
            user in "\\PC{1,20}",
            password in "[^\\x00]{1,30}",
            host in NAME,
            port in 1u16..,
            db in "\\PC{1,20}",
            app in "\\PC{1,20}",
        ) {
            let uri = format!(
                "postgresql://{}:{}@{host}:{port}/{}?application_name={}",
                percent_encode(&user),
                percent_encode(&password),
                percent_encode(&db),
                percent_encode(&app),
            );
            let imported = from_connection_string(&uri).unwrap();
            let p = &imported.profile;
            prop_assert_eq!(&p.user, &user);
            prop_assert_eq!((&p.host, p.port), (&host, port));
            prop_assert_eq!(&p.database, &db);
            prop_assert_eq!(p.options.get("application_name"), Some(&app));
            prop_assert_eq!(imported.password, Some(Secret::new(password)));
        }

        #[test]
        fn keyword_value_round_trips(
            user in "\\PC{1,20}",
            password in "\\PC{1,30}",
            host in NAME,
            port in 1u16..,
            db in "\\PC{1,20}",
        ) {
            let text = format!(
                "host={host} port={port} user={} password={} dbname={}",
                quote(&user),
                quote(&password),
                quote(&db),
            );
            let imported = from_connection_string(&text).unwrap();
            let p = &imported.profile;
            prop_assert_eq!(&p.user, &user);
            prop_assert_eq!((&p.host, p.port), (&host, port));
            prop_assert_eq!(&p.database, &db);
            prop_assert_eq!(imported.password, Some(Secret::new(password)));
        }

        #[test]
        fn parsing_never_panics(text in "\\PC{0,80}") {
            let _ = from_connection_string(&text);
            let _ = from_connection_string(&format!("postgresql://{text}"));
        }
    }
}
