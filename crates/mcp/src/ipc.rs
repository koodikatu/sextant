//! The link between `sextant mcp` and the running app: a Unix domain socket that only the user
//! can reach.
//!
//! The socket lives in a directory of its own, [`runtime_dir`], created readable only by the
//! user (`0700`), and is itself `0600`. On Linux that directory is in `$XDG_RUNTIME_DIR`, which
//! the system already keeps private to the user; on macOS it is in the user's private temporary
//! directory, `$TMPDIR`. Nothing listens on a network port.
//!
//! The app listens only while the user has turned assistant access on ([`Listener::bind`],
//! [`Listener::serve`]); stopping the [`Server`] removes the socket. The bridge connects for each
//! tool call ([`call`]), sends one [`Request`] line and reads one [`Response`] line.

use std::ffi::OsString;
use std::io::{self, BufRead as _, BufReader, Read as _};
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::tools::{ToolCall, ToolError};

/// The version of the messages on the socket. The app refuses a request of another version, so
/// a bridge and an app from different releases say so instead of misreading each other.
pub const PROTOCOL_VERSION: u32 = 1;

/// The socket's file name inside [`runtime_dir`].
pub const SOCKET_FILE: &str = "mcp.sock";

/// The longest line either side reads: a request carries at most one script, which the tools
/// limit to well under this.
pub const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// How long the bridge waits for the app to answer one call.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// A tool call, sent by the bridge to the app.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// [`PROTOCOL_VERSION`] of the bridge.
    pub version: u32,
    /// The name the MCP client gave itself, such as "claude-code". Scripts are labelled with it.
    pub client: String,
    /// The call.
    pub call: ToolCall,
}

/// The app's answer to a [`Request`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    /// The call succeeded with this result, a JSON object.
    Ok(Value),
    /// The call failed.
    Err(ToolError),
}

impl From<Result<Value, ToolError>> for Response {
    fn from(result: Result<Value, ToolError>) -> Self {
        match result {
            Ok(value) => Self::Ok(value),
            Err(err) => Self::Err(err),
        }
    }
}

/// The directory that holds the socket on `os` (a value of [`std::env::consts::OS`]), reading
/// environment variables through `var`: `$TMPDIR/sextant` on macOS, else
/// `$XDG_RUNTIME_DIR/sextant`. `None` when that variable is unset or not absolute.
pub fn runtime_dir(os: &str, var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let key = if os == "macos" {
        "TMPDIR"
    } else {
        "XDG_RUNTIME_DIR"
    };
    var(key)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|dir| dir.join(crate::server_name()))
}

/// The socket's path on this machine, or `None` when [`runtime_dir`] is unknown.
pub fn default_socket_path() -> Option<PathBuf> {
    runtime_dir(std::env::consts::OS, |key| std::env::var_os(key)).map(|dir| dir.join(SOCKET_FILE))
}

/// Why the app couldn't listen.
#[derive(Debug, thiserror::Error)]
pub enum BindError {
    /// The socket's path has no directory.
    #[error("the socket path {} has no directory", .0.display())]
    NoDirectory(PathBuf),
    /// The socket's directory exists, but is not a directory this user owns.
    #[error("{} is not a private directory of this user", .0.display())]
    NotPrivate(PathBuf),
    /// Another instance of the app already listens.
    #[error("another instance of the app already listens on {}", .0.display())]
    InUse(PathBuf),
    /// The operating system refused.
    #[error("cannot listen on {}: {source}", path.display())]
    Io {
        /// The socket or its directory.
        path: PathBuf,
        /// What the operating system reported.
        source: io::Error,
    },
}

/// Creates `dir` readable only by the user, or makes an existing one so. Fails when `dir` is a
/// link or a file, or belongs to someone else (changing its mode then fails).
pub fn create_private_dir(dir: &Path) -> Result<(), BindError> {
    let io = |source| BindError::Io {
        path: dir.to_owned(),
        source,
    };
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(io(err)),
    }
    let metadata = std::fs::symlink_metadata(dir).map_err(io)?;
    if !metadata.file_type().is_dir() {
        return Err(BindError::NotPrivate(dir.to_owned()));
    }
    // Only the owner may change a directory's mode, so this also proves it is ours.
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
        .map_err(|_| BindError::NotPrivate(dir.to_owned()))
}

/// A socket the app is bound to and doesn't serve yet.
#[derive(Debug)]
pub struct Listener {
    listener: UnixListener,
    path: PathBuf,
}

impl Listener {
    /// Binds the socket at `path`, creating its private directory. A socket left behind by an
    /// app that quit is replaced; one another instance still listens on is not. Blocking: call it
    /// off the UI thread.
    pub fn bind(path: &Path) -> Result<Self, BindError> {
        let dir = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .ok_or_else(|| BindError::NoDirectory(path.to_owned()))?;
        create_private_dir(dir)?;
        let io = |source| BindError::Io {
            path: path.to_owned(),
            source,
        };
        if std::fs::symlink_metadata(path).is_ok() {
            if UnixStream::connect(path).is_ok() {
                return Err(BindError::InUse(path.to_owned()));
            }
            std::fs::remove_file(path).map_err(io)?;
        }
        let listener = UnixListener::bind(path).map_err(io)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(io)?;
        Ok(Self {
            listener,
            path: path.to_owned(),
        })
    }

    /// The socket's path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Answers every request with `handler`, on threads of its own, until the returned
    /// [`Server`] is stopped or dropped. Each connection gets a thread; the handler may block
    /// until the app has the answer.
    pub fn serve(self, handler: Arc<dyn Fn(Request) -> Response + Send + Sync>) -> Server {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let listener = self.listener;
        let thread = std::thread::Builder::new()
            .name("sextant-mcp-accept".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if stopping.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else {
                        continue;
                    };
                    let handler = handler.clone();
                    let spawned = std::thread::Builder::new()
                        .name("sextant-mcp-connection".into())
                        .spawn(move || serve_connection(stream, &*handler));
                    if let Err(err) = spawned {
                        tracing::warn!(%err, "cannot answer an assistant's connection");
                    }
                }
            });
        let thread = match thread {
            Ok(thread) => Some(thread),
            Err(err) => {
                tracing::warn!(%err, "cannot listen for assistants");
                None
            }
        };
        Server {
            path: self.path,
            stop,
            thread,
        }
    }
}

/// Answers the requests of one connection, one line each, until the bridge closes it.
fn serve_connection(stream: UnixStream, handler: &(dyn Fn(Request) -> Response + Send + Sync)) {
    let Ok(writer) = stream.try_clone() else {
        return;
    };
    let mut writer = writer;
    let mut reader = BufReader::new(stream);
    loop {
        let line = match read_line(&mut reader) {
            Ok(Some(line)) => line,
            Ok(None) => return,
            Err(err) => {
                tracing::debug!(%err, "an assistant's connection failed");
                return;
            }
        };
        let response = match serde_json::from_str::<Request>(&line) {
            Ok(request) if request.version != PROTOCOL_VERSION => {
                Response::Err(ToolError::unavailable(&format!(
                    "this version of the app speaks protocol version {PROTOCOL_VERSION}, and \
                     `{} {}` version {}. Update both to the same release.",
                    crate::server_name(),
                    crate::COMMAND,
                    request.version
                )))
            }
            Ok(request) => handler(request),
            Err(err) => Response::Err(ToolError::invalid(format!("Unreadable request: {err}."))),
        };
        if write_line(&mut writer, &response).is_err() {
            return;
        }
    }
}

/// Reads one line, without its line break. `None` at the end of the stream.
fn read_line(reader: &mut impl io::BufRead) -> io::Result<Option<String>> {
    let mut line = String::new();
    let read = reader
        .by_ref()
        .take(MAX_LINE_BYTES as u64 + 1)
        .read_line(&mut line)?;
    if read == 0 {
        return Ok(None);
    }
    if line.len() > MAX_LINE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the message is too long",
        ));
    }
    Ok(Some(line.trim_end_matches(['\r', '\n']).to_owned()))
}

/// Writes `message` as one line of JSON.
fn write_line(writer: &mut impl io::Write, message: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    writer.write_all(&line)?;
    writer.flush()
}

/// The app listening for assistants. Stopping it, or dropping it, closes the socket and removes
/// its file.
#[derive(Debug)]
pub struct Server {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// The socket's path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stops listening and removes the socket. Connections already open finish the call they
    /// are answering.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the thread waiting for a connection, which then sees the flag.
        let woke = UnixStream::connect(&self.path).is_ok();
        if woke {
            thread.join().ok();
        }
        std::fs::remove_file(&self.path).ok();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Why a call couldn't reach the app.
#[derive(Debug, thiserror::Error)]
pub enum CallError {
    /// Nothing listens on the socket: the app is not running or access is off.
    #[error("nothing listens on {}", .0.display())]
    NotListening(PathBuf),
    /// The app didn't answer in time, or the answer couldn't be read.
    #[error("the app did not answer: {0}")]
    NoAnswer(io::Error),
}

/// Sends `request` to the app listening on `path` and returns its answer. Waits at most
/// `timeout` for it.
pub fn call(path: &Path, request: &Request, timeout: Duration) -> Result<Response, CallError> {
    let stream = UnixStream::connect(path).map_err(|_| CallError::NotListening(path.to_owned()))?;
    let answer = (|| {
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        let mut writer = stream.try_clone()?;
        write_line(&mut writer, request)?;
        let line = read_line(&mut BufReader::new(stream))?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the app closed the connection",
            )
        })?;
        serde_json::from_str::<Response>(&line).map_err(io::Error::from)
    })();
    answer.map_err(CallError::NoAnswer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ErrorKind;
    use proptest::prelude::*;
    use serde_json::json;
    use std::io::Write as _;
    use std::os::unix::fs::FileTypeExt as _;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| OsString::from(v))
        }
    }

    fn request(call: ToolCall) -> Request {
        Request {
            version: PROTOCOL_VERSION,
            client: "test-client".into(),
            call,
        }
    }

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    }

    #[test]
    fn the_socket_lives_in_the_users_runtime_directory() {
        assert_eq!(
            runtime_dir("linux", env(&[("XDG_RUNTIME_DIR", "/run/user/1000")])),
            Some(PathBuf::from("/run/user/1000/sextant"))
        );
        assert_eq!(
            runtime_dir("macos", env(&[("TMPDIR", "/var/folders/ab/T/")])),
            Some(PathBuf::from("/var/folders/ab/T/sextant"))
        );
        // A relative or missing directory is never used.
        assert_eq!(
            runtime_dir("linux", env(&[("XDG_RUNTIME_DIR", "run")])),
            None
        );
        assert_eq!(runtime_dir("linux", env(&[])), None);
        assert_eq!(
            runtime_dir("macos", env(&[("XDG_RUNTIME_DIR", "/run/user/1000")])),
            None
        );
    }

    #[test]
    fn serves_calls_on_a_private_socket_and_removes_it_when_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sextant").join(SOCKET_FILE);
        let listener = Listener::bind(&path).unwrap();
        assert_eq!(listener.path(), path);
        let server = listener.serve(Arc::new(|request: Request| {
            Response::Ok(json!({ "client": request.client, "tool": request.call.name() }))
        }));
        assert_eq!(server.path(), path);

        // The directory and the socket are the user's only.
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(mode(&path), 0o600);
        assert!(
            std::fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_socket()
        );

        let answer = call(
            &path,
            &request(ToolCall::ListScripts {}),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(
            answer,
            Response::Ok(json!({ "client": "test-client", "tool": "list_scripts" }))
        );

        // A second instance doesn't take the socket over.
        assert!(matches!(Listener::bind(&path), Err(BindError::InUse(_))));

        server.stop();
        assert!(!path.exists());
        assert!(matches!(
            call(&path, &request(ToolCall::ListScripts {}), CALL_TIMEOUT),
            Err(CallError::NotListening(_))
        ));
    }

    #[test]
    fn one_connection_answers_several_requests_and_refuses_other_versions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SOCKET_FILE);
        let _server = Listener::bind(&path)
            .unwrap()
            .serve(Arc::new(|_| Response::Ok(json!({}))));
        let stream = UnixStream::connect(&path).unwrap();
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        let mut ask = |line: &str| {
            writer.write_all(line.as_bytes()).unwrap();
            writer.write_all(b"\n").unwrap();
            serde_json::from_str::<Response>(&read_line(&mut reader).unwrap().unwrap()).unwrap()
        };
        assert_eq!(
            ask(&serde_json::to_string(&request(ToolCall::ListConnections {})).unwrap()),
            Response::Ok(json!({}))
        );
        let mut old = request(ToolCall::ListConnections {});
        old.version = PROTOCOL_VERSION + 1;
        let Response::Err(err) = ask(&serde_json::to_string(&old).unwrap()) else {
            panic!("a request of another version was answered");
        };
        assert_eq!(err.kind, ErrorKind::Unavailable);
        let Response::Err(err) = ask("not json") else {
            panic!("an unreadable request was answered");
        };
        assert_eq!(err.kind, ErrorKind::InvalidArguments);
    }

    #[test]
    fn a_socket_left_behind_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SOCKET_FILE);
        // A socket file nobody listens on, as an app that crashed leaves it.
        drop(UnixListener::bind(&path).unwrap());
        assert!(path.exists());
        let server = Listener::bind(&path)
            .unwrap()
            .serve(Arc::new(|_| Response::Ok(json!({"ok": true}))));
        assert_eq!(
            call(&path, &request(ToolCall::ListScripts {}), CALL_TIMEOUT).unwrap(),
            Response::Ok(json!({"ok": true}))
        );
        drop(server);
        assert!(!path.exists());
    }

    #[test]
    fn an_open_directory_is_made_private_and_a_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let open = dir.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        create_private_dir(&open).unwrap();
        assert_eq!(mode(&open), 0o700);

        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        assert!(matches!(
            Listener::bind(&file.join(SOCKET_FILE)),
            Err(BindError::NotPrivate(_))
        ));
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&open, &link).unwrap();
        assert!(matches!(
            create_private_dir(&link),
            Err(BindError::NotPrivate(_))
        ));
        assert!(matches!(
            Listener::bind(Path::new(SOCKET_FILE)),
            Err(BindError::NoDirectory(_))
        ));
    }

    #[test]
    fn a_call_that_gets_no_answer_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SOCKET_FILE);
        // Accepts and closes without answering.
        let listener = UnixListener::bind(&path).unwrap();
        let closer = std::thread::spawn(move || drop(listener.accept()));
        let result = call(
            &path,
            &request(ToolCall::ListScripts {}),
            Duration::from_secs(5),
        );
        closer.join().unwrap();
        assert!(matches!(result, Err(CallError::NoAnswer(_))), "{result:?}");
    }

    #[test]
    fn overlong_lines_are_refused() {
        let long = "x".repeat(MAX_LINE_BYTES + 10);
        let err = read_line(&mut io::Cursor::new(long)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(read_line(&mut io::Cursor::new("")).unwrap(), None);
        assert_eq!(
            read_line(&mut io::Cursor::new("a\r\nb"))
                .unwrap()
                .as_deref(),
            Some("a")
        );
    }

    fn response() -> impl Strategy<Value = Response> {
        prop_oneof![
            "[ -~]{0,20}".prop_map(|text| Response::Ok(json!({ "text": text }))),
            ("[ -~]{0,20}", 0..7usize).prop_map(|(message, kind)| {
                let kinds = [
                    ErrorKind::NotRunning,
                    ErrorKind::AccessOff,
                    ErrorKind::UnknownTool,
                    ErrorKind::InvalidArguments,
                    ErrorKind::NotFound,
                    ErrorKind::Conflict,
                    ErrorKind::Unavailable,
                ];
                Response::Err(ToolError::new(kinds[kind], message))
            }),
        ]
    }

    proptest! {
        #[test]
        fn messages_round_trip_as_lines(
            client in "\\PC{0,20}",
            id in any::<i64>(),
            response in response(),
        ) {
            let request = Request { version: PROTOCOL_VERSION, client, call: ToolCall::ReadScript { id } };
            let mut buffer = Vec::new();
            write_line(&mut buffer, &request).unwrap();
            write_line(&mut buffer, &response).unwrap();
            let mut reader = io::Cursor::new(buffer);
            let first = read_line(&mut reader).unwrap().unwrap();
            let second = read_line(&mut reader).unwrap().unwrap();
            prop_assert_eq!(serde_json::from_str::<Request>(&first).unwrap(), request);
            prop_assert_eq!(serde_json::from_str::<Response>(&second).unwrap(), response);
        }
    }
}
