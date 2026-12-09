# ADR 0010: Value model and decoding: exact values, PostgreSQL's own text forms

- Status: accepted
- Date: 2026-12-09

## Context

The results grid, copy, export and inline editing all need values that are exact and look the
way PostgreSQL users expect. A database client must handle every type a server can return,
including types it doesn't know (PostGIS and other extensions, geometric types, composites),
without ever failing a query because of a value.

Common Rust date libraries (chrono, time, jiff) don't cover PostgreSQL's full range: dates run
from 4713 BC to 5874897 AD and both dates and timestamps have `infinity`. `numeric` holds up to
131072 digits before the point plus `NaN` and the infinities, more than any decimal crate. And
`tokio-postgres` requests every result column in binary format in the extended protocol.

## Decision

- **`sextant_core::value::Value`** is one enum covering null, bool, the integers, `numeric`,
  floats, text, `bytea`, the date and time types, `interval`, `uuid`, `json`/`jsonb`, arrays,
  enums, ranges and multiranges, the network types, and `Unknown(text)` for everything else.
  Domains are stored as their base type.
- **Values keep PostgreSQL's representation**: dates are days and timestamps microseconds since
  2000-01-01, intervals keep months, days and microseconds apart, `numeric` keeps its exact
  canonical digits. The calendar and formatting code is our own, so every value the server can
  hold fits.
- **The text form is PostgreSQL's own output** with default settings (`DateStyle` ISO,
  `IntervalStyle` postgres, `bytea_output` hex, `extra_float_digits` 1): what `psql` shows, and
  valid input that reads back as the same value. Floats use the Ryu algorithm through the `ryu`
  crate, adjusted to PostgreSQL's choice of never picking digits exactly halfway to a
  neighbouring float. Copy uses the complete text form; the grid uses `Value::display`, which
  formats only the part it shows and reports `bytea` sizes separately so the UI can word them
  through the message catalog.
- **`timestamp with time zone` is shown in the session's time zone.** Each session publishes the
  `TimeZone` setting the server reports, so it follows `SET TIME ZONE`, and resolves it with
  `jiff`: IANA names from the system's time zone database (bundled where there is none) and the
  POSIX-style specifications PostgreSQL uses for offsets. A name we can't resolve falls back to
  UTC; the UTC offset is always printed, so values stay unambiguous. `sextant-core` only uses
  `jiff`'s types; loading the database happens in `sextant-pg`.
- **Decoding lives in `sextant-pg`**: a `Decoder` per column, built once from the column's type,
  reads either wire format. Anything it can't read becomes `Value::Unknown` with the server's
  text instead of an error. `Decoder::format` says which format to request: binary when every
  part of the type has a binary decoder, text otherwise, because the text form is the only
  readable one for unknown types.

## Consequences

- Text-format decoding expects PostgreSQL's default output settings. Text in another
  `DateStyle` or `IntervalStyle` still shows what the server sent, as `Value::Unknown`.
- `tokio-postgres` can't yet request text format for some columns only, so through the extended
  protocol an unknown type arrives in binary and can only be shown as hex. The query engine has
  to request text format for those columns; a follow-up issue tracks it.
- Values that match the server's own text form exactly are a testable promise: the
  integration tests compare every decoded type with the server's output on every supported
  version.
