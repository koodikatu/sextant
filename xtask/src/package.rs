//! `cargo xtask package`: release packages for the platform it runs on (ADR 0007).
//!
//! - Linux: a `.deb` (cargo-deb) and a `.rpm` (cargo-generate-rpm), from the metadata in
//!   `crates/app/Cargo.toml`.
//! - macOS: `Sextant.app` inside a `.dmg`, ad-hoc signed (real signing and notarization come
//!   later).
//!
//! Packages land in `target/package/`. Every package contains the project licenses and the
//! third-party notices from `cargo xtask licenses`. Releases are built only by CI
//! (`.github/workflows/release.yml`); a local run is for checking the packaging itself.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::{cargo, exec, path_str, require_tool};

/// The application identifier. Must match `sextant_core::APP_ID`, which a test in `crates/app`
/// checks against the packaging files.
const APP_ID: &str = "io.github.koodikatu.Sextant";
/// The product name, as in `sextant_core::APP_NAME`.
const APP_NAME: &str = "Sextant";
/// The binary's name.
const BIN: &str = "sextant";
/// The oldest macOS release we support: the previous major release (development rules §1).
const MINIMUM_MACOS: &str = "15.0";

/// Where packages are written, relative to the workspace root.
pub const OUT_DIR: &str = "target/package";

/// Builds the release binary and the packages for the current platform.
pub fn run(root: &Path, version: &str) -> Result<()> {
    let out = root.join(OUT_DIR);
    if out.exists() {
        fs::remove_dir_all(&out).with_context(|| format!("removing {}", out.display()))?;
    }
    fs::create_dir_all(&out)?;

    crate::licenses(root)?;
    let mut build = cargo(root, &["build", "--release", "--locked", "-p", BIN]);
    // Smaller packages; local release builds keep their symbols for profiling.
    build.env("CARGO_PROFILE_RELEASE_STRIP", "symbols");
    if cfg!(target_os = "macos") {
        build.env("MACOSX_DEPLOYMENT_TARGET", MINIMUM_MACOS);
    }
    exec(&mut build)?;

    let binary = root.join("target/release").join(BIN);
    check_version_output(&binary, version)?;
    // The package metadata takes build outputs from `target/release/`.
    fs::copy(
        root.join(crate::LICENSES_FILE),
        root.join("target/release/THIRD_PARTY_LICENSES.md"),
    )?;

    if cfg!(target_os = "linux") {
        linux(root, &out)?;
    } else if cfg!(target_os = "macos") {
        macos(root, &out, &binary, version)?;
    } else {
        bail!("packaging is only supported on Linux and macOS");
    }

    println!("\nPackages in {}:", out.display());
    for entry in fs::read_dir(&out)? {
        let path = entry?.path();
        if path.is_file() {
            println!("  {}", path.display());
        }
    }
    Ok(())
}

/// Runs `<binary> --version` and checks it prints `Sextant <version>`.
fn check_version_output(binary: &Path, version: &str) -> Result<()> {
    let output = Command::new(binary)
        .arg("--version")
        .output()
        .with_context(|| format!("running {} --version", binary.display()))?;
    let printed = String::from_utf8_lossy(&output.stdout);
    let expected = format!("{APP_NAME} {version}");
    if !output.status.success() || printed.trim() != expected {
        bail!(
            "`{} --version` printed {:?}, expected {expected:?}",
            binary.display(),
            printed.trim()
        );
    }
    Ok(())
}

fn linux(root: &Path, out: &Path) -> Result<()> {
    let desktop = root.join(format!("packaging/linux/{APP_ID}.desktop"));
    let metainfo = root.join(format!("packaging/linux/{APP_ID}.metainfo.xml"));
    require_tool_with(
        "desktop-file-validate",
        "--help",
        "install desktop-file-utils",
    )?;
    exec(Command::new("desktop-file-validate").arg(&desktop))?;
    require_tool("appstreamcli", "install appstream")?;
    exec(Command::new("appstreamcli").args(["validate", "--no-net", path_str(&metainfo)?]))?;

    let out_arg = format!("{}/", path_str(out)?);
    // Without dpkg-shlibdeps, cargo-deb leaves out the library dependencies and the .deb would
    // install but not run. Release builds must have it; a local run on a non-Debian system skips
    // the .deb instead.
    if tool_on_path("dpkg-shlibdeps") {
        require_tool_with(
            "cargo-deb",
            "--version",
            "see the release section of CONTRIBUTING.md",
        )?;
        exec(&mut cargo(
            root,
            &["deb", "-p", BIN, "--no-build", "--output", &out_arg],
        ))?;
    } else if std::env::var_os("CI").is_some() {
        bail!("`dpkg-shlibdeps` is missing: build the packages on Debian (install dpkg-dev)");
    } else {
        println!(
            "\nSkipping the .deb: `dpkg-shlibdeps` is missing, so its library dependencies \
             would be wrong. Build it on Debian or Ubuntu (dpkg-dev)."
        );
    }
    require_tool_with(
        "cargo-generate-rpm",
        "--version",
        "see the release section of CONTRIBUTING.md",
    )?;
    exec(&mut cargo(
        root,
        &["generate-rpm", "-p", "crates/app", "--output", &out_arg],
    ))
}

fn macos(root: &Path, out: &Path, binary: &Path, version: &str) -> Result<()> {
    for tool in ["sips", "iconutil", "plutil", "codesign", "hdiutil"] {
        if !tool_on_path(tool) {
            bail!("`{tool}` is missing: install the Xcode command line tools");
        }
    }

    let app = out.join(format!("{APP_NAME}.app"));
    let contents = app.join("Contents");
    let macos_dir = contents.join("MacOS");
    let resources = contents.join("Resources");
    fs::create_dir_all(&macos_dir)?;
    fs::create_dir_all(&resources)?;

    fs::copy(binary, macos_dir.join(BIN))?;

    let template = fs::read_to_string(root.join("packaging/macos/Info.plist"))?;
    let plist = fill_template(
        &template,
        &[
            ("bundle_version", &bundle_version(version)?),
            ("minimum_macos", MINIMUM_MACOS),
        ],
    )?;
    let plist_path = contents.join("Info.plist");
    fs::write(&plist_path, plist)?;
    exec(Command::new("plutil").arg("-lint").arg(&plist_path))?;

    icns(root, out, &resources.join(format!("{APP_NAME}.icns")))?;
    for file in ["LICENSE-MIT", "LICENSE-APACHE"] {
        fs::copy(root.join(file), resources.join(file))?;
    }
    fs::copy(
        root.join(crate::LICENSES_FILE),
        resources.join("THIRD_PARTY_LICENSES.md"),
    )?;

    // Ad-hoc signature: Apple Silicon refuses to run unsigned code, and the bundle needs a seal
    // that covers Info.plist and the resources. This is not a Developer ID signature.
    exec(
        Command::new("codesign")
            .args(["--force", "--sign", "-", "--timestamp=none"])
            .arg(&app),
    )?;
    exec(
        Command::new("codesign")
            .args(["--verify", "--strict", "--verbose=2"])
            .arg(&app),
    )?;

    // The disk image shows the app next to a link to /Applications, to drag it across.
    let staging = out.join("dmg");
    fs::create_dir_all(&staging)?;
    exec(
        Command::new("ditto")
            .arg(&app)
            .arg(staging.join(format!("{APP_NAME}.app"))),
    )?;
    std::os::unix::fs::symlink("/Applications", staging.join("Applications"))?;
    let dmg = out.join(dmg_name(version, std::env::consts::ARCH));
    let volume = format!("{APP_NAME} {version}");
    let mut hdiutil = Command::new("hdiutil");
    hdiutil
        .args(["create", "-volname", &volume, "-srcfolder"])
        .arg(&staging)
        .args(["-fs", "HFS+", "-format", "UDZO", "-ov"])
        .arg(&dmg);
    // hdiutil sometimes fails with "Resource busy" on CI machines; a retry succeeds.
    let mut attempt = 1;
    while let Err(err) = exec(&mut hdiutil) {
        if attempt == 3 {
            return Err(err);
        }
        attempt += 1;
        println!("hdiutil failed, retrying ({attempt}/3)");
    }
    fs::remove_dir_all(&staging)?;
    // Only the disk image is a release artifact; the bundle is inside it.
    fs::remove_dir_all(&app)?;
    Ok(())
}

/// Builds `Sextant.icns` from the 1024 px icon with `sips` and `iconutil`.
fn icns(root: &Path, out: &Path, dest: &Path) -> Result<()> {
    let source = root.join("assets/icons/sextant-1024.png");
    let iconset = out.join(format!("{APP_NAME}.iconset"));
    fs::create_dir_all(&iconset)?;
    for (file, pixels) in iconset_entries() {
        let pixels = pixels.to_string();
        exec(
            Command::new("sips")
                .args(["-z", &pixels, &pixels])
                .arg(&source)
                .arg("--out")
                .arg(iconset.join(file)),
        )?;
    }
    exec(
        Command::new("iconutil")
            .args(["-c", "icns"])
            .arg(&iconset)
            .arg("-o")
            .arg(dest),
    )?;
    fs::remove_dir_all(&iconset)?;
    Ok(())
}

/// The files an `.iconset` directory needs, with their size in pixels.
fn iconset_entries() -> Vec<(String, u32)> {
    let mut entries = Vec::new();
    for points in [16, 32, 128, 256, 512] {
        entries.push((format!("icon_{points}x{points}.png"), points));
        entries.push((format!("icon_{points}x{points}@2x.png"), points * 2));
    }
    entries
}

/// `CFBundleVersion` and `CFBundleShortVersionString` accept only dot-separated numbers, so a
/// pre-release version such as `0.2.0-rc.1` becomes `0.2.0`.
fn bundle_version(version: &str) -> Result<String> {
    let core = version
        .split(['-', '+'])
        .next()
        .unwrap_or_default()
        .to_owned();
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 || parts.iter().any(|p| p.parse::<u64>().is_err()) {
        bail!("version `{version}` is not MAJOR.MINOR.PATCH");
    }
    Ok(core)
}

/// The disk image's file name, for example `Sextant-0.1.0-arm64.dmg`.
fn dmg_name(version: &str, arch: &str) -> String {
    let arch = match arch {
        "aarch64" => "arm64",
        other => other,
    };
    format!("{APP_NAME}-{version}-{arch}.dmg")
}

/// Replaces every `{{key}}` in `template`. Fails on an unknown or missing placeholder, so a
/// template change can't ship a literal `{{...}}`.
fn fill_template(template: &str, values: &[(&str, &str)]) -> Result<String> {
    let mut filled = template.to_owned();
    for (key, value) in values {
        let placeholder = format!("{{{{{key}}}}}");
        if !filled.contains(&placeholder) {
            bail!("template has no {placeholder} placeholder");
        }
        filled = filled.replace(&placeholder, value);
    }
    if let Some(start) = filled.find("{{") {
        let rest = &filled[start..];
        let end = rest.find("}}").map_or(rest.len(), |e| e + 2);
        bail!("template placeholder {} has no value", &rest[..end]);
    }
    Ok(filled)
}

fn require_tool_with(name: &str, arg: &str, install_hint: &str) -> Result<()> {
    let found = Command::new(name)
        .arg(arg)
        .output()
        .is_ok_and(|o| o.status.success());
    if !found {
        bail!("`{name}` is not installed: {install_hint}");
    }
    Ok(())
}

fn tool_on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir: PathBuf| dir.join(name).is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_version_drops_pre_release_and_build_metadata() {
        assert_eq!(bundle_version("0.1.0").unwrap(), "0.1.0");
        assert_eq!(bundle_version("0.2.0-rc.1").unwrap(), "0.2.0");
        assert_eq!(bundle_version("1.2.3+build.5").unwrap(), "1.2.3");
        assert!(bundle_version("1.2").is_err());
        assert!(bundle_version("one.two.three").is_err());
    }

    #[test]
    fn dmg_name_uses_apple_architecture_names() {
        assert_eq!(dmg_name("0.1.0", "aarch64"), "Sextant-0.1.0-arm64.dmg");
        assert_eq!(dmg_name("0.1.0", "x86_64"), "Sextant-0.1.0-x86_64.dmg");
    }

    #[test]
    fn iconset_has_every_size_iconutil_expects() {
        let entries = iconset_entries();
        assert_eq!(entries.len(), 10);
        assert!(entries.contains(&("icon_16x16.png".to_owned(), 16)));
        assert!(entries.contains(&("icon_512x512@2x.png".to_owned(), 1024)));
    }

    #[test]
    fn fill_template_replaces_placeholders() {
        let filled = fill_template("<v>{{a}}</v><w>{{a}}{{b}}</w>", &[("a", "1"), ("b", "2")]);
        assert_eq!(filled.unwrap(), "<v>1</v><w>12</w>");
    }

    #[test]
    fn fill_template_rejects_missing_and_unknown_placeholders() {
        let err = fill_template("{{a}} {{b}}", &[("a", "1")]).unwrap_err();
        assert!(err.to_string().contains("{{b}}"), "{err}");
        assert!(fill_template("{{a}}", &[("a", "1"), ("c", "3")]).is_err());
    }

    #[test]
    fn info_plist_template_fills_completely() {
        let root = crate::workspace_root();
        let template = fs::read_to_string(root.join("packaging/macos/Info.plist")).unwrap();
        let plist = fill_template(
            &template,
            &[
                ("bundle_version", "0.1.0"),
                ("minimum_macos", MINIMUM_MACOS),
            ],
        )
        .unwrap();
        assert!(plist.contains(&format!("<string>{APP_ID}</string>")));
        assert!(plist.contains(&format!("<string>{BIN}</string>")));
        assert!(plist.contains("<string>0.1.0</string>"));
    }
}
