# ADR 0012: TLS crypto provider: aws-lc-rs, for post-quantum key exchange

- Status: accepted
- Date: 2026-12-09
- Amends: ADR 0009 (its choice of the *ring* crypto provider)

## Context

ADR 0009 put PostgreSQL TLS on rustls with the *ring* crypto provider. Since rustls 0.23.48,
`rustls::crypto::ring::default_provider()` is deprecated because *ring* has no post-quantum key
exchange, and `sextant-pg` kept it behind an `#[expect(deprecated)]`.

Without post-quantum key exchange, traffic recorded today can be decrypted once a large enough
quantum computer exists ("harvest now, decrypt later"). Database sessions carry credentials and
the data itself, which often stays sensitive for years. The hybrid group X25519MLKEM768
(ML-KEM-768 together with X25519, RFC 10024) protects against that and stays as strong as X25519
if ML-KEM turns out to be weak.

PostgreSQL servers offer the group from PostgreSQL 18 on (its `ssl_groups` setting replaces
`ssl_ecdh_curve`, which only took one elliptic curve), built against OpenSSL 3.5 or later, with
the group listed in `ssl_groups`. PostgreSQL 18's default is `X25519:prime256v1`, so today the
server administrator opts in. Managed services and distributions with OpenSSL 3.5 (Debian 13,
current Fedora, the official Alpine images) already make that possible.

The options:

1. **aws-lc-rs**, rustls's default provider. AWS-LC is a C library (a BoringSSL fork) with
   formally verified parts, a FIPS-validated sibling, and X25519MLKEM768 preferred by default.
   Its build script compiles AWS-LC with the `cc` crate: on macOS arm64 and Linux x86_64 and
   aarch64 it needs the C compiler *ring* already needed, and no CMake, NASM or bindgen.
   `aws-lc-sys` used to carry the OpenSSL license; AWS-LC has since relicensed the
   OpenSSL-derived code, and `aws-lc-sys` 0.47 is `ISC AND (Apache-2.0 OR ISC) AND Apache-2.0
   AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0)`,
   all of which `deny.toml` and `about.toml` already allow.
2. **A pure-Rust provider with ML-KEM.** `rustls-graviola` (by the rustls author) has
   X25519MLKEM768 and builds with rustc alone, but describes itself as "very new, so exercise
   due caution", and on x86_64 needs AVX2, ADX and BMI2 (CPUs from about 2014 on).
   `rustls-rustcrypto` is a pre-release and unaudited. Pairing *ring* with RustCrypto's `ml-kem`
   in our own key exchange group would make Sextant maintain cryptographic glue code.
3. **Stay on *ring*** with a dated note: no build change, but no post-quantum key exchange, a
   deprecated API, and a provider rustls is moving away from.

Measured on Linux x86_64 (release builds, 6 build jobs, a loaded machine):

| | *ring* | aws-lc-rs |
|---|---|---|
| Clean build of rustls and the provider | 8 s | 27 s |
| Stripped binary linking `sextant-pg`'s connect path | 2.99 MB | 5.12 MB (+2.1 MB) |
| ClientHello size | 307 bytes | 1,472 bytes (ML-KEM share) |
| Each further ClientHello (key generation) | 0.50 ms (P-384 share) | 0.06 ms |
| First TLS use in a process (seeding the random generator) | under 1 ms | about 50 ms |

The `sextant` binary does not open database connections yet, so link-time optimization removes
all TLS code from it today and its size is unchanged; the second row is what the provider will
add once it does (about 5% of the 40 MB stripped app). Cold start is unaffected: the provider is
only created when a connection is planned, on the `sextant-pg` runtime, never on the UI thread.

## Decision

- **rustls uses the aws-lc-rs provider** (`rustls/aws_lc_rs`), with its default key exchange
  groups: X25519MLKEM768 first, then the classical groups (P-384, X25519, P-256) for servers
  without it. A server that offers the hybrid group gets it; any other server negotiates a
  classical group as before, at worst after a HelloRetryRequest, as with *ring*.
- **The test certificates (`rcgen`) use aws-lc-rs too**, so Sextant's own code uses one
  cryptography library. *ring* stays in the dev-dependency tree only through the container
  runtime client (`bollard`); it is not in the shipped application.
- **No deprecated rustls API** is left in `sextant-pg`.
- **A TLS test server can offer only X25519MLKEM768**
  (`TestServer::start_tls_post_quantum_only`). On PostgreSQL 18 and later, a test connects to it
  with `prefer`, `require` and `verify-full`, so a regression to a classical-only provider fails
  the test suite.
- **No FIPS build.** The `fips` feature needs CMake and Go and is not needed for v0.1.

## Consequences

- PostgreSQL sessions get post-quantum key exchange wherever the server offers it, with no
  setting in Sextant.
- Building needs a C compiler, as before, but compiles AWS-LC: about 20 s more for a clean
  build. Cached CI builds don't pay it again.
- The application grows by about 2 MB once it links the connection code.
- The first TLS connection of a process takes about 50 ms more while AWS-LC seeds its random
  number generator. It happens on the `sextant-pg` runtime and is well inside a connection
  attempt's usual latency.
- `aws-lc-sys` is a large C dependency, so its security advisories matter. `cargo deny` checks
  them daily like every other crate's.
- Revisit when a pure-Rust provider with ML-KEM is mature (graviola leaving its "very new"
  status, or an audited RustCrypto provider): switching back to a Rust-only build would remove
  the C library.
