# Roadmap

## v0.1: first working version

The first public release. The repository becomes public when v0.1 ships.

**Core**

- **Connections:** create, edit and test connections. Passwords live in the OS keychain. TLS with
  every `sslmode`. Environment tags (dev, staging, prod) with color, and a read-only mode.
- **Schema browser:** databases, schemas, tables, views, columns, indexes, constraints, functions.
  Loaded on a separate metadata connection, lazily and cancellably.
- **SQL editor:** syntax highlighting, schema-aware autocomplete, running a statement, a selection
  or a whole script, and actionable errors that jump to the error position.
- **Results grid:** streaming, virtualized for 1M+ rows, with copy and type-aware rendering.
- **Query cancellation** through a real PostgreSQL cancel request.
- **Transactions:** auto-commit toggle, always-visible transaction state, and confirmation before
  destructive statements on protected connections.
- **Command palette** with rebindable shortcuts for every action.
- **Light and dark themes**, following the system.

**Also in v0.1**

- **Inline row editing:** edit, insert and delete rows in the grid, with a preview of the
  generated SQL before it runs.
- **Export results** to CSV, JSON and SQL `INSERT` statements.
- **Query history:** a searchable history of executed queries, plus saved queries.

**Platforms:** macOS on Apple Silicon (`.dmg`, unsigned), and Linux x86_64 and aarch64 (`.deb`,
`.rpm`).

## After v0.1

Planned for the release after v0.1:

- **AI assistants over MCP** (#41): the assistant the user already works with creates, changes
  and deletes SQL scripts in Sextant through the Model Context Protocol, for the user to review
  and run. Off by default; Sextant never runs SQL for an assistant (ADR 0024).
- **Product tour** (#165): a short, skippable tour for first-time users that points at the real
  workspace areas and their shortcuts. Offered once from the empty state, never blocks the
  window, and can be replayed from the command palette.
- **Connection folders** (#178): group saved connections in folders in the sidebar, one level
  deep, with folders that collapse, keep their state between runs and stay visible while
  searching. Everything works from the keyboard and the command palette; connections can also
  be dragged into a folder, between folders and out to the top level with the mouse (#189).

## Later

Not in v0.1, in no particular order: SSH tunnels, signed and notarized macOS builds, data import,
ER diagrams, a visual query builder, Flatpak, translations beyond English, and more database
engines.

## Before the repository becomes public

- [ ] Quick trademark check for "Sextant" (USPTO, EUIPO) in the software class.
- [ ] Add the conduct contact in `CODE_OF_CONDUCT.md`.
- [ ] Enable **Private vulnerability reporting** in the repository settings (see `SECURITY.md`).
- [x] Protect `main`: require the **CI passed** check and pull requests.
- [ ] README: screenshots and install instructions for the v0.1 packages.
- [ ] Review the full history for anything private (`gitleaks` runs in CI, plus a manual read).
- [x] Add a `release` Claude skill once the release workflow exists (packaging task).
