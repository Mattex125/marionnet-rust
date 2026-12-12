#!/bin/bash
# Build, under $1, the layout of the installed UML images (share/marionnet/{filesystems,kernels})
# with empty stand-ins for the images themselves: what the L1 cases need of an installation
# (names, configuration files, relay, variant directories), on a machine without the images,
# such as a CI runner. Use it with MRN_IMAGES=$1/share/marionnet.
# The configuration files beside this script are those of the published images.
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu
here=$(cd "$(dirname "$0")" && pwd)
dest=${1:?usage: make-skeleton.sh DEST}/share/marionnet
fs=$dest/filesystems
mkdir -p "$fs" "$dest/kernels"
for name in machine-debian-trixie-16341 machine-debian-wheezy-08367 machine-guignol-18474 router-guignol-18474; do
  [[ $name == router-* ]] || : > "$fs/$name"
  cp "$here/$name.conf" "$fs/"
  mkdir -p "$fs/${name}_variants"
done
ln -sfn machine-guignol-18474 "$fs/router-guignol-18474"
cp "$here/machine-debian-wheezy-08367.relay" "$fs/"
for k in linux-6.12.95 linux-6.12.95-i386; do
  : > "$dest/kernels/$k"
  chmod 0755 "$dest/kernels/$k"
done
# each stand-in carries the modification time its .conf records: the original checks it at
# start-up (disk.ml, check_filesystems_MTIME_consistency) and warns about each one that
# differs, which shifts its notifications
for conf in "$fs"/*.conf; do
  mtime=$(sed -n 's/^MTIME=\([0-9]*\).*/\1/p' "$conf")
  img="${conf%.conf}"
  [[ -n $mtime && -e $img ]] && touch -h -d "@$mtime" "$img"
done
chmod -R a+rX "$dest"
