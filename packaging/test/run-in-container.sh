#!/bin/bash
# run-in-container.sh IMAGE VERSION — install the package of dist/ in a fresh container of
# IMAGE (debian:13, ubuntu:24.04, ubuntu:26.04: the .deb with apt; archlinux: the
# marionnet-rs-bin PKGBUILD made from the tarball with makepkg), then check-installed.sh.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
image=${1:?usage: run-in-container.sh IMAGE VERSION}
version=${2:?usage: run-in-container.sh IMAGE VERSION}
version=${version#v}
here=$(cd "$(dirname "$0")/../.." && pwd)
case $image in
  archlinux*)
    install='
      set -e
      sed -i "/^#\[multilib\]/,/^#Include/ s/^#//" /etc/pacman.conf
      pacman -Syu --noconfirm --needed base-devel xorg-server-xvfb xorg-xauth python procps-ng >/dev/null
      useradd -m builder
      mkdir /build && cp /src/packaging/arch/marionnet-rs-bin/PKGBUILD /dist/*.tar.gz /build/
      chown -R builder /build
      # the release tarball from dist/ instead of the GitHub release (the other sources are fetched)
      sed -i "s|\$url/releases/download/v\$pkgver/||; s|^pkgver=.*|pkgver=$VERSION|" /build/PKGBUILD
      su builder -c "cd /build && makepkg --noconfirm --nodeps" >/dev/null
      # what the package depends on comes from the repositories, lib32-glibc from [multilib]
      pacman -U --noconfirm /build/marionnet-rs-bin-*.pkg.tar.zst
      pacman -S --noconfirm --needed lib32-glibc >/dev/null' ;;
  *)
    install='
      set -e
      export DEBIAN_FRONTEND=noninteractive
      apt-get update -q >/dev/null
      apt-get install -y -q /dist/marionnet-rs_${VERSION}_amd64.deb xvfb xauth python3 procps >/dev/null' ;;
esac
# MRN_CONTAINER_PRELUDE: shell run first in the container (e.g. the proxy's certificate)
# DOCKER_ARGS: extra arguments (a network, a proxy and its certificate on a restricted host)
# shellcheck disable=SC2086
docker run --rm ${DOCKER_ARGS:-} -e VERSION="$version" -v "$here/dist:/dist:ro" -v "$here:/src:ro" "$image" \
  bash -c "${MRN_CONTAINER_PRELUDE:-true} && $install && /src/packaging/test/check-installed.sh $version"
