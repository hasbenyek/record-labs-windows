#!/usr/bin/env bash
# Installs a Pure Rust Linux package inside a clean distribution container and runs `record-labs --self-test`.
# Usage: rust/packaging/linux/test-install.sh <docker-image> <package-file>
#   deb -> ubuntu:22.04, ubuntu:24.04, debian:12
#   rpm -> fedora:42, opensuse/tumbleweed, opensuse/leap:15.6
#   tar -> archlinux:latest
set -euo pipefail

IMAGE="$1"
PACKAGE="$(readlink -f "$2")"
NAME="$(basename "$PACKAGE")"

case "$IMAGE" in
  ubuntu*|debian*)
    install="export DEBIAN_FRONTEND=noninteractive && apt-get update -qq && apt-get install -y -qq /pkg/$NAME >/dev/null" ;;
  fedora*)
    install="dnf install -y -q /pkg/$NAME >/dev/null" ;;
  opensuse*)
    install="zypper -q --non-interactive --no-gpg-checks install --allow-unsigned-rpm /pkg/$NAME >/dev/null" ;;
  archlinux*)
    install="pacman -Syu --noconfirm -q alsa-lib libxkbcommon wayland libx11 vulkan-icd-loader xdg-utils >/dev/null && tar -xJf /pkg/$NAME -C /" ;;
  *)
    echo "unknown image: $IMAGE" >&2
    exit 1 ;;
esac

docker run --rm -v "$(dirname "$PACKAGE"):/pkg:ro" -e LANG=C.UTF-8 "$IMAGE" bash -c "
set -e
$install
command -v record-labs
cat /usr/share/record-labs/package-type
record-labs --self-test
"
