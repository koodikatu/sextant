# ADR 0024: AI assistants reach their scripts over MCP, through a private socket

- Status: accepted
- Date: 2026-12-10

## Context

Users already work with AI assistants that know their code (in an editor, a terminal or a chat
app). When such an assistant writes SQL, the query travels to Sextant by clipboard: copy, switch
window, new tab, paste, pick the connection, and again for every change (#41). DBeaver answers
with a second, built-in assistant that needs an API key and knows nothing about the user's code.

Sextant should instead let the assistant the user already has put scripts into Sextant, for the
user to review and run. Five decisions were needed: the protocol, the transport, where the code
lives, how the protocol is implemented, and what a "script" is in the store.

## Decision

- **The Model Context Protocol (MCP).** It is the one interface that works from terminal agents
  and from desktop chat apps, and the server describes its own tools, so users write no glue.
  The tools are `list_connections`, `list_scripts`, `read_script`, `create_script`,
  `update_script` and `delete_script`, with MCP's read-only and destructive hints. None runs SQL.
  None returns rows, plans, schema, hosts, user names, passwords or the user's own scripts.
- **Transport: `sextant mcp` over stdio, forwarding to the running app over a Unix domain
  socket.** The MCP client starts `sextant mcp`, a small bridge that answers `initialize`,
  `ping` and `tools/list` itself and forwards each `tools/call` to the app. The app listens on
  `mcp.sock` in a directory of its own, created `0700` (the socket is `0600`), in
  `$XDG_RUNTIME_DIR/sextant` on Linux and `$TMPDIR/sextant` on macOS; both are private to the
  user already. **The app opens no TCP port, not even on localhost**, and it listens only while
  the user has turned access on (`assistants.access`, off by default). The bridge holds no
  state; the app owns the scripts and is the only writer. When nothing listens, every tool call
  fails with a message that tells the assistant to ask the user to start Sextant and run "Set up
  AI assistant access". The bridge does not start the app.
  Alternatives considered:
  - A folder of `.sql` files that Sextant watches: only works for assistants with file access,
    can't pick a connection or open a tab, and the assistant must be told the path each time.
  - A CLI only (`sextant script create …`): works for terminal agents, not for chat apps. It
    can be added later on the same socket.
  - A `sextant://` link: one way only; it can create, not change or delete.
  - MCP over HTTP on localhost: an open port needs tokens and protection against requests from
    web pages. stdio plus a private socket has neither problem.
  - A chat panel inside Sextant: needs API keys and network calls from the app, against rules
    §6, and still doesn't know the user's code.
- **A new crate, `crates/mcp` (`sextant-mcp`),** holds the protocol: JSON-RPC messages, the tool
  definitions and their argument types, the socket (listener and client) and the bridge. It
  depends only on `core`. `ui` uses it to listen and answer; `app` uses it to run
  `sextant mcp`. What each tool does to the scripts lives in `ui`
  (`sextant_ui::assistants::tools`), as plain functions over the store, because it joins the
  store with the app's connections and open editors.
- **A minimal JSON-RPC layer instead of an MCP SDK.** The bridge needs four methods, over
  stdio, as a server only. An SDK (such as `rmcp`) brings an async runtime, macros and
  transports Sextant doesn't use; the minimal layer is about 150 lines on `serde_json`, which is
  already in the tree, and property tests cover its messages. The bridge speaks MCP revisions
  2025-06-18, 2025-03-26 and 2024-11-05.
- **A script is a saved query (#25) that an assistant created.** The query database (ADR 0020)
  gets migration 2: `description`, `created_by` (the client's name; `NULL` for the user's own
  queries), `changed_by`, `revision` and `deleted_at`. Assistants see and change only rows with
  `created_by` set; the user sees all of them in the saved queries, labelled with the assistant.
  Every change raises the revision. An assistant's update or deletion based on an older
  revision is refused with a conflict. Before each call, the app saves the text the user typed
  into the open editors of assistants' scripts, so a change the user made is always newer than
  what the assistant read. A deletion only sets `deleted_at`: the user restores the script with
  "Restore deleted assistant script" for 30 days, after which it is removed when the database
  opens.
- **The app shows each change and takes no focus.** A new script opens in a background tab
  labelled with the assistant's name; a change to an open script replaces its text as one undo
  step, keeping the cursor, and never replaces text the user hasn't saved yet; a short
  notification names the assistant and the change. Calls are answered one at a time on the UI
  thread; the store work runs on the background executor.
- **Messages for assistants are English, in `sextant-mcp`.** Tool descriptions and error
  messages are read by the assistant, not shown in Sextant's interface, so they are not in the
  Fluent catalog (ADR 0004). A snapshot test keeps every change to the tool list visible.

## Consequences

- The rules allow local IPC with the user's own processes and still forbid listening network
  ports (rules §6, updated in the same change).
- Sockets are a Unix feature; both supported platforms have them. Windows support would need
  a named pipe behind the same `ipc` interface.
- An assistant's client name is whatever the client says it is. It is a label, not an identity:
  anything running as the user could reach the socket anyway, as it could reach the query
  database itself.
- Script text never goes to the log, and nothing from a database is sent to an assistant.
  Sending more (schema names, query plans, the user's own scripts) needs its own decision and
  its own switch.
