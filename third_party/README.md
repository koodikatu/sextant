# Vendored and patched crates

Each crate here replaces a crates.io release through `[patch.crates-io]` in the root `Cargo.toml`.
Every entry must say why it exists and when it can be removed.

## `xattr-0.2.3`

- **Pulled in by:** `gpui 0.2.2` → `gpui_http_client` → `zed-async-tar` → `xattr 0.2.3`
- **Problem:** `libc >= 0.2.190` (required by current `getrandom`/`mio`) removed `libc::ENOATTR` on
  Linux and Android, so `xattr 0.2.3` no longer compiles.
- **Patch:** on Linux/Android, `ENOATTR` is defined as `libc::ENODATA`, which is the value it always
  aliased. No other change. Upstream license (MIT/Apache-2.0) files are kept.
- **Remove when:** gpui is upgraded to a release that no longer depends on `xattr 0.2`.
