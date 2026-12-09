//! Reads along with the messages a session exchanges with its server, for what tokio-postgres
//! doesn't pass on: the transaction status in each `ReadyForQuery`, the server process ID in
//! `BackendKeyData`, and whether the server still owes a `ReadyForQuery`.
//!
//! The [`Observer`] sits in the session's stream, above TLS, and sees every byte the driver reads
//! and writes, in order. It only looks at message frames (a type byte and a 32-bit length, which
//! counts itself) and never changes or holds back a byte, so the driver works exactly as before.
//!
//! The driver hands a failed statement's error over as soon as it arrives, before the
//! `ReadyForQuery` that follows, and it pipelines requests, such as closing the previous
//! statement. So the session counts: every `Sync` and `Query` it sends is answered by one
//! `ReadyForQuery`, except a `Sync` the server ignores because it arrived in `COPY ... FROM
//! STDIN` mode. When the counts meet, the last status is the state after everything sent. See
//! ADR 0018.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use sextant_core::transaction::TransactionState;
use tokio::sync::watch;

/// `ReadyForQuery`: the server is ready for the next query, and says whether a transaction
/// block is open.
const READY_FOR_QUERY: u8 = b'Z';
/// `BackendKeyData`: the process ID and secret key for cancel requests.
const BACKEND_KEY_DATA: u8 = b'K';
/// `CopyInResponse`: the server is in copy-in mode, and ignores `Sync` until the copy ends.
const COPY_IN_RESPONSE: u8 = b'G';
/// Client messages that the server answers with a `ReadyForQuery`.
const SYNC: u8 = b'S';
const QUERY: u8 = b'Q';
const FUNCTION_CALL: u8 = b'F';
/// `Execute`: may start copy-in mode.
const EXECUTE: u8 = b'E';
/// The longest part of a message body the observer keeps: the process ID.
const KEPT: usize = 4;

/// What the server last said when it was ready for a query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ready {
    /// The transaction status it reported.
    pub(crate) state: TransactionState,
    /// How many times it said so: changes with every `ReadyForQuery`, also when the state stays
    /// the same, so watchers can tell that a statement ended.
    pub(crate) count: u64,
}

/// What the observer publishes for the session.
#[derive(Debug)]
pub(crate) struct Published {
    ready: watch::Sender<Ready>,
    /// How many `ReadyForQuery` messages the server still owes for what it was sent.
    owed: watch::Sender<u64>,
    process_id: AtomicU32,
}

impl Published {
    /// Nothing seen yet: idle, as a session starts, and no process ID.
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            ready: watch::Sender::new(Ready {
                state: TransactionState::Idle,
                count: 0,
            }),
            owed: watch::Sender::new(0),
            process_id: AtomicU32::new(0),
        })
    }

    /// Watches what the server says when it is ready for a query.
    pub(crate) fn subscribe(&self) -> watch::Receiver<Ready> {
        self.ready.subscribe()
    }

    /// The server process's ID, once the server has sent it; 0 before.
    pub(crate) fn process_id(&self) -> u32 {
        self.process_id.load(Ordering::Acquire)
    }

    /// Resolves once the server has answered everything sent to it so far, so
    /// [`Published::subscribe`] includes all of it. Never resolves while an answer is owed, so
    /// wait for it together with the connection's end.
    pub(crate) async fn answered(&self) {
        let mut owed = self.owed.subscribe();
        // The sender lives as long as `self`.
        let _ = owed.wait_for(|owed| *owed == 0).await;
    }

    fn owe(&self, more: u64) {
        self.owed.send_modify(|owed| *owed += more);
    }

    fn forgive(&self, fewer: u64) {
        self.owed.send_if_modified(|owed| {
            let before = *owed;
            *owed = before.saturating_sub(fewer);
            *owed != before
        });
    }

    fn ready(&self, status: u8) {
        if let Some(state) = state_of(status) {
            self.ready.send_modify(|ready| {
                ready.state = state;
                ready.count += 1;
            });
        }
    }
}

/// The transaction state a `ReadyForQuery` status byte stands for.
fn state_of(status: u8) -> Option<TransactionState> {
    match status {
        b'I' => Some(TransactionState::Idle),
        b'T' => Some(TransactionState::InTransaction),
        b'E' => Some(TransactionState::Failed),
        _ => None,
    }
}

/// Reads the observer's side of a session: the frames in each direction.
#[derive(Debug)]
pub(crate) struct Observer {
    published: Arc<Published>,
    from_server: Frames,
    to_server: Frames,
    /// Whether the session has started: the `ReadyForQuery` that ends the start answers no
    /// `Sync` or `Query`.
    started: bool,
    /// `Sync` messages sent since the last `Execute` or `Query`: the ones the server ignores if
    /// that `Execute` started copy-in mode.
    syncs_since_execute: u64,
}

impl Observer {
    /// An observer that publishes to `published`. With `ssl_request`, the driver asks for TLS
    /// first: it sends an `SSLRequest`, and the server answers with one byte. Neither is a
    /// framed message, and neither is the startup message that follows.
    pub(crate) fn new(published: Arc<Published>, ssl_request: bool) -> Self {
        Self {
            published,
            from_server: Frames::new(usize::from(ssl_request), 0),
            to_server: Frames::new(0, 1 + usize::from(ssl_request)),
            started: false,
            syncs_since_execute: 0,
        }
    }

    /// The observer for what comes after a TLS handshake, which follows the answer to the
    /// `SSLRequest`: framed messages from the server, the startup message to it.
    pub(crate) fn restart(&self) -> Self {
        Self::new(self.published.clone(), false)
    }

    /// Reads `bytes`, the next bytes the server sent.
    pub(crate) fn read(&mut self, bytes: &[u8]) {
        let Self {
            published,
            from_server,
            started,
            syncs_since_execute,
            ..
        } = self;
        from_server.feed(bytes, |kind, kept| match kind {
            READY_FOR_QUERY => {
                if let [status, ..] = kept {
                    published.ready(*status);
                }
                if std::mem::replace(started, true) {
                    published.forgive(1);
                }
            }
            COPY_IN_RESPONSE => {
                published.forgive(std::mem::take(syncs_since_execute));
            }
            BACKEND_KEY_DATA => {
                if let Ok(process_id) = <[u8; 4]>::try_from(kept) {
                    published
                        .process_id
                        .store(u32::from_be_bytes(process_id), Ordering::Release);
                }
            }
            _ => {}
        });
    }

    /// Reads `bytes`, the next bytes the driver sent.
    pub(crate) fn wrote(&mut self, bytes: &[u8]) {
        let Self {
            published,
            to_server,
            syncs_since_execute,
            ..
        } = self;
        to_server.feed(bytes, |kind, _| match kind {
            SYNC => {
                *syncs_since_execute += 1;
                published.owe(1);
            }
            QUERY => {
                *syncs_since_execute = 0;
                published.owe(1);
            }
            FUNCTION_CALL => published.owe(1),
            EXECUTE => *syncs_since_execute = 0,
            _ => {}
        });
    }
}

/// Finds message frames in one direction of the stream.
#[derive(Debug)]
struct Frames {
    /// Bytes to let pass before the first frame: the server's one-byte answer to an
    /// `SSLRequest`.
    skip: usize,
    /// Packets without a type byte still to come: the client's `SSLRequest` and startup
    /// message. They start with their length.
    untyped: usize,
    /// The frame header read so far: the type byte (unless untyped) and the length.
    header: [u8; 5],
    header_len: usize,
    /// The body of the current message still to come, once its header is read.
    remaining: usize,
    /// The start of the current body.
    kept: [u8; KEPT],
    kept_len: usize,
}

impl Frames {
    fn new(skip: usize, untyped: usize) -> Self {
        Self {
            skip,
            untyped,
            header: [0; 5],
            header_len: 0,
            remaining: 0,
            kept: [0; KEPT],
            kept_len: 0,
        }
    }

    /// The size of the next header: four bytes of length, after a type byte if typed.
    fn header_size(&self) -> usize {
        if self.untyped > 0 { 4 } else { 5 }
    }

    /// Reads `bytes`, and calls `message` with the type and the kept start of every message
    /// that ends in them. Untyped packets have type 0.
    fn feed(&mut self, mut bytes: &[u8], mut message: impl FnMut(u8, &[u8])) {
        let skipped = self.skip.min(bytes.len());
        self.skip -= skipped;
        bytes = &bytes[skipped..];
        while !bytes.is_empty() {
            if self.remaining > 0 {
                let take = self.remaining.min(bytes.len());
                let keep = (KEPT - self.kept_len).min(take);
                self.kept[self.kept_len..self.kept_len + keep].copy_from_slice(&bytes[..keep]);
                self.kept_len += keep;
                self.remaining -= take;
                bytes = &bytes[take..];
                if self.remaining == 0 {
                    self.end(&mut message);
                }
                continue;
            }
            let size = self.header_size();
            let take = (size - self.header_len).min(bytes.len());
            self.header[self.header_len..self.header_len + take].copy_from_slice(&bytes[..take]);
            self.header_len += take;
            bytes = &bytes[take..];
            if self.header_len == size {
                let mut length = [0; 4];
                length.copy_from_slice(&self.header[size - 4..size]);
                // The length counts itself. A shorter one is a broken stream, which the driver
                // reports; reading on as if the body were empty keeps the observer harmless.
                let length = u32::from_be_bytes(length).saturating_sub(4);
                self.remaining = usize::try_from(length).unwrap_or(usize::MAX);
                self.kept_len = 0;
                if self.remaining == 0 {
                    self.end(&mut message);
                }
            }
        }
    }

    /// The current message is complete.
    fn end(&mut self, message: &mut impl FnMut(u8, &[u8])) {
        if self.untyped > 0 {
            self.untyped -= 1;
            message(0, &self.kept[..self.kept_len]);
        } else {
            message(self.header[0], &self.kept[..self.kept_len]);
        }
        self.header_len = 0;
        self.kept_len = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// A framed message.
    fn message(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut bytes = vec![kind];
        bytes.extend_from_slice(&(u32::try_from(body.len()).unwrap() + 4).to_be_bytes());
        bytes.extend_from_slice(body);
        bytes
    }

    /// A packet without a type byte: `SSLRequest` or a startup message.
    fn untyped(body: &[u8]) -> Vec<u8> {
        message(0, body)[1..].to_vec()
    }

    /// What a session start looks like from the server: authentication done, parameters, the
    /// key, ready.
    fn startup(process_id: u32) -> Vec<u8> {
        let mut key = process_id.to_be_bytes().to_vec();
        key.extend_from_slice(&[9, 9, 9, 9]);
        [
            message(b'R', &[0, 0, 0, 0]),
            message(b'S', b"TimeZone\0UTC\0"),
            message(b'K', &key),
            message(b'Z', b"I"),
        ]
        .concat()
    }

    /// A statement sent with the extended protocol: parse, bind, execute, sync.
    fn statement() -> Vec<u8> {
        [
            message(b'P', b"\0SELECT 1\0\0\0"),
            message(b'B', &[0; 8]),
            message(b'E', &[0; 5]),
            message(b'S', &[]),
        ]
        .concat()
    }

    /// The server's answer to a statement that fails, ending in `status`.
    fn failed(status: u8) -> Vec<u8> {
        [
            message(b'E', b"SERROR\0C42P01\0Mrelation does not exist\0\0"),
            message(b'Z', &[status]),
        ]
        .concat()
    }

    fn ready(status: u8) -> Vec<u8> {
        message(b'Z', &[status])
    }

    /// An observer of a session that has started, and what it publishes.
    fn started() -> (Arc<Published>, Observer) {
        let published = Published::new();
        let mut observer = Observer::new(published.clone(), false);
        observer.wrote(&untyped(b"\0\x03\0\0user\0app\0\0"));
        observer.read(&startup(1));
        (published, observer)
    }

    fn owed(published: &Published) -> u64 {
        *published.owed.borrow()
    }

    fn state(published: &Published) -> TransactionState {
        published.subscribe().borrow().state
    }

    #[test]
    fn a_session_start_gives_the_process_id_and_idle_with_nothing_owed() {
        let published = Published::new();
        let mut observer = Observer::new(published.clone(), false);
        observer.wrote(&untyped(b"\0\x03\0\0user\0app\0\0"));
        observer.wrote(&message(b'p', b"secret\0"));
        observer.read(&startup(4242));
        assert_eq!(published.process_id(), 4242);
        assert_eq!(
            *published.subscribe().borrow(),
            Ready {
                state: TransactionState::Idle,
                count: 1
            }
        );
        assert_eq!(owed(&published), 0);
    }

    #[test]
    fn every_status_is_published_in_order() {
        let (published, mut observer) = started();
        let mut watch = published.subscribe();
        watch.mark_unchanged();
        let mut seen = Vec::new();
        for (sent, answer) in [
            (statement(), ready(b'T')),
            (statement(), failed(b'E')),
            (message(b'Q', b"ROLLBACK\0"), ready(b'I')),
        ] {
            observer.wrote(&sent);
            assert_eq!(owed(&published), 1);
            observer.read(&answer);
            assert_eq!(owed(&published), 0);
            assert!(watch.has_changed().unwrap());
            seen.push(watch.borrow_and_update().state);
        }
        assert_eq!(
            seen,
            [
                TransactionState::InTransaction,
                TransactionState::Failed,
                TransactionState::Idle
            ]
        );
    }

    #[test]
    fn a_pipelined_answer_is_not_the_last_one() {
        let (published, mut observer) = started();
        observer.wrote(&statement());
        observer.read(&ready(b'T'));
        // The driver closes the statement and sends the next one at once.
        observer.wrote(&[message(b'C', b"S\0"), message(b'S', &[])].concat());
        observer.wrote(&statement());
        assert_eq!(owed(&published), 2);
        // The close's answer arrives, then the error, but not yet the final state.
        observer.read(&[message(b'3', &[]), ready(b'T')].concat());
        observer.read(&failed(b'E')[..10]);
        assert_eq!(owed(&published), 1, "the last answer is still owed");
        assert_eq!(state(&published), TransactionState::InTransaction);
        observer.read(&failed(b'E')[10..]);
        assert_eq!(owed(&published), 0);
        assert_eq!(state(&published), TransactionState::Failed);
    }

    #[test]
    fn a_sync_sent_in_copy_in_mode_is_owed_nothing() {
        let (published, mut observer) = started();
        // The driver sends `Bind`, `Execute` and `Sync` for `COPY ... FROM STDIN` at once;
        // the server goes into copy-in mode at the `Execute` and ignores that `Sync`.
        observer.wrote(&statement());
        observer.read(&[message(b'2', &[]), message(b'G', &[0, 0, 0])].concat());
        assert_eq!(owed(&published), 0);
        observer.wrote(
            &[
                message(b'd', b"1\n"),
                message(b'c', &[]),
                message(b'S', &[]),
            ]
            .concat(),
        );
        assert_eq!(owed(&published), 1);
        observer.read(&[message(b'C', b"COPY 1\0"), ready(b'I')].concat());
        assert_eq!(owed(&published), 0);

        // A `COPY` that fails before copy-in mode answers its `Sync`, and the `CopyFail` and
        // `Sync` the driver sends afterwards too.
        observer.wrote(&statement());
        observer.read(&failed(b'I'));
        observer.wrote(&[message(b'f', b"\0"), message(b'S', &[])].concat());
        assert_eq!(owed(&published), 1);
        observer.read(&ready(b'I'));
        assert_eq!(owed(&published), 0);

        // `COPY` with the simple protocol owes one answer for its `Query`.
        observer.wrote(&message(b'Q', b"COPY t FROM STDIN\0"));
        observer.read(&message(b'G', &[0, 0, 0]));
        observer.wrote(&[message(b'd', b"1\n"), message(b'c', &[])].concat());
        assert_eq!(owed(&published), 1);
        observer.read(&[message(b'C', b"COPY 1\0"), ready(b'I')].concat());
        assert_eq!(owed(&published), 0);
    }

    #[test]
    fn answered_resolves_once_nothing_is_owed() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let (published, mut observer) = started();
        runtime.block_on(published.answered());
        observer.wrote(&message(b'F', &[0; 4]));
        let waiting = published.clone();
        let task = runtime.spawn(async move { waiting.answered().await });
        runtime.block_on(tokio::task::yield_now());
        assert!(!task.is_finished());
        observer.read(&ready(b'I'));
        runtime.block_on(task).unwrap();
    }

    #[test]
    fn the_answer_to_an_ssl_request_is_not_a_frame() {
        // `N`: the server has no TLS, and the session goes on in plain text.
        let published = Published::new();
        let mut observer = Observer::new(published.clone(), true);
        observer.wrote(&untyped(&[4, 0xd2, 0x16, 0x2f]));
        observer.read(b"N");
        observer.wrote(&untyped(b"\0\x03\0\0user\0app\0\0"));
        observer.read(&startup(77));
        assert_eq!(published.process_id(), 77);
        assert_eq!(owed(&published), 0);
        observer.wrote(&statement());
        assert_eq!(owed(&published), 1);

        // Without knowing about the answer, the frames would be misread.
        let published = Published::new();
        let mut observer = Observer::new(published.clone(), false);
        observer.read(&[b"N".as_slice(), &startup(77)].concat());
        assert_ne!(published.process_id(), 77);
    }

    #[test]
    fn after_a_handshake_frames_start_at_once() {
        let published = Published::new();
        let mut plain = Observer::new(published.clone(), true);
        plain.wrote(&untyped(&[4, 0xd2, 0x16, 0x2f]));
        plain.read(b"S");
        let mut tls = plain.restart();
        tls.wrote(&untyped(b"\0\x03\0\0user\0app\0\0"));
        tls.read(&startup(5));
        assert_eq!(published.process_id(), 5);
        assert_eq!(published.subscribe().borrow().count, 1);
        assert_eq!(owed(&published), 0);
    }

    #[test]
    fn unknown_statuses_and_broken_lengths_are_ignored() {
        let (published, mut observer) = started();
        observer.read(
            &[
                message(b'Z', b"?"),
                // A length shorter than itself: read as an empty body.
                vec![b'X', 0, 0, 0, 1],
                message(b'Z', b""),
            ]
            .concat(),
        );
        assert_eq!(published.subscribe().borrow().count, 1);
        assert_eq!(owed(&published), 0, "never below nothing");
    }

    #[test]
    fn long_messages_keep_only_what_is_needed() {
        let (published, mut observer) = started();
        observer.wrote(&statement());
        let rows: Vec<u8> = (0..50)
            .flat_map(|i| message(b'D', &vec![b'x'; 1000 + i]))
            .collect();
        observer.read(&[rows, ready(b'T')].concat());
        assert_eq!(state(&published), TransactionState::InTransaction);
        assert_eq!(owed(&published), 0);
    }

    proptest! {
        /// However the reads and writes split the streams, the observer sees the same
        /// messages.
        #[test]
        fn splitting_the_streams_anywhere_changes_nothing(
            cuts in proptest::collection::vec(0usize..200, 0..20),
            process_id in any::<u32>(),
            statuses in proptest::collection::vec(prop_oneof![
                Just(b'I'), Just(b'T'), Just(b'E')
            ], 0..10),
        ) {
            let split = |bytes: &[u8]| -> Vec<Vec<u8>> {
                let mut cuts: Vec<usize> =
                    cuts.iter().map(|cut| cut % (bytes.len() + 1)).collect();
                cuts.push(0);
                cuts.push(bytes.len());
                cuts.sort_unstable();
                cuts.windows(2).map(|pair| bytes[pair[0]..pair[1]].to_vec()).collect()
            };
            let mut sent = [untyped(&[4, 0xd2, 0x16, 0x2f]), untyped(b"\0\x03\0\0user\0\0")].concat();
            let mut received = [b"N".as_slice(), &startup(process_id)].concat();
            for status in &statuses {
                sent.extend(statement());
                received.extend(message(b'T', &[0; 7]));
                received.extend(message(b'D', &[1; 33]));
                received.extend(ready(*status));
            }
            let published = Published::new();
            let mut observer = Observer::new(published.clone(), true);
            for chunk in split(&sent) {
                observer.wrote(&chunk);
            }
            prop_assert_eq!(owed(&published), statuses.len() as u64);
            for chunk in split(&received) {
                observer.read(&chunk);
            }
            prop_assert_eq!(published.process_id(), process_id);
            prop_assert_eq!(owed(&published), 0);
            let ready = *published.subscribe().borrow();
            prop_assert_eq!(ready.count, statuses.len() as u64 + 1);
            let last = statuses.last().map_or(TransactionState::Idle, |s| state_of(*s).unwrap());
            prop_assert_eq!(ready.state, last);
        }
    }
}
