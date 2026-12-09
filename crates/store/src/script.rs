//! SQL script files that the user opens in the editor and saves from it.
//!
//! The editor works on text with `\n` line breaks. [`read`] remembers how the file was written,
//! its line breaks and whether it starts with a byte order mark, and [`write`] writes it back the
//! same way, so opening and saving a file changes only what the user edited.
//!
//! Saving never leaves half a file behind: the new contents go to a temporary file next to the
//! old one, which then replaces it. The file keeps its permissions, and a symbolic link keeps
//! pointing to the file it pointed to, which is the one updated.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

/// The UTF-8 byte order mark.
const BOM: &str = "\u{feff}";

/// How a file breaks its lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineEnding {
    /// `\n`, as on Linux and macOS.
    #[default]
    Lf,
    /// `\r\n`, as on Windows.
    CrLf,
}

/// How a script file is encoded, beyond its text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Encoding {
    line_ending: LineEnding,
    bom: bool,
}

impl Encoding {
    /// An encoding with `line_ending`, with or without a byte order mark.
    pub fn new(line_ending: LineEnding, bom: bool) -> Self {
        Self { line_ending, bom }
    }

    /// How lines end.
    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    /// Whether the file starts with a UTF-8 byte order mark.
    pub fn bom(&self) -> bool {
        self.bom
    }
}

/// A script file as the editor shows it: its text with `\n` line breaks, and how the file was
/// encoded. The default is an empty script, written the way new files are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Script {
    text: String,
    encoding: Encoding,
}

impl Script {
    /// The text, with `\n` line breaks.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The text, taken out.
    pub fn into_text(self) -> String {
        self.text
    }

    /// How the file was encoded.
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }
}

/// Why a script file couldn't be read.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// The file couldn't be read.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The file isn't UTF-8 text.
    #[error("the file is not UTF-8 text")]
    NotUtf8,
}

/// Reads the script file at `path`. Blocking: call it off the UI thread.
pub fn read(path: &Path) -> Result<Script, ReadError> {
    decode(fs::read(path)?)
}

/// The script in `bytes`, as read from a file.
pub fn decode(bytes: Vec<u8>) -> Result<Script, ReadError> {
    let text = String::from_utf8(bytes).map_err(|_| ReadError::NotUtf8)?;
    let (text, bom) = match text.strip_prefix(BOM) {
        Some(rest) => (rest.to_owned(), true),
        None => (text, false),
    };
    let (text, line_ending) = if text.contains("\r\n") {
        (text.replace("\r\n", "\n"), LineEnding::CrLf)
    } else {
        (text, LineEnding::Lf)
    };
    Ok(Script {
        text,
        encoding: Encoding { line_ending, bom },
    })
}

/// `text`, with `\n` line breaks, as the bytes of a file with `encoding`.
pub fn encode(text: &str, encoding: Encoding) -> Vec<u8> {
    let mut out = String::with_capacity(text.len() + BOM.len());
    if encoding.bom {
        out.push_str(BOM);
    }
    match encoding.line_ending {
        LineEnding::Lf => out.push_str(text),
        LineEnding::CrLf => {
            // Line breaks pasted as `\r\n` stay single.
            out.push_str(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
        }
    }
    out.into_bytes()
}

/// Saves `text` to the script file at `path`, with `encoding`, replacing the file atomically.
/// Blocking: call it off the UI thread.
///
/// An existing file keeps its permissions. A new one gets the permissions any new file gets,
/// which honors the user's umask. When `path` is a symbolic link, the file it points to is
/// replaced and the link stays.
pub fn write(path: &Path, text: &str, encoding: Encoding) -> io::Result<()> {
    let target = resolve_links(path)?;
    let dir = target
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let (permissions, created) = match fs::metadata(&target) {
        Ok(metadata) => (metadata.permissions(), false),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            // Creating the file the ordinary way gives it the permissions a new file gets.
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)?;
            (fs::metadata(&target)?.permissions(), true)
        }
        Err(err) => return Err(err),
    };
    let result = replace(&target, dir, &encode(text, encoding), permissions);
    if result.is_err() && created {
        // Don't leave the empty file behind.
        fs::remove_file(&target).ok();
    }
    result
}

/// Writes `contents` to a temporary file in `dir` with `permissions`, then renames it over
/// `target`.
fn replace(
    target: &Path,
    dir: &Path,
    contents: &[u8],
    permissions: fs::Permissions,
) -> io::Result<()> {
    let mut file = tempfile::Builder::new()
        .prefix(".sextant-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    file.write_all(contents)?;
    file.as_file().set_permissions(permissions)?;
    file.as_file().sync_all()?;
    file.persist(target).map_err(|err| err.error)?;
    Ok(())
}

/// The file `path` refers to once symbolic links are followed, or `path` itself when it doesn't
/// exist yet.
fn resolve_links(path: &Path) -> io::Result<PathBuf> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => match fs::canonicalize(path) {
            Ok(target) => Ok(target),
            // A dangling link: create the file it points to.
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let link = fs::read_link(path)?;
                Ok(match path.parent() {
                    Some(parent) if link.is_relative() => parent.join(link),
                    _ => link,
                })
            }
            Err(err) => Err(err),
        },
        Ok(_) => Ok(path.to_path_buf()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(path.to_path_buf()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn reads_plain_text() {
        let script = decode(b"SELECT 1;\nSELECT 2;\n".to_vec()).unwrap();
        assert_eq!(script.text(), "SELECT 1;\nSELECT 2;\n");
        assert_eq!(script.encoding(), Encoding::default());
        assert_eq!(script.encoding().line_ending(), LineEnding::Lf);
        assert!(!script.encoding().bom());
    }

    #[test]
    fn reads_windows_line_breaks_and_a_byte_order_mark() {
        let script = decode(b"\xEF\xBB\xBFSELECT 1;\r\nSELECT 2;\r\n".to_vec()).unwrap();
        assert_eq!(script.text(), "SELECT 1;\nSELECT 2;\n");
        assert_eq!(script.encoding(), Encoding::new(LineEnding::CrLf, true));
        assert_eq!(
            encode(script.text(), script.encoding()),
            b"\xEF\xBB\xBFSELECT 1;\r\nSELECT 2;\r\n"
        );
        assert_eq!(script.into_text(), "SELECT 1;\nSELECT 2;\n");
    }

    #[test]
    fn rejects_text_that_is_not_utf8() {
        assert!(matches!(
            decode(vec![b'S', 0xFF, b'x']),
            Err(ReadError::NotUtf8)
        ));
        assert_eq!(ReadError::NotUtf8.to_string(), "the file is not UTF-8 text");
    }

    #[test]
    fn crlf_files_never_get_doubled_carriage_returns() {
        let encoding = Encoding::new(LineEnding::CrLf, false);
        assert_eq!(encode("a\r\nb\nc", encoding), b"a\r\nb\r\nc");
    }

    #[test]
    fn writes_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("query.sql");
        let encoding = Encoding::new(LineEnding::CrLf, true);
        write(&path, "SELECT 1;\n", encoding).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"\xEF\xBB\xBFSELECT 1;\r\n");
        write(&path, "SELECT 2;\n", encoding).unwrap();
        let script = read(&path).unwrap();
        assert_eq!(script.text(), "SELECT 2;\n");
        assert_eq!(script.encoding(), encoding);

        // No temporary files are left behind.
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["query.sql"]);
    }

    #[test]
    fn reading_a_missing_file_fails() {
        let dir = tempfile::tempdir().unwrap();
        let err = read(&dir.path().join("missing.sql")).unwrap_err();
        assert!(
            matches!(&err, ReadError::Io(io) if io.kind() == io::ErrorKind::NotFound),
            "{err}"
        );
    }

    #[test]
    fn a_failed_write_of_a_new_file_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        // The temporary file can't be created in a directory that doesn't exist.
        let path = dir.path().join("missing").join("query.sql");
        assert!(write(&path, "x", Encoding::default()).is_err());
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn keeps_permissions_and_follows_symbolic_links() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real.sql");
        fs::write(&target, "old").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        let link = dir.path().join("link.sql");
        symlink("real.sql", &link).unwrap();

        write(&link, "new", Encoding::default()).unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);

        // A dangling link gets the file it points to.
        let dangling = dir.path().join("dangling.sql");
        symlink("created.sql", &dangling).unwrap();
        write(&dangling, "made", Encoding::default()).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("created.sql")).unwrap(),
            "made"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_new_file_gets_ordinary_permissions() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let reference = dir.path().join("reference");
        fs::write(&reference, "").unwrap();
        let path = dir.path().join("new.sql");
        write(&path, "x", Encoding::default()).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), mode(&reference));
    }

    proptest! {
        #[test]
        fn encoding_round_trips(text in "[a-z\n ]{0,40}", crlf: bool, bom: bool) {
            let line_ending = if crlf { LineEnding::CrLf } else { LineEnding::Lf };
            let encoding = Encoding::new(line_ending, bom);
            let script = decode(encode(&text, encoding)).unwrap();
            prop_assert_eq!(script.text(), text.as_str());
            prop_assert_eq!(script.encoding().bom(), bom);
            // A file without line breaks has no line ending to remember.
            if text.contains('\n') {
                prop_assert_eq!(script.encoding().line_ending(), line_ending);
            }
        }
    }
}
