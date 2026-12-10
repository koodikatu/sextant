//! Command-line arguments.
//!
//! The app is a GUI, so it acts on two arguments only. Package install tests run
//! `sextant --version` on machines without a display, so it must answer before any window or
//! graphics code starts. `sextant mcp` is the MCP server that AI assistants' clients start
//! (ADR 0024): it talks over stdin and stdout and never opens a window.

use sextant_core::{APP_NAME, APP_VERSION};

/// What the command line asks the binary to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Print [`version_line`] and exit.
    Version,
    /// Run the MCP bridge on stdin and stdout until the client closes it.
    Mcp,
    /// Start the application.
    Run,
}

/// Reads the arguments after the program name. `--version` or `-V` anywhere wins; then `mcp` as
/// the first argument runs the bridge; anything else is ignored and starts the app, as before
/// arguments were read at all.
pub fn parse<I, S>(args: I) -> Command
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let args: Vec<S> = args.into_iter().collect();
    if args
        .iter()
        .any(|arg| matches!(arg.as_ref(), "--version" | "-V"))
    {
        Command::Version
    } else if args
        .first()
        .is_some_and(|arg| arg.as_ref() == sextant_mcp::COMMAND)
    {
        Command::Mcp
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
        assert_eq!(parse(["--verbose", "mcp"]), Command::Run);
    }

    #[test]
    fn mcp_runs_the_bridge() {
        assert_eq!(parse(["mcp"]), Command::Mcp);
        assert_eq!(parse(["mcp", "--extra"]), Command::Mcp);
        assert_eq!(parse(["mcp", "--version"]), Command::Version);
    }

    #[test]
    fn version_line_names_the_app_and_the_workspace_version() {
        assert_eq!(
            version_line(),
            format!("Sextant {}", env!("CARGO_PKG_VERSION"))
        );
    }
}
