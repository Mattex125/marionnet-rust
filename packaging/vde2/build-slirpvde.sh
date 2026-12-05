#!/bin/bash
# build-slirpvde.sh ORIG.tar.gz DEBIAN.tar.xz OUT — slirpvde, the world gateway's program, built
# from Debian's vde2 2.3.2 (its sources and patches, unmodified) for the distributions whose
# vde2 no longer has it: vde2 2.3.3 (Arch) removed slirpvde altogether. libvdeplug is linked
# statically, so the result does not depend on (nor conflict with) the system's vde2.
# Used by the Arch packages (packaging/arch); OUT receives the executable `slirpvde`.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
orig=$(readlink -f "${1:?usage: build-slirpvde.sh ORIG.tar.gz DEBIAN.tar.xz OUT}")
deb=$(readlink -f "${2:?}")
out=$(readlink -f "${3:?}")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
tar xzf "$orig"
src=$(find . -maxdepth 1 -mindepth 1 -type d | head -1)
cd "$src"
tar xJf "$deb"
while read -r p; do
  [[ -z $p || $p == \#* ]] && continue
  patch -p1 -s < "debian/patches/$p"
done < debian/patches/series
autoreconf -fi >/dev/null 2>&1
# 2011 code: gnu17 and -fcommon for today's compilers (gcc 15)
CFLAGS="${CFLAGS:-} -O2 -std=gnu17 -fcommon -Wno-error" ./configure --disable-shared --enable-static \
  --disable-cryptcab --disable-pcap --disable-python --disable-tuntap --disable-kernel-switch \
  >"$work/configure.log" 2>&1 || { tail -40 "$work/configure.log" >&2; exit 1; }
for d in src/common src/lib src/slirpvde; do
  make -C "$d" >"$work/make.log" 2>&1 || { tail -40 "$work/make.log" >&2; exit 1; }
done
mkdir -p "$out"
install -m 0755 src/slirpvde/slirpvde "$out/slirpvde"
echo "$out/slirpvde"
