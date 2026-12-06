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

# an original Marionnet already there, both ways: (Debian) its package, with an image package
# that depends on it; (all) one built from its sources in /usr/local, with its sudoers rule
if command -v dpkg-deb >/dev/null; then
  fake=$(mktemp -d)
  for p in marionnet marionnet-fs-guignol; do
    mkdir -p "$fake/$p/DEBIAN" "$fake/$p/usr/share/doc/$p"
    printf 'Package: %s\nVersion: 1.0\nArchitecture: all\nMaintainer: x <x@x>\nDescription: stand-in\n' \
      "$p" > "$fake/$p/DEBIAN/control"
    [[ $p == marionnet ]] || echo "Depends: marionnet" >> "$fake/$p/DEBIAN/control"
    dpkg-deb --root-owner-group --build "$fake/$p" "$fake/$p.deb" >/dev/null
  done
  dpkg -i "$fake/marionnet.deb" "$fake/marionnet-fs-guignol.deb" >/dev/null
  # asked, with nobody to answer (no terminal): the answer is no, and nothing changes
  if su student -c "bash -s -- --from $files --no-images" < /src/packaging/install-release.sh; then
    fail "install.sh replaced the original Marionnet package without a yes"
  fi
  dpkg-query -W -f='${Status}' marionnet | grep -q 'ok installed' || fail "original package gone"
  [[ ! -e /usr/bin/marionnet ]] || fail "installed after a no"
fi
mkdir -p /usr/local/bin
printf '#!/bin/sh\necho original\n' > /usr/local/bin/marionnet.native
printf '#!/bin/sh\nexit 0\n' > /usr/local/bin/marionnet-tap.sh
chmod 0755 /usr/local/bin/marionnet.native /usr/local/bin/marionnet-tap.sh
ln -s marionnet.native /usr/local/bin/marionnet
echo "student ALL=(root) NOPASSWD: /usr/local/bin/marionnet-tap.sh probe" > /etc/sudoers.d/marionnet
chmod 0440 /etc/sudoers.d/marionnet

# piped, as from curl, with the answers given by options
out=$(su student -c "bash -s -- --from $files --yes --no-images" < /src/packaging/install-release.sh 2>&1) \
  || { echo "$out"; fail "install.sh failed"; }
grep -q "also installed in /usr/local" <<<"$out" || fail "no word about the original in /usr/local"

[[ $(su student -c "/usr/bin/marionnet --version") == "marionnet $version" ]] || fail "marionnet --version"
[[ $(su student -c "marionnet") == original ]] || fail "the PATH changed for the original"
report=$(su student -c "/usr/bin/marionnet doctor" || true)
grep -q "ok    Programs: VDE" <<<"$report" || fail "doctor: no VDE after install.sh: $report"
grep -q "Another Marionnet" <<<"$report" || fail "doctor: no word about the original: $report"
if command -v dpkg-deb >/dev/null; then
  ! dpkg-query -W -f='${Status}' marionnet 2>/dev/null | grep -q 'ok installed' \
    || fail "the original package is still installed"
  dpkg-query -W -f='${Status}' marionnet-fs-guignol | grep -q 'ok installed' \
    || fail "the original's image package went with it"
fi

# removing marionnet-rs leaves the original's sudoers rule alone...
if command -v apt-get >/dev/null; then apt-get remove -y -q marionnet-rs >/dev/null
else pacman -R --noconfirm marionnet-rs-bin >/dev/null; fi
grep -q /usr/local/bin/marionnet-tap.sh /etc/sudoers.d/marionnet || fail "the original's rule went"
# ...and takes its own away (Debian: the package is at hand to install again)
if command -v apt-get >/dev/null; then
  rm /etc/sudoers.d/marionnet /usr/local/bin/marionnet*
  DEBIAN_FRONTEND=noninteractive apt-get install -y -q /dist/marionnet-rs_*_amd64.deb >/dev/null
  /usr/bin/marionnet-sudoers.sh install student >/dev/null
  [[ -e /etc/sudoers.d/marionnet ]] || fail "marionnet-sudoers.sh install wrote nothing"
  apt-get remove -y -q marionnet-rs >/dev/null
  ! ls /etc/sudoers.d/marionnet* >/dev/null 2>&1 || fail "our sudoers rule survived the removal"
fi
echo "INSTALLER OK ($(. /etc/os-release; echo "$PRETTY_NAME"))"
