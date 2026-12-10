#!/usr/bin/env sh
# Installs a Sextant .deb or .rpm in a clean container and checks that it works: the binary runs,
# the app starts and keeps running on a virtual display, also after every font on the system is
# deleted (it then draws text with its bundled fonts), the desktop integration and license
# notices are in place, and the package uninstalls cleanly.
#
# Usage: scripts/install-test.sh <image> <package-file>
#   scripts/install-test.sh debian:13 target/package/sextant_0.1.0-1_amd64.deb
#   scripts/install-test.sh fedora:45 target/package/sextant-0.1.0-1.x86_64.rpm
#
# Uses Docker, or Podman if Docker is missing (override with CONTAINER_RUNTIME). Used by the
# release workflow; runs the same way locally.
set -eu

app_id=io.github.koodikatu.Sextant

if [ "${1:-}" = "--in-container" ]; then
  pkg=$2
  case "$pkg" in
    *.deb)
      export DEBIAN_FRONTEND=noninteractive
      apt-get update -qq
      apt-get install -y -qq "$pkg"
      version=$(dpkg-query -W -f '${Version}' sextant)
      version=${version%-*} # drop the Debian revision
      licenses=/usr/share/doc/sextant
      ;;
    *.rpm)
      dnf install -y -q "$pkg"
      version=$(rpm -q --qf '%{VERSION}' sextant)
      licenses=/usr/share/licenses/sextant
      ;;
    *)
      echo "not a .deb or .rpm: $pkg" >&2
      exit 1
      ;;
  esac
  # Both formats spell a pre-release `0.2.0~rc.1`; the binary prints `0.2.0-rc.1`.
  version=$(echo "$version" | tr '~' '-')

  echo "--- sextant --version"
  printed=$(sextant --version)
  echo "$printed"
  if [ "$printed" != "Sextant $version" ]; then
    echo "expected 'Sextant $version'" >&2
    exit 1
  fi

  echo "--- installed files"
  for file in \
    /usr/bin/sextant \
    "/usr/share/applications/$app_id.desktop" \
    "/usr/share/metainfo/$app_id.metainfo.xml" \
    "/usr/share/icons/hicolor/scalable/apps/$app_id.svg" \
    "/usr/share/icons/hicolor/256x256/apps/$app_id.png" \
    "$licenses/LICENSE-MIT" \
    "$licenses/LICENSE-APACHE" \
    "$licenses/THIRD_PARTY_LICENSES.md"; do
    if [ ! -s "$file" ]; then
      echo "missing or empty: $file" >&2
      exit 1
    fi
    echo "ok $file"
  done
  # The bundled fonts' license (SIL OFL 1.1) is part of the third-party notices.
  if ! grep -q "SIL OPEN FONT LICENSE Version 1.1" "$licenses/THIRD_PARTY_LICENSES.md"; then
    echo "THIRD_PARTY_LICENSES.md lacks the bundled fonts' license" >&2
    exit 1
  fi

  echo "--- launch on a virtual X display, with software Vulkan"
  case "$pkg" in
    *.deb) apt-get install -y -qq xvfb xauth mesa-vulkan-drivers >/dev/null ;;
    *.rpm) dnf install -y -q xorg-x11-server-Xvfb xauth mesa-vulkan-drivers >/dev/null ;;
  esac
  # Xvfb writes the display number to fd 3 once it accepts connections.
  Xvfb -displayfd 3 -screen 0 1280x1024x24 -nolisten tcp 3>/tmp/display 2>/tmp/xvfb.log &
  xvfb=$!
  waited=0
  while [ ! -s /tmp/display ]; do
    waited=$((waited + 1))
    if [ "$waited" -gt 300 ] || ! kill -0 "$xvfb" 2>/dev/null; then
      echo "Xvfb did not start:" >&2
      cat /tmp/xvfb.log >&2
      exit 1
    fi
    sleep 0.1
  done
  # Starts the app with its log in $1 and checks it is still running after 15 s, which means it
  # opened its window without crashing.
  launch() {
    status=0
    DISPLAY=":$(cat /tmp/display)" XDG_STATE_HOME="$1" timeout 15 sextant >/tmp/sextant.log 2>&1 ||
      status=$?
    if [ "$status" -ne 124 ]; then
      echo "sextant exited with status $status before the timeout:" >&2
      cat /tmp/sextant.log "$1"/sextant/* >&2 2>/dev/null || true
      kill "$xvfb" 2>/dev/null || true
      exit 1
    fi
    echo "ok: still running after 15 s"
  }
  bundled_fonts_note="using the bundled"
  launch /tmp/state-with-fonts
  if grep -q "$bundled_fonts_note" /tmp/state-with-fonts/sextant/*; then
    echo "the bundled fonts were used although the system has fonts:" >&2
    cat /tmp/state-with-fonts/sextant/* >&2
    exit 1
  fi

  echo "--- launch again with every font on the system deleted"
  # Xvfb has loaded the fonts it needs already. The search stays on the container's own file
  # system, so the mounted package and script are left alone.
  find / -xdev -type f \( -iname '*.ttf' -o -iname '*.ttc' -o -iname '*.otf' -o -iname '*.pfb' \
    -o -iname '*.pfa' -o -iname '*.pcf' -o -iname '*.pcf.gz' -o -iname '*.woff' \
    -o -iname '*.woff2' \) -delete
  if command -v fc-list >/dev/null && [ -n "$(fc-cache -f >/dev/null 2>&1; fc-list)" ]; then
    echo "fonts are still installed:" >&2
    fc-list >&2
    exit 1
  fi
  launch /tmp/state-without-fonts
  if ! grep -q "$bundled_fonts_note" /tmp/state-without-fonts/sextant/*; then
    echo "the log does not say that the bundled fonts were used:" >&2
    cat /tmp/state-without-fonts/sextant/* >&2
    exit 1
  fi
  echo "ok: the bundled fonts were used"
  # Reap Xvfb before writing more output, so its exit cannot interrupt a write (#151).
  kill "$xvfb" 2>/dev/null || true
  wait "$xvfb" 2>/dev/null || true

  echo "--- uninstall"
  case "$pkg" in
    *.deb) apt-get remove -y -qq sextant ;;
    *.rpm) dnf remove -y -q sextant ;;
  esac
  if [ -e /usr/bin/sextant ]; then
    echo "/usr/bin/sextant is still there after uninstalling" >&2
    exit 1
  fi
  echo "--- all checks passed"
  exit 0
fi

if [ $# -ne 2 ]; then
  echo "usage: $0 <image> <package-file>" >&2
  exit 2
fi
image=$1
pkg_dir=$(cd "$(dirname "$2")" && pwd)
pkg_file=$(basename "$2")
script_dir=$(cd "$(dirname "$0")" && pwd)
runtime=${CONTAINER_RUNTIME:-$(command -v docker || command -v podman)}

echo "Testing $pkg_file in $image with $runtime"
exec "$runtime" run --rm \
  -v "$pkg_dir:/pkgs:ro,z" \
  -v "$script_dir/install-test.sh:/install-test.sh:ro,z" \
  "$image" sh /install-test.sh --in-container "/pkgs/$pkg_file"
