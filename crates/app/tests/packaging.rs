//! The packaging files repeat the app's name and identifier, which are defined once in
//! `sextant_core`. These tests keep the copies in sync, and check the binary's `--version`, which
//! the package install tests rely on.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::Command;

use sextant_core::{APP_ID, APP_NAME, APP_VERSION};

/// Reads a file, by its path relative to the workspace root.
fn workspace_file(path: &str) -> io::Result<String> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::read_to_string(root.join(path))
}

fn desktop_file_name() -> String {
    format!("{APP_ID}.desktop")
}

fn metainfo_file_name() -> String {
    format!("{APP_ID}.metainfo.xml")
}

#[test]
fn version_flag_prints_name_and_version_without_starting_the_app() {
    let output = Command::new(env!("CARGO_BIN_EXE_sextant"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("{APP_NAME} {APP_VERSION}\n")
    );
}

#[test]
fn desktop_entry_uses_app_id_and_name() {
    let entry = workspace_file(&format!("packaging/linux/{}", desktop_file_name())).unwrap();
    let lines: Vec<&str> = entry.lines().collect();
    for expected in [
        format!("Name={APP_NAME}"),
        format!("Icon={APP_ID}"),
        format!("StartupWMClass={APP_ID}"),
        "Exec=sextant".to_owned(),
    ] {
        assert!(lines.contains(&expected.as_str()), "missing `{expected}`");
    }
}

#[test]
fn appstream_metadata_uses_app_id_and_name() {
    let metainfo = workspace_file(&format!("packaging/linux/{}", metainfo_file_name())).unwrap();
    for expected in [
        format!("<id>{APP_ID}</id>"),
        format!("<name>{APP_NAME}</name>"),
        format!(
            "<launchable type=\"desktop-id\">{}</launchable>",
            desktop_file_name()
        ),
        "<binary>sextant</binary>".to_owned(),
    ] {
        assert!(metainfo.contains(&expected), "missing `{expected}`");
    }
}

#[test]
fn info_plist_uses_app_id_name_and_binary() {
    let plist = workspace_file("packaging/macos/Info.plist").unwrap();
    for (key, value) in [
        ("CFBundleIdentifier", APP_ID),
        ("CFBundleName", APP_NAME),
        ("CFBundleDisplayName", APP_NAME),
        ("CFBundleExecutable", "sextant"),
    ] {
        let expected = format!("<key>{key}</key>\n  <string>{value}</string>");
        assert!(plist.contains(&expected), "missing {key} = {value}");
    }
}

#[test]
fn linux_packages_install_desktop_files_under_the_app_id() {
    let manifest = workspace_file("crates/app/Cargo.toml").unwrap();
    let deb = section(&manifest, "[package.metadata.deb]").unwrap();
    let rpm = section(&manifest, "[package.metadata.generate-rpm]").unwrap();
    for (name, section) in [("deb", deb), ("rpm", rpm)] {
        for expected in [
            format!("packaging/linux/{}", desktop_file_name()),
            format!("packaging/linux/{}", metainfo_file_name()),
            format!("apps/{APP_ID}.svg"),
            format!("apps/{APP_ID}.png"),
            "THIRD_PARTY_LICENSES.md".to_owned(),
            "LICENSE-MIT".to_owned(),
            "LICENSE-APACHE".to_owned(),
        ] {
            assert!(
                section.contains(&expected),
                "{name} assets miss `{expected}`"
            );
        }
    }
}

#[test]
fn xtask_packages_with_the_same_app_id() {
    let xtask = workspace_file("xtask/src/package.rs").unwrap();
    assert!(xtask.contains(&format!("const APP_ID: &str = \"{APP_ID}\";")));
    assert!(xtask.contains(&format!("const APP_NAME: &str = \"{APP_NAME}\";")));
}

/// The text of a TOML table, from its header to the next top-level header.
fn section<'a>(manifest: &'a str, header: &str) -> Option<&'a str> {
    let start = manifest.find(header)?;
    let rest = &manifest[start + header.len()..];
    let end = rest.find("\n[package").unwrap_or(rest.len());
    Some(&rest[..end])
}
