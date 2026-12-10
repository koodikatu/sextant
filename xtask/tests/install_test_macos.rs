//! Tests for `scripts/install-test-macos.sh`, the release workflow's macOS install test. They run
//! the real script with `sh` against a stand-in for the disk image: the macOS tools it calls
//! (`hdiutil`, `ditto`, `codesign`, `plutil`) are replaced by small scripts on `PATH`, and the
//! app is a shell script that stands in for Sextant. That keeps the tests runnable on Linux too.
#![cfg(unix)]
// The helpers below are test code too: a failure to set up or run the script should fail the
// test loudly.
#![allow(clippy::expect_used)]

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

/// Stand-ins for the macOS tools the script calls, by name.
const TOOLS: &[(&str, &str)] = &[
    // The "disk image" is a directory: attaching links the mount point to it.
    (
        "hdiutil",
        r#"case "$1" in
  attach) rmdir "$5" && ln -s "$6" "$5" ;; # attach -nobrowse -readonly -mountpoint <dir> <image>
  detach) rm "$2" ;;
  *) echo "hdiutil stand-in: unexpected $*" >&2; exit 1 ;;
esac"#,
    ),
    ("ditto", r#"cp -R "$1" "$2""#),
    ("codesign", "exit 0"),
    // The stand-in Info.plist holds `key=value` lines: plutil -extract <key> raw <file>.
    ("plutil", r#"sed -n "s/^$2=//p" "$4""#),
];

/// The stand-in app. `--version` prints a version; otherwise it runs until SIGTERM, takes a
/// moment to shut down like a real app, and records in `$FAKE_APP_STOPPED` that it has exited.
/// With `FAKE_APP=crash` it fails at once instead.
const APP: &str = r#"if [ "${1:-}" = --version ]; then
  echo "Sextant 0.1.0"
  exit 0
fi
if [ "${FAKE_APP:-}" = crash ]; then
  echo "the stand-in app crashed"
  exit 3
fi
trap 'sleep 1; echo stopped >"$FAKE_APP_STOPPED"; exit 0' TERM
while :; do sleep 0.1; done"#;

fn executable(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("writes the script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("makes it executable");
}

/// A disk image stand-in, the tools on `PATH` and an empty install directory.
struct Setup {
    dir: TempDir,
}

impl Setup {
    fn new() -> Self {
        let dir = TempDir::new().expect("creates a temporary directory");
        let tools = dir.path().join("tools");
        fs::create_dir(&tools).expect("creates the tools directory");
        for (name, body) in TOOLS {
            executable(&tools.join(name), body);
        }

        let image = dir.path().join("image");
        let contents = image.join("Sextant.app/Contents");
        fs::create_dir_all(contents.join("MacOS")).expect("creates Contents/MacOS");
        fs::create_dir_all(contents.join("Resources")).expect("creates Contents/Resources");
        symlink("/Applications", image.join("Applications")).expect("links Applications");
        fs::write(
            contents.join("Info.plist"),
            "CFBundleIdentifier=io.github.koodikatu.Sextant\nCFBundleShortVersionString=0.1.0\n",
        )
        .expect("writes Info.plist");
        executable(&contents.join("MacOS/sextant"), APP);
        for file in ["Sextant.icns", "LICENSE-MIT", "LICENSE-APACHE"] {
            fs::write(contents.join("Resources").join(file), "synthetic\n").expect("writes");
        }
        fs::write(
            contents.join("Resources/THIRD_PARTY_LICENSES.md"),
            "SIL OPEN FONT LICENSE Version 1.1\n",
        )
        .expect("writes THIRD_PARTY_LICENSES.md");

        fs::create_dir(dir.path().join("install")).expect("creates the install directory");
        Self { dir }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    /// Where the stand-in app records that it has exited.
    fn stopped_marker(&self) -> PathBuf {
        self.path("app-stopped")
    }

    fn run(&self, fake_app: &str) -> Output {
        let script =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../scripts/install-test-macos.sh");
        let path = std::env::var("PATH").unwrap_or_default();
        Command::new("sh")
            .arg(script)
            .arg(self.path("image"))
            .arg(self.path("install"))
            .env("PATH", format!("{}:{path}", self.path("tools").display()))
            .env("INSTALL_TEST_LAUNCH_SECONDS", "1")
            .env("FAKE_APP", fake_app)
            .env("FAKE_APP_STOPPED", self.stopped_marker())
            .output()
            .expect("the script runs")
    }
}

fn describe(output: &Output) -> String {
    format!(
        "status: {}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn passes_and_waits_for_the_stopped_app_before_it_finishes() {
    let setup = Setup::new();
    let output = setup.run("run");
    assert!(output.status.success(), "{}", describe(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("ok: still running after 1 s"), "{stdout}");
    assert!(stdout.ends_with("--- all checks passed\n"), "{stdout}");
    // The app's exit must not be able to interrupt the script's last writes (#151), so the
    // script reaps the app before it writes them: by the time it ends, the app has exited.
    assert_eq!(
        fs::read_to_string(setup.stopped_marker()).ok().as_deref(),
        Some("stopped\n"),
        "the script finished before the app it stopped had exited"
    );
}

#[test]
fn fails_when_the_app_exits_before_the_timeout() {
    let setup = Setup::new();
    let output = setup.run("crash");
    assert_eq!(output.status.code(), Some(1), "{}", describe(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("sextant exited with status 3 before the timeout:"),
        "{stderr}"
    );
    assert!(stderr.contains("the stand-in app crashed"), "{stderr}");
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("all checks passed"),
        "{}",
        describe(&output)
    );
}

#[test]
fn fails_when_a_license_file_is_missing() {
    let setup = Setup::new();
    fs::remove_file(setup.path("image/Sextant.app/Contents/Resources/LICENSE-MIT"))
        .expect("removes the license");
    let output = setup.run("run");
    assert_eq!(output.status.code(), Some(1), "{}", describe(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("missing or empty: Contents/Resources/LICENSE-MIT"),
        "{stderr}"
    );
}
