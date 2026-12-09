#!/usr/bin/env sh
# Installs the system libraries Sextant needs to build on Linux (Debian/Ubuntu or Fedora).
# Used by CI and referenced from the README, so the list lives in one place.
set -eu

# Root in a container has no sudo, and needs none.
sudo=""
if [ "$(id -u)" -ne 0 ]; then
  sudo="sudo"
fi

if command -v apt-get >/dev/null 2>&1; then
  $sudo apt-get update
  $sudo apt-get install -y --no-install-recommends \
    build-essential pkg-config libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
    libxcb1-dev libfontconfig-dev libfreetype-dev libvulkan1 libssl-dev
elif command -v dnf >/dev/null 2>&1; then
  $sudo dnf install -y \
    gcc pkgconf-pkg-config libxkbcommon-devel libxkbcommon-x11-devel wayland-devel \
    libxcb-devel fontconfig-devel freetype-devel vulkan-loader openssl-devel
else
  echo "Unsupported distribution: install the equivalents of the packages listed in this script." >&2
  exit 1
fi
