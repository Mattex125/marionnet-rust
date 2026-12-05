#!/bin/bash
# build-deb.sh VERSION [OUTDIR] — the .deb of marionnet-rs, from a release build.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
#
# Run on the OLDEST supported Debian-family release (Ubuntu 24.04): the package then installs
# on it and on every newer one (Ubuntu 26.04, Debian 13), because the libraries are only
# required at the versions found where it was built. The binaries come from
# `cargo build --release` (or $BIN_DIR); the layout is scripts/install.sh's, under /usr.
# The library dependencies are computed by dpkg-shlibdeps; the programs Marionnet runs are
# listed below by hand.
set -euo pipefail
version=${1:?usage: build-deb.sh VERSION [OUTDIR]}
version=${version#v}
here=$(cd "$(dirname "$0")/../.." && pwd)
out=${2:-$here/dist}
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

DESTDIR="$stage/root" "$here/scripts/install.sh" /usr >/dev/null

# the shared libraries the executables need, at the versions of this build host
mkdir -p "$stage/shlibs/debian"
printf 'Source: marionnet-rs\n\nPackage: marionnet-rs\nArchitecture: amd64\n' \
  > "$stage/shlibs/debian/control"
libs=$(cd "$stage/shlibs" && dpkg-shlibdeps -O \
  "$stage/root/usr/bin/marionnet" "$stage/root/usr/bin/marionnet-rs" 2>/dev/null \
  | sed -n 's/^shlibs:Depends=//p')
[[ -n $libs ]] || { echo "build-deb.sh: dpkg-shlibdeps found no library" >&2; exit 1; }

# what Marionnet runs, by package (marionnet doctor checks the same list)
runs="vde2, xterm, graphviz, telnet | inetutils-telnet, iproute2, sudo, bash, curl, ca-certificates, xz-utils"
size=$(du -sk "$stage/root" | cut -f1)
mkdir -p "$stage/root/DEBIAN"
cat > "$stage/root/DEBIAN/control" <<CONTROL
Package: marionnet-rs
Version: $version
Architecture: amd64
Maintainer: marionnet-rs contributors <marionnet-rs@users.noreply.github.com>
Installed-Size: $size
Depends: $libs, $runs
Recommends: libc6-i386, dnsmasq-base, iptables
Conflicts: marionnet
Section: net
Priority: optional
Homepage: https://github.com/Mattex125/marionnet-rust
Description: virtual network laboratory (Rust port of Marionnet)
 Marionnet lets you build networks of Linux machines, routers, switches,
 hubs and cables on a canvas, then run them: every machine is a real
 User-Mode Linux guest, every cable a VDE link with programmable defects.
 .
 This package is the Rust port: the graphical application, the headless
 server with its control socket, and the privileged helpers of the original
 Marionnet (inert until "marionnet-sudoers.sh install" grants them). The
 guest images are downloaded with "marionnet images fetch";
 "marionnet doctor" checks the rest of the host.
CONTROL
mkdir -p "$out"
deb="$out/marionnet-rs_${version}_amd64.deb"
dpkg-deb --root-owner-group -Zxz --build "$stage/root" "$deb" >/dev/null
echo "$deb"
