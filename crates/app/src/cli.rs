//! Command-line arguments.
//!
//! The app is a GUI, so the only argument it acts on is `--version`. Package install tests run
//! `sextant --version` on machines without a display, so it must answer before any window or
//! graphics code starts.

use sextant_core::{APP_NAME, APP_VERSION};

/// What the command line asks the binary to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Print [`version_line`] and exit.
    Version,
    /// Start the application.
    Run,
}

/// Reads the arguments after the program name. `--version` or `-V` anywhere wins; anything else
/// is ignored and starts the app, as before arguments were read at all.
pub fn parse<I, S>(args: I) -> Command
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    if args
        .into_iter()
        .any(|arg| matches!(arg.as_ref(), "--version" | "-V"))
    {
        Command::Version
    } else {
        Command::Run
    }
}

/// The line `--version` prints, for example `Sextant 0.1.0`.
pub fn version_line() -> String {
    format!("{APP_NAME} {APP_VERSION}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_arguments_start_the_app() {
        assert_eq!(parse(Vec::<String>::new()), Command::Run);
    }

    #[test]
    fn long_and_short_version_flags_print_the_version() {
        assert_eq!(parse(["--version"]), Command::Version);
        assert_eq!(parse(["-V"]), Command::Version);
        assert_eq!(parse(["--foo", "--version"]), Command::Version);
    }

    #[test]
    fn other_arguments_start_the_app() {
        assert_eq!(parse(["--verbose", "-v", "version"]), Command::Run);
    }

    #[test]
    fn version_line_names_the_app_and_the_workspace_version() {
        assert_eq!(
            version_line(),
            format!("Sextant {}", env!("CARGO_PKG_VERSION"))
        );
    }
}
