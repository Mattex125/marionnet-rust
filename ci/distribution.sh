#!/bin/bash
# ci/distribution.sh BACKEND LEVELS — the suite in a distribution: the port as its package
# installed it, with that distribution's own programs (VDE, Graphviz, sudo, dnsmasq…), which
# are not the same in all, nor from one year to the next. As root, in the fresh container of
# packaging/test/run-in-container.sh, which has just installed the package:
#   DOCKER_ARGS="-v $PWD/results:/src/results -v /opt/oracle/images:/opt/oracle/images:ro
#     -v /opt/oracle/src:/opt/oracle/src:ro --shm-size 4g" \
#     packaging/test/run-in-container.sh debian:13 VERSION "/src/ci/distribution.sh rust L1,L2,L3"
# (the executables of the suite are in bin/, or a release build; the original's images and labs
# are for L3, and its guests' memory is in /dev/shm)
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
backend=${1:?usage: distribution.sh BACKEND LEVELS}
levels=${2:?usage: distribution.sh BACKEND LEVELS}
# what the cases themselves use, and the package only suggests
if command -v pacman >/dev/null; then
  RETRY_SECONDS=600 "$here/ci/retry.sh" 3 pacman -S --noconfirm --needed jq dnsmasq xdotool xorg-xwininfo strace \
    psmisc iputils socat ttf-dejavu cantarell-fonts >/dev/null
  pacman -Q vde2 graphviz sudo dnsmasq gtk4 libadwaita
else
  RETRY_SECONDS=600 "$here/ci/retry.sh" 3 apt-get install -y -q --no-install-recommends jq dnsmasq-base tzdata \
    xdotool x11-utils strace psmisc iputils-ping socat fonts-dejavu-core fonts-cantarell >/dev/null
  dpkg-query -W vde2 graphviz sudo dnsmasq-base libgtk-4-1 libadwaita-1-0
fi
id mrn >/dev/null 2>&1 || useradd -m -s /bin/bash mrn
marionnet-sudoers.sh install --enable-natbridge mrn >/dev/null
bin=$here/bin
[[ -d $bin ]] || bin=$here/target/release
INSTALLED=yes BIN_DIR=$bin exec bash "$here/ci/suite.sh" "$backend" "$levels"
