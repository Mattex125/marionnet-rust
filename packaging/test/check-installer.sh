#!/bin/bash
# check-installer.sh VERSION — run as root in a fresh container: a user with sudo runs the
# release's install.sh (packaging/install-release.sh) on the files of dist/ (--from), as a
# student would run the one-line install; then the package must be there and work.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
version=${1:?usage: check-installer.sh VERSION}
version=${version#v}
fail() { echo "FAILED: $*" >&2; exit 1; }

# a desktop has sudo and a user in its group; a container has neither
if command -v apt-get >/dev/null; then
  DEBIAN_FRONTEND=noninteractive apt-get update -q >/dev/null
  DEBIAN_FRONTEND=noninteractive apt-get install -y -q sudo ca-certificates >/dev/null
else
  pacman -Sy --noconfirm --needed sudo >/dev/null
fi
useradd -m student
echo "student ALL=(ALL) NOPASSWD: ALL" > /etc/sudoers.d/student

# the release's files: the package, and (Arch) the recipe the release job would make
files=$(mktemp -d)
cp /dist/* "$files/"
if [[ -f /etc/arch-release ]]; then
  r=$(mktemp -d)/marionnet-rs-bin
  mkdir -p "$r"
  cp /src/packaging/arch/marionnet-rs-bin/* "$r/"
  sed -i "s/^pkgver=.*/pkgver=$version/" "$r/PKGBUILD"
  tar -C "$(dirname "$r")" -czf "$files/aur-marionnet-rs-bin.tar.gz" marionnet-rs-bin
fi
chmod -R a+rX "$files"

# piped, as from curl, with the answers given by options
su student -c "bash -s -- --from $files --yes --no-images" < /src/packaging/install-release.sh \
  || fail "install.sh failed"

[[ $(su student -c "marionnet --version") == "marionnet $version" ]] || fail "marionnet --version"
report=$(su student -c "marionnet doctor" || true)
grep -q "ok    Programs: VDE" <<<"$report" || fail "doctor: no VDE after install.sh: $report"
echo "INSTALLER OK ($(. /etc/os-release; echo "$PRETTY_NAME"))"
