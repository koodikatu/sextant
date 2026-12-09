//! The network connection to a server: TCP with keepalives, or a Unix socket, opened by
//! Sextant rather than the driver so the session's stream can carry a [`wire::Observer`]
//! (ADR 0015).

use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};

use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpStream, UnixStream};

use crate::connect::Keepalives;
use crate::wire::Observer;

/// Where a session's server process listens: the address a connection reached, which a cancel
/// request goes to as well.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Address {
    /// A TCP address.
    Tcp(SocketAddr),
    /// The path of a Unix socket.
    Unix(PathBuf),
}

/// How to reach a server: its host or socket directory, port and keepalive settings.
#[derive(Clone, Debug)]
pub(crate) struct Target {
    /// A host name, an IP address, or a Unix socket directory (starting with `/`).
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) keepalives: Keepalives,
}

impl Target {
    /// Whether the target is a Unix socket directory, as libpq decides it.
    pub(crate) fn is_unix(&self) -> bool {
        self.host.starts_with('/')
    }

    /// Connects to the first of the host's addresses that answers, in the order the resolver
    /// gives them, as libpq does. Returns the socket and the address it reached.
    pub(crate) async fn connect(&self) -> io::Result<(Socket, Address)> {
        if self.is_unix() {
            let path = PathBuf::from(&self.host).join(format!(".s.PGSQL.{}", self.port));
            let socket = self.connect_to(&Address::Unix(path.clone())).await?;
            return Ok((socket, Address::Unix(path)));
        }
        let mut last_error = None;
        for address in tokio::net::lookup_host((self.host.as_str(), self.port)).await? {
            let address = Address::Tcp(address);
            match self.connect_to(&address).await {
                Ok(socket) => return Ok((socket, address)),
                Err(err) => last_error = Some(err),
            }
        }
        Err(last_error.unwrap_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "the host name resolves to no address",
            )
        }))
    }

    /// Connects to `address`.
    pub(crate) async fn connect_to(&self, address: &Address) -> io::Result<Socket> {
        let stream = match address {
            Address::Tcp(address) => {
                let stream = TcpStream::connect(address).await?;
                stream.set_nodelay(true)?;
                if self.keepalives.enabled {
                    let keepalive = TcpKeepalive::new()
                        .with_time(self.keepalives.idle)
                        .with_interval(self.keepalives.interval)
                        .with_retries(self.keepalives.retries);
                    SockRef::from(&stream).set_tcp_keepalive(&keepalive)?;
                }
                Stream::Tcp(stream)
            }
            Address::Unix(path) => Stream::Unix(UnixStream::connect(path).await?),
        };
        Ok(Socket {
            stream,
            observer: None,
        })
    }
}

enum Stream {
    Tcp(TcpStream),
    Unix(UnixStream),
}

/// A connected socket, which shows what passes through it to its observer, if it has one.
pub(crate) struct Socket {
    stream: Stream,
    observer: Option<Observer>,
}

impl Socket {
    /// The socket, showing what passes through it to `observer` from now on.
    pub(crate) fn observed(mut self, observer: Observer) -> Self {
        self.observer = Some(observer);
        self
    }

    /// Takes the observer away, for a TLS session to carry instead: above TLS, it sees the
    /// messages rather than encrypted bytes.
    pub(crate) fn take_observer(&mut self) -> Option<Observer> {
        self.observer.take()
    }

    /// Whether the socket is a TCP socket, for tests.
    #[cfg(test)]
    fn is_tcp(&self) -> bool {
        matches!(self.stream, Stream::Tcp(_))
    }
}

impl AsyncRead for Socket {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let this = &mut *self;
        let polled = match &mut this.stream {
            Stream::Tcp(stream) => Pin::new(stream).poll_read(cx, buf),
            Stream::Unix(stream) => Pin::new(stream).poll_read(cx, buf),
        };
        if let (Poll::Ready(Ok(())), Some(observer)) = (&polled, &mut this.observer) {
            observer.read(&buf.filled()[before..]);
        }
        polled
    }
}

impl AsyncWrite for Socket {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        let polled = match &mut this.stream {
            Stream::Tcp(stream) => Pin::new(stream).poll_write(cx, buf),
            Stream::Unix(stream) => Pin::new(stream).poll_write(cx, buf),
        };
        if let (Poll::Ready(Ok(written)), Some(observer)) = (&polled, &mut this.observer) {
            observer.wrote(&buf[..*written]);
        }
        polled
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.stream {
            Stream::Tcp(stream) => Pin::new(stream).poll_flush(cx),
            Stream::Unix(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.stream {
            Stream::Tcp(stream) => Pin::new(stream).poll_shutdown(cx),
            Stream::Unix(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Published;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn target(host: &str, port: u16) -> Target {
        Target {
            host: host.to_owned(),
            port,
            keepalives: Keepalives::default(),
        }
    }

    #[test]
    fn tcp_sockets_pass_bytes_both_ways_and_show_reads_to_the_observer() {
        runtime().block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut asked = [0; 4];
                stream.read_exact(&mut asked).await.unwrap();
                // `ReadyForQuery`, in a transaction block.
                stream.write_all(&[b'Z', 0, 0, 0, 5, b'T']).await.unwrap();
                asked
            });
            let (socket, address) = target("localhost", port).connect().await.unwrap();
            assert!(socket.is_tcp());
            assert!(matches!(address, Address::Tcp(a) if a.port() == port));
            let published = Published::new();
            let mut socket = socket.observed(Observer::new(published.clone(), false));
            socket.write_all(b"ping").await.unwrap();
            socket.flush().await.unwrap();
            let mut answer = [0; 6];
            socket.read_exact(&mut answer).await.unwrap();
            assert_eq!(server.await.unwrap(), *b"ping");
            assert_eq!(
                published.subscribe().borrow().state,
                sextant_core::transaction::TransactionState::InTransaction
            );
            assert!(socket.take_observer().is_some());
            assert!(socket.take_observer().is_none());
            socket.shutdown().await.unwrap();
        });
    }

    #[test]
    fn unix_sockets_are_found_in_their_directory() {
        runtime().block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let listener =
                tokio::net::UnixListener::bind(dir.path().join(".s.PGSQL.6543")).unwrap();
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut asked = [0; 3];
                stream.read_exact(&mut asked).await.unwrap();
                stream.write_all(b"hi").await.unwrap();
                stream.shutdown().await.unwrap();
                asked
            });
            let target = target(dir.path().to_str().unwrap(), 6543);
            assert!(target.is_unix());
            let (mut socket, address) = target.connect().await.unwrap();
            assert!(!socket.is_tcp());
            assert_eq!(address, Address::Unix(dir.path().join(".s.PGSQL.6543")));
            socket.write_all(b"bye").await.unwrap();
            socket.flush().await.unwrap();
            let mut text = String::new();
            socket.read_to_string(&mut text).await.unwrap();
            assert_eq!(text, "hi");
            socket.shutdown().await.unwrap();
            assert_eq!(server.await.unwrap(), *b"bye");
        });
    }

    #[test]
    fn a_refused_connection_reports_the_last_error() {
        runtime().block_on(async {
            // Bound and closed again: nothing listens there.
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port();
            let mut refused = target("127.0.0.1", port);
            refused.keepalives.enabled = false;
            let err = refused.connect().await.err().unwrap();
            assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);
            let missing = target("/nonexistent-socket-dir", 5432);
            assert!(missing.connect().await.is_err());
        });
    }
}
