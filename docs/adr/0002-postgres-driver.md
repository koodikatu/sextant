# ADR 0002: tokio-postgres as the PostgreSQL driver

- Status: accepted
- Date: 2026-12-08

## Context

A database client needs more than an application-style ORM or query builder: it must stream
arbitrarily large result sets, cancel running queries, see raw type OIDs to render any column type,
and support `COPY` for import/export.

Options considered:

- **`tokio-postgres`**: a low-level async client. It supports row streaming via portals,
  `CancelToken`, raw `Type`/OID access, `COPY IN/OUT`, and TLS through pluggable connectors.
- **`sqlx`**: higher level and focused on compile-time-checked queries for applications. It gives
  less control over streaming and cancellation and has a weaker story for dynamic, unknown result
  shapes.
- **libpq via FFI**: the reference implementation, but it requires `unsafe` code and a system
  dependency.

## Decision

Use `tokio-postgres` (MIT OR Apache-2.0) inside `sextant-pg`, running on a Tokio runtime owned by
that crate. Results are handed to the UI over channels; gpui's executors never await Tokio futures
directly.

## Consequences

- We implement our own decoding for types `tokio-postgres` doesn't cover, falling back to the
  text representation for unknown types.
- `sextant-pg` is the only crate that depends on Tokio.
