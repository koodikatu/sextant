#!/usr/bin/env sh
# Installs Sextant from its .dmg the way a user does (copy the app to /Applications) and checks
# it: the bundle's signature and Info.plist, the license notices, `--version`, and that the app
# starts and keeps running.
#
# Usage: scripts/install-test-macos.sh <dmg> [install-dir]
#   install-dir defaults to /Applications. Used by the release workflow.
#   INSTALL_TEST_LAUNCH_SECONDS sets how long the app must keep running (default 15); the
#   script's own tests (xtask/tests/ci_scripts.rs) shorten it.
set -eu

if [ $# -lt 1 ] || [ $# -gt 2 ]; then
  echo "usage: $0 <dmg> [install-dir]" >&2
  exit 2
fi
dmg=$1
dest=${2:-/Applications}
app_id=io.github.koodikatu.Sextant
app="$dest/Sextant.app"
launch_seconds=${INSTALL_TEST_LAUNCH_SECONDS:-15}

echo "--- install from $dmg into $dest"
mount=$(mktemp -d)
hdiutil attach -nobrowse -readonly -mountpoint "$mount" "$dmg"
if [ ! -L "$mount/Applications" ]; then
  echo "the disk image has no Applications link" >&2
  hdiutil detach "$mount"
  exit 1
fi
rm -rf "$app"
ditto "$mount/Sextant.app" "$app"
hdiutil detach "$mount"

echo "--- bundle"
codesign --verify --strict --verbose=2 "$app"
plist="$app/Contents/Info.plist"
id=$(plutil -extract CFBundleIdentifier raw "$plist")
if [ "$id" != "$app_id" ]; then
  echo "CFBundleIdentifier is $id, expected $app_id" >&2
  exit 1
fi
for file in Sextant.icns LICENSE-MIT LICENSE-APACHE THIRD_PARTY_LICENSES.md; do
  if [ ! -s "$app/Contents/Resources/$file" ]; then
    echo "missing or empty: Contents/Resources/$file" >&2
    exit 1
  fi
  echo "ok Contents/Resources/$file"
done
# The bundled fonts' license (SIL OFL 1.1) is part of the third-party notices.
if ! grep -q "SIL OPEN FONT LICENSE Version 1.1" "$app/Contents/Resources/THIRD_PARTY_LICENSES.md"; then
  echo "THIRD_PARTY_LICENSES.md lacks the bundled fonts' license" >&2
  exit 1
fi

echo "--- sextant --version"
version=$(plutil -extract CFBundleShortVersionString raw "$plist")
printed=$("$app/Contents/MacOS/sextant" --version)
echo "$printed"
# The bundle version drops a pre-release suffix (0.2.0-rc.1 becomes 0.2.0).
case "$printed" in
  "Sextant $version" | "Sextant $version-"*) ;;
  *)
    echo "expected 'Sextant $version'" >&2
    exit 1
    ;;
esac

echo "--- launch"
log=$(mktemp)
"$app/Contents/MacOS/sextant" >"$log" 2>&1 &
pid=$!
# Still running after the timeout means the app started and opened its window without crashing.
sleep "$launch_seconds"
if ! kill -0 "$pid" 2>/dev/null; then
  status=0
  wait "$pid" || status=$?
  echo "sextant exited with status $status before the timeout:" >&2
  cat "$log" >&2
  exit 1
fi
kill "$pid"
# Wait for the app to exit before writing anything more. Its exit raises SIGCHLD in this shell,
# and on macOS that signal can interrupt a write to stdout that is in progress: `echo` then fails
# with "Interrupted system call" and, under `set -e`, fails the test after every check passed
# (#151). Once the app is reaped, no other child is left to signal. The app exits on SIGTERM, so
# its status here is that of the kill and says nothing about the test.
wait "$pid" 2>/dev/null || true
echo "ok: still running after $launch_seconds s"
echo "--- all checks passed"
