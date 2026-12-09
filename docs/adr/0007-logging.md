# ADR 0007: Logging with `tracing` and privacy-safe defaults

- Status: accepted
- Date: 2026-12-08

## Context

Bug reports need logs: what the app did, which version it was, and what failed. A database client
also handles exactly the data that must never end up in a log file that users paste into a public
issue: passwords, connection strings, query text and result values (rules §6). The logging setup
has to make the safe thing the default, not something each call site remembers.

gpui and most of our dependencies log through the `log` crate. `tokio-postgres`, which
`sextant-pg` will use (ADR 0002), logs statement text and bound parameter values at `debug`.

## Decision

- **`tracing` is the logging facade.** Library crates use only the `tracing` macros. Only the
  binary (`crates/app`) depends on `tracing-subscriber` and `tracing-appender` and installs the
  subscriber. Records from the `log` crate are forwarded to it, so gpui's logs land in the same
  file.
- **One log file per day in the platform log directory**, kept for 7 days: `~/Library/Logs/Sextant`
  on macOS, `$XDG_STATE_HOME/sextant` (default `~/.local/state/sextant`) on Linux. The directory is
  private to the user. Writing happens on a background thread. If the directory can't be used, the
  app logs to standard error and says why; logging problems never stop the app.
- **The level is `info` by default.** `SEXTANT_LOG` overrides it with `tracing` filter directives
  (`debug`, `info,sextant=debug` for all of Sextant's crates, `info,sextant_pg=trace`). An invalid value falls back to `info` with a warning.
- **Secrets can't print themselves.** `sextant_core::secret::Secret` and `ConnectionString` have
  redacting `Debug` and `Display`; the value is only reachable through an explicit `expose()`.
  Types that hold a secret store it in one of these, so deriving `Debug` on them stays safe.
- **No query text or result values.** `tokio_postgres` and `postgres_protocol` are capped at
  `info` whatever `SEXTANT_LOG` says. Our own code never logs SQL or values. A future "log queries"
  setting is the only thing that may lift this, and only when the user turns it on.
- **Connection details are `debug`.** At `info`, a connection attempt is logged without host,
  database or user, since logs are shared publicly.
- **Panics are logged** with their message and location before the default panic hook runs.

## Consequences

- A log file is always available for bug reports, and `CONTRIBUTING.md` explains where to find it.
- New secret-holding types must use `Secret` or `ConnectionString` (or implement a redacting
  `Debug` with a test). Reviewers check new log statements for query text and values.
- Timestamps are in UTC (the `tracing-subscriber` default), which avoids reading the local time
  zone and keeps reports from different users comparable.
- Rotation is by day, not by size. A very chatty `SEXTANT_LOG=trace` session can produce a large
  file for that day; the default `info` level keeps files small.
