# RustDB

A fast, modern, keyboard-first PostgreSQL client, built in Rust with [gpui](https://gpui.rs).

> Status: early development. Nothing usable yet.

## Platforms

- macOS on Apple Silicon (`.dmg`, unsigned for now)
- Linux x86_64 and aarch64: Debian stable and current Fedora (`.deb`, `.rpm`), Wayland and X11

## Building

The Rust toolchain is pinned in `rust-toolchain.toml`; `rustup` installs it automatically.

### Linux system packages

Fedora:

```sh
sudo dnf install gcc libxkbcommon-devel libxkbcommon-x11-devel wayland-devel libxcb-devel \
  fontconfig-devel freetype-devel vulkan-loader openssl-devel
```

Debian:

```sh
sudo apt install build-essential libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libxcb1-dev libfontconfig-dev libfreetype-dev libvulkan1 libssl-dev
```

### macOS

Install the Xcode command line tools: `xcode-select --install`.

### Run

```sh
cargo run -p rustdb
```

## Testing

```sh
cargo nextest run --workspace
```

PostgreSQL integration tests start real servers in containers, so Docker or Podman must be
running. See `CLAUDE.md` for the testing and coverage rules.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option.
