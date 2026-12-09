# Vendored and patched crates

Each crate here replaces a crates.io release through `[patch.crates-io]` in the root `Cargo.toml`.
Every entry must say why it exists and when it can be removed.

The directory is excluded from the workspace (`[workspace] exclude`), so the crates here build as
dependencies: our lints, formatting and tests don't apply to them, and they keep their upstream
form. Each crate is the published release's source with our patch applied; the patch itself is
kept next to it as `<crate>.patch`, so it can be reviewed, re-applied to a new release and
proposed upstream.

## tokio-postgres

- **Release:** 0.7.19 (`src/`, licenses, README and changelog from the crates.io package). Its
  tests, benchmarks and dev-dependencies are left out of the manifest, because they are not
  vendored.
- **Patch:** [`tokio-postgres.patch`](tokio-postgres.patch) adds two methods:
  - `Client::query_raw_with_result_formats`, which passes the result format codes of the
    extended protocol's `Bind` message to the server, instead of always requesting binary.
  - `Client::prepare_with_type_lookup`, which passes the OIDs of the types the driver doesn't
    know to a function the caller gives, instead of looking them up with catalog queries on the
    same connection.
- **Why:**
  - Result formats: the query engine requests each result column in the format its decoder
    reads: binary for types Sextant decodes, text for every other type (extension types,
    geometric types, composites, ...). Text is the only readable form of a type Sextant doesn't
    know, and the only format of a type without a binary send function, which would otherwise
    fail the whole query. See ADR 0016.
  - Type lookup: the user's session runs nothing but the user's SQL (development rules §6), so
    the types of its statements are looked up on the metadata session. See ADR 0021.
- **Remove when:** a `tokio-postgres` release lets the caller choose result formats per column
  (#76) and supply the type lookup (#123).
  Then switch `sextant_pg::execute` and `Session::prepare` to those APIs, delete this
  directory's crate and patch, and remove the `[patch.crates-io]` entry. If only one of them
  ships, drop its part of the patch.
- **Updating to a new release:** copy the new release's package into `tokio-postgres/`, drop the
  same manifest sections, apply the patch with `git apply --directory=third_party/tokio-postgres
  third_party/tokio-postgres.patch`, resolve what doesn't apply, and regenerate the patch by
  diffing `src/` with the unchanged release's.
