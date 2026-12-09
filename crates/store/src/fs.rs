//! Where Sextant keeps its files, and how it writes them without ever leaving half a file behind.

use std::ffi::OsString;
use std::fs::{self, DirBuilder, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use sextant_core::APP_NAME;

/// The directory that holds Sextant's configuration files on `os` (a value of
/// [`std::env::consts::OS`]), reading environment variables through `var`.
///
/// macOS: `~/Library/Application Support/Sextant`. Elsewhere, following the XDG base directory
/// specification: `$XDG_CONFIG_HOME/sextant`, or `~/.config/sextant` when that is unset or not
/// absolute. `None` when the home directory is unknown.
pub fn config_dir(os: &str, var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let absolute = |key: &str| {
        var(key)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    if os == "macos" {
        return absolute("HOME")
            .map(|home| home.join("Library/Application Support").join(APP_NAME));
    }
    absolute("XDG_CONFIG_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".config")))
        .map(|config| config.join(APP_NAME.to_lowercase()))
}

/// [`config_dir`] for this machine.
pub fn default_config_dir() -> Option<PathBuf> {
    config_dir(std::env::consts::OS, |key| std::env::var_os(key))
}

/// The directory that holds what Sextant remembers between runs on `os` (a value of
/// [`std::env::consts::OS`]), such as recently run commands: state that isn't a setting and
/// isn't worth keeping in the configuration a user may back up or share between machines.
///
/// macOS: the configuration directory, `~/Library/Application Support/Sextant`. Elsewhere,
/// following the XDG base directory specification: `$XDG_STATE_HOME/sextant`, or
/// `~/.local/state/sextant` when that is unset or not absolute. `None` when the home directory
/// is unknown.
pub fn state_dir(os: &str, var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if os == "macos" {
        return config_dir(os, var);
    }
    let absolute = |key: &str| {
        var(key)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute("XDG_STATE_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".local/state")))
        .map(|state| state.join(APP_NAME.to_lowercase()))
}

/// [`state_dir`] for this machine.
pub fn default_state_dir() -> Option<PathBuf> {
    state_dir(std::env::consts::OS, |key| std::env::var_os(key))
}

/// The directory that holds what the user made in Sextant and would miss, such as saved queries
/// and the query history, on `os` (a value of [`std::env::consts::OS`]).
///
/// macOS: the configuration directory, `~/Library/Application Support/Sextant`. Elsewhere,
/// following the XDG base directory specification: `$XDG_DATA_HOME/sextant`, or
/// `~/.local/share/sextant` when that is unset or not absolute. `None` when the home directory
/// is unknown.
pub fn data_dir(os: &str, var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if os == "macos" {
        return config_dir(os, var);
    }
    let absolute = |key: &str| {
        var(key)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute("XDG_DATA_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".local/share")))
        .map(|data| data.join(APP_NAME.to_lowercase()))
}

/// [`data_dir`] for this machine.
pub fn default_data_dir() -> Option<PathBuf> {
    data_dir(std::env::consts::OS, |key| std::env::var_os(key))
}

/// Replaces the file at `path` with `contents`, atomically.
///
/// The contents go to a temporary file in the same directory, which is flushed to disk and then
/// renamed over `path`. Readers, and the file after a crash, see either the old or the new
/// contents, never a mix. Missing parent directories are created, readable only by the user;
/// the file itself is readable only by the user too.
pub fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    create_private_dir(dir)?;
    let mut file = tempfile::Builder::new()
        .prefix(".sextant-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    file.write_all(contents)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|err| err.error)?;
    sync_dir(dir)
}

/// Creates `dir` and its parents, with access for the user only where they are new.
pub(crate) fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Flushes a rename in `dir` to disk, where the platform supports it.
fn sync_dir(dir: &Path) -> io::Result<()> {
    if cfg!(unix) {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// Reads the file at `path`, or `None` when it doesn't exist.
pub fn read_optional(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let vars: HashMap<String, OsString> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), OsString::from(v)))
            .collect();
        move |key| vars.get(key).cloned()
    }

    #[test]
    fn config_dir_on_macos() {
        assert_eq!(
            config_dir("macos", env(&[("HOME", "/Users/me")])),
            Some(PathBuf::from(
                "/Users/me/Library/Application Support/Sextant"
            ))
        );
        assert_eq!(config_dir("macos", env(&[])), None);
    }

    #[test]
    fn config_dir_on_linux_follows_xdg() {
        assert_eq!(
            config_dir(
                "linux",
                env(&[("HOME", "/home/me"), ("XDG_CONFIG_HOME", "/cfg")])
            ),
            Some(PathBuf::from("/cfg/sextant"))
        );
        // A relative XDG_CONFIG_HOME is ignored, as the specification says.
        assert_eq!(
            config_dir(
                "linux",
                env(&[("HOME", "/home/me"), ("XDG_CONFIG_HOME", "cfg")])
            ),
            Some(PathBuf::from("/home/me/.config/sextant"))
        );
        assert_eq!(config_dir("linux", env(&[("HOME", "relative")])), None);
    }

    #[test]
    fn default_config_dir_is_absolute_when_known() {
        if let Some(dir) = default_config_dir() {
            assert!(dir.is_absolute(), "{}", dir.display());
        }
    }

    #[test]
    fn state_dir_on_macos_is_the_config_dir() {
        let vars = [("HOME", "/Users/me"), ("XDG_STATE_HOME", "/state")];
        assert_eq!(
            state_dir("macos", env(&vars)),
            Some(PathBuf::from(
                "/Users/me/Library/Application Support/Sextant"
            ))
        );
        assert_eq!(state_dir("macos", env(&[])), None);
    }

    #[test]
    fn state_dir_on_linux_follows_xdg() {
        assert_eq!(
            state_dir(
                "linux",
                env(&[("HOME", "/home/me"), ("XDG_STATE_HOME", "/state")])
            ),
            Some(PathBuf::from("/state/sextant"))
        );
        // A relative XDG_STATE_HOME is ignored, as the specification says.
        assert_eq!(
            state_dir(
                "linux",
                env(&[("HOME", "/home/me"), ("XDG_STATE_HOME", "state")])
            ),
            Some(PathBuf::from("/home/me/.local/state/sextant"))
        );
        assert_eq!(state_dir("linux", env(&[("HOME", "relative")])), None);
    }

    #[test]
    fn default_state_dir_is_absolute_when_known() {
        if let Some(dir) = default_state_dir() {
            assert!(dir.is_absolute(), "{}", dir.display());
        }
    }

    #[test]
    fn data_dir_on_macos_is_the_config_dir() {
        let vars = [("HOME", "/Users/me"), ("XDG_DATA_HOME", "/data")];
        assert_eq!(
            data_dir("macos", env(&vars)),
            Some(PathBuf::from(
                "/Users/me/Library/Application Support/Sextant"
            ))
        );
        assert_eq!(data_dir("macos", env(&[])), None);
    }

    #[test]
    fn data_dir_on_linux_follows_xdg() {
        assert_eq!(
            data_dir(
                "linux",
                env(&[("HOME", "/home/me"), ("XDG_DATA_HOME", "/data")])
            ),
            Some(PathBuf::from("/data/sextant"))
        );
        // A relative XDG_DATA_HOME is ignored, as the specification says.
        assert_eq!(
            data_dir(
                "linux",
                env(&[("HOME", "/home/me"), ("XDG_DATA_HOME", "data")])
            ),
            Some(PathBuf::from("/home/me/.local/share/sextant"))
        );
        assert_eq!(data_dir("linux", env(&[("HOME", "relative")])), None);
    }

    #[test]
    fn default_data_dir_is_absolute_when_known() {
        if let Some(dir) = default_data_dir() {
            assert!(dir.is_absolute(), "{}", dir.display());
        }
    }

    #[test]
    fn write_atomic_creates_and_replaces_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("nested/dir/file.toml");
        write_atomic(&path, b"first").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "first");
        write_atomic(&path, b"second").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second");

        // No temporary files are left behind.
        let names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [OsString::from("file.toml")]);
    }

    #[cfg(unix)]
    #[test]
    fn written_files_and_new_directories_are_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("config");
        let path = dir.join("file.toml");
        write_atomic(&path, b"x").unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&dir), 0o700);
    }

    #[test]
    fn a_failed_write_keeps_the_old_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("file.toml");
        write_atomic(&path, b"old").unwrap();
        // A directory can't be renamed over by a file: the write fails after the temporary file
        // was written, and the old contents must survive.
        let blocked = tmp.path().join("blocked");
        fs::create_dir(&blocked).unwrap();
        fs::write(blocked.join("inside"), b"x").unwrap();
        assert!(write_atomic(&blocked, b"new").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert!(blocked.join("inside").exists());
    }

    #[test]
    fn read_optional_distinguishes_missing_files() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("file");
        assert_eq!(read_optional(&path).unwrap(), None);
        fs::write(&path, "text").unwrap();
        assert_eq!(read_optional(&path).unwrap().as_deref(), Some("text"));
        assert!(read_optional(tmp.path()).is_err());
    }
}
