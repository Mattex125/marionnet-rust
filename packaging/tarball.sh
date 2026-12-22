#!/bin/bash
# tarball.sh VERSION [OUTDIR] — the binary tarball of marionnet-rs for this processor (any
# distribution with GTK >= 4.14 and libadwaita >= 1.5), from a release build. Unpacked, it
# installs with
#   sudo ./scripts/install.sh /usr/local
# and the Arch package marionnet-rs-bin is made from it.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
version=${1:?usage: tarball.sh VERSION [OUTDIR]}
version=${version#v}
here=$(cd "$(dirname "$0")/.." && pwd)
out=${2:-$here/dist}
name="marionnet-rs-$version-$(uname -m)-linux"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
d="$stage/$name"
mkdir -p "$d/target/release"
for b in marionnet marionnet-rs marionnet_uml_port_helper marionnet-container; do
  install -m 0755 "${BIN_DIR:-$here/target/release}/$b" "$d/target/release/"
done
cp -r "$here/scripts" "$here/data" "$here/host" "$d/"
mkdir -p "$d/packaging" && cp -r "$here/packaging/vde2" "$d/packaging/"
cp "$here/LICENSE" "$here/NOTICE" "$here/README.md" "$here/USER-GUIDE.md" "$d/"
mkdir -p "$out"
tar -C "$stage" --owner=0 --group=0 --numeric-owner -czf "$out/$name.tar.gz" "$name"
echo "$out/$name.tar.gz"
