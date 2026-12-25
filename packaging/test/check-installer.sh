#!/bin/bash
# check-installer.sh VERSION — run as root in a fresh container: a user with sudo runs the
# release's install.sh (packaging/install-release.sh), as a student would run the one-line
# install: bound to VERSION by the same sed as the release job, downloading the release's
# files by their release URLs (from a local copy laid out as GitHub serves them, through
# MARIONNET_RELEASES_URL), and also with --from; then the package must be there and work,
# and every other `marionnet` must be named, and renamed only when the user says yes.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
version=${1:?usage: check-installer.sh VERSION}
version=${version#v}
fail() { echo "FAILED: $*" >&2; exit 1; }

# a desktop has sudo and a user in its group; a container has neither
if command -v apt-get >/dev/null; then
  echo 'Acquire::Retries "5";' > /etc/apt/apt.conf.d/80retries # a download that fails is no news
  DEBIAN_FRONTEND=noninteractive apt-get update -q >/dev/null
  DEBIAN_FRONTEND=noninteractive apt-get install -y -q sudo ca-certificates curl >/dev/null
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

# the same files as a release on GitHub: releases/download/vVERSION/<name>, with the
# release job's unversioned copies, and install.sh bound to VERSION as the release job does
rel=$(mktemp -d)
d="$rel/download/v$version"
mkdir -p "$d"
cp "$files"/* "$d/"
for a in amd64 arm64; do
  for f in "$d"/marionnet-rs_*_$a.deb; do [[ ! -e $f ]] || cp "$f" "$d/marionnet-rs_$a.deb"; done
done
sed "s/^VERSION=@VERSION@$/VERSION=$version/" /src/packaging/install-release.sh > "$rel/install.sh"
grep -qx "VERSION=$version" "$rel/install.sh" || fail "install.sh not bound to $version"
if [[ -f /etc/arch-release ]]; then
  # the recipe's binary tarball from the same copy (the real one names the GitHub release)
  r=$(mktemp -d)
  tar -xzf "$d/aur-marionnet-rs-bin.tar.gz" -C "$r"
  sed -i "s|\$url/releases/download/v\$pkgver/|file://$d/|" "$r/marionnet-rs-bin/PKGBUILD"
  grep -q "file://$d/" "$r/marionnet-rs-bin/PKGBUILD" || fail "PKGBUILD source not redirected"
  tar -C "$r" -czf "$d/aur-marionnet-rs-bin.tar.gz" marionnet-rs-bin
fi
chmod -R a+rX "$rel"

# where it cannot go on it says why: nothing to download from (with wget, whose quiet mode says
# nothing), a folder without this computer's package
if command -v apt-get >/dev/null; then
  DEBIAN_FRONTEND=noninteractive apt-get install -y -q wget >/dev/null
  no_curl=$(mktemp -d)
  ln -s /usr/bin/* "$no_curl/"
  rm "$no_curl/curl"
  chmod a+rx "$no_curl"
  stops() {  # stops WORDS ENVIRONMENT OPTIONS: install.sh ends saying WORDS
    if out=$(su student -c "env $2 bash -s -- $3 --yes --no-images" < "$rel/install.sh" 2>&1); then
      fail "install.sh did not stop: $1"
    fi
    grep -q "error: $1" <<<"$out" || { echo "$out"; fail "install.sh stopped without saying: $1"; }
  }
  nowhere="MARIONNET_RELEASES_URL=http://127.0.0.1:9/none"
  stops "http://127.0.0.1:9/none/.* cannot be downloaded (curl" "$nowhere" ""
  stops "http://127.0.0.1:9/none/.* cannot be downloaded (wget" "PATH=$no_curl $nowhere" ""
  empty=$(mktemp -d)
  touch "$empty/marionnet-rs_${version}_other.deb"
  chmod a+rx "$empty"
  stops "no marionnet-rs .deb for" "PATH=$PATH" "--from $empty"
fi

# a release whose GTK is too old (Ubuntu 22.04): refused up front, in words, nothing installed
if [[ $(. /etc/os-release; echo "$ID $VERSION_ID") == "ubuntu 22.04" ]]; then
  if out=$(su student -c "bash -s -- --from $files --yes --no-images" < /src/packaging/install-release.sh 2>&1); then
    fail "install.sh installed on Ubuntu 22.04"
  fi
  grep -q "Marionnet needs GTK" <<<"$out" || { echo "$out"; fail "no word about GTK on Ubuntu 22.04"; }
  [[ ! -e /usr/bin/marionnet ]] || fail "something was installed on Ubuntu 22.04"
  echo "INSTALLER OK (refused, as it must be: $(. /etc/os-release; echo "$PRETTY_NAME"))"
  exit 0
fi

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

# piped, as from curl, downloading by the release's URLs, with the answers given by options
out=$(su student -c "MARIONNET_RELEASES_URL=file://$rel bash -s -- --yes --no-images" \
  < "$rel/install.sh" 2>&1) || { echo "$out"; fail "install.sh failed"; }
grep -q "the 'marionnet' command from now on" <<<"$out" || fail "no word about replacing marionnet"
grep -q "another 'marionnet' comes first in your PATH: /usr/local/bin/marionnet" <<<"$out" \
  || { echo "$out"; fail "no word about the original in /usr/local"; }
grep -q "start Marionnet.*with: /usr/bin/marionnet" -i <<<"$out" || fail "the last line should give the full path"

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

# again, at a terminal (script gives it one), as a user who answers yes once the question is
# on the screen (typed earlier, an answer can go to what runs before: sudo-rs, Ubuntu 26.04's
# sudo, relays the terminal to the commands it starts): the original's command is renamed,
# never deleted, and `marionnet` is marionnet-rs; an alias is named
echo "alias marionnet='echo alias'" >> ~student/.bashrc
log=$(mktemp)
chmod 0666 "$log"
{
  # only that question is expected here: any other one of install.sh gets no answer, and the
  # checks below fail at once with the transcript (pacman's own ":: ...? [Y/n]" lines, which it
  # prints and answers itself under --noconfirm, are not questions to answer)
  for _ in $(seq 1 900); do
    if grep -q "Rename /usr/local/bin/marionnet" "$log"; then printf 'y\n'; break; fi
    grep -E '\? \[(Y/n|y/N)\]' "$log" | grep -qv '^::' && break
    sleep 1
  done
  sleep 5
} | su student -c "script -qfec 'bash /src/packaging/install-release.sh --from $files --no-images' $log" \
  >/dev/null 2>&1 || { cat "$log"; fail "install.sh at a terminal failed"; }
out=$(cat "$log")
[[ -L /usr/local/bin/marionnet-original && ! -e /usr/local/bin/marionnet ]] \
  || { echo "$out"; fail "the original's marionnet was not renamed after a yes"; }
[[ $(su student -c "/usr/local/bin/marionnet-original") == original ]] || fail "the renamed original does not run"
# by its real path (on Arch a user's PATH finds it as /usr/sbin/marionnet, the same file)
first=$(su student -c "command -v marionnet")
[[ $(readlink -f "$first") == /usr/bin/marionnet ]] || fail "marionnet is not marionnet-rs: $first"
grep -q "\.bashrc defines 'marionnet' itself" <<<"$out" || { echo "$out"; fail "the alias was not named"; }
grep -q "with: marionnet\b" <<<"$out" || { echo "$out"; fail "the last line should give the bare name"; }
sed -i '/^alias marionnet=/d' ~student/.bashrc
mv /usr/local/bin/marionnet-original /usr/local/bin/marionnet

# removing marionnet-rs leaves the original's sudoers rule alone...
if command -v apt-get >/dev/null; then apt-get remove -y -q marionnet-rs >/dev/null
else pacman -R --noconfirm marionnet-rs-bin >/dev/null; fi
grep -q /usr/local/bin/marionnet-tap.sh /etc/sudoers.d/marionnet || fail "the original's rule went"
# ...and takes its own away (Debian: the package is at hand to install again)
if command -v apt-get >/dev/null; then
  rm /etc/sudoers.d/marionnet /usr/local/bin/marionnet*
  DEBIAN_FRONTEND=noninteractive apt-get install -y -q "/dist/marionnet-rs_${version}_$(dpkg --print-architecture).deb" >/dev/null
  /usr/bin/marionnet-sudoers.sh install student >/dev/null
  [[ -e /etc/sudoers.d/marionnet ]] || fail "marionnet-sudoers.sh install wrote nothing"
  apt-get remove -y -q marionnet-rs >/dev/null
  ! ls /etc/sudoers.d/marionnet* >/dev/null 2>&1 || fail "our sudoers rule survived the removal"
fi
echo "INSTALLER OK ($(. /etc/os-release; echo "$PRETTY_NAME"))"
