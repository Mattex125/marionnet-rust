#!/bin/bash
# Build and install the OCaml Marionnet oracle (frozen at a13af26) on this machine.
#
# The source (ORACLE_SRC_ORIGIN: the official repository by default, or a local clone) is NEVER
# modified:
# the build happens in a private clone under $ORACLE_ROOT/src, which keeps the full history
# (Marionnet derives its version number from `git rev-list --count`).
#
# Idempotent: every stage is skipped when its result is already there.
# Usage: sudo oracle/setup-native.sh            (run as root)
#
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail

ORACLE_COMMIT="${ORACLE_COMMIT:-a13af2613ab4519ba5b288ada17d49012366f779}"
ORACLE_SRC_ORIGIN="${ORACLE_SRC_ORIGIN:-https://git.launchpad.net/marionnet}"
ORACLE_ROOT="${ORACLE_ROOT:-/opt/oracle}"
ORACLE_USER="${ORACLE_USER:-mrn}"
OCAML_VERSION="5.4.1"
export OPAMROOT="${OPAMROOT:-$ORACLE_ROOT/opam}"
export OPAMYES=1 OPAMROOTISOK=1 DEBIAN_FRONTEND=noninteractive

# The lists below are the ones of the oracle's own Makefile (print-required-packages-*,
# print-opam-packages), plus what the test harness needs around the oracle.
APT_BUILD="opam pkg-config build-essential libgtk-3-dev libgtksourceview-3.0-dev gettext git m4 unzip bubblewrap"
APT_RUNTIME="vde2 graphviz xterm iproute2 sudo x11-xserver-utils xauth jq socat dnsmasq-base xz-utils libgtksourceview-3.0-1"
APT_HARNESS="xvfb x11-utils fonts-freefont-ttf iptables strace python3 util-linux procps psmisc curl ca-certificates iputils-ping"
# The Rust GUI (marionnet-gui, Phase 4): GTK 4.14, libadwaita 1.5, GtkSourceView 5 (Ubuntu 24.04).
APT_GUI="libgtk-4-dev libadwaita-1-dev libgtksourceview-5-dev fonts-cantarell"
OPAM_PACKAGES="dune dune-site camlp4 camlp-streams inotify lablgtk3 lablgtk3-sourceview3 conf-gtksourceview3 yojson base64 cmarkit ocamlfind"

log() { printf '\n=== [%s] %s\n' "$(date +%T)" "$*"; }

log "apt packages"
apt-get -o Acquire::Retries=5 update -q
apt-get -o Acquire::Retries=5 install -y -q --no-install-recommends $APT_BUILD $APT_RUNTIME $APT_HARNESS $APT_GUI

log "oracle user ($ORACLE_USER)"
id "$ORACLE_USER" >/dev/null 2>&1 || useradd -m -s /bin/bash "$ORACLE_USER"

log "opam root $OPAMROOT, switch $OCAML_VERSION"
mkdir -p "$ORACLE_ROOT"
if [[ ! -d $OPAMROOT/default && ! -f $OPAMROOT/config ]]; then
  opam init --bare --disable-sandboxing -y -q
fi
opam switch list -s 2>/dev/null | grep -qx "$OCAML_VERSION" || opam switch create "$OCAML_VERSION" -y
eval "$(opam env --switch="$OCAML_VERSION" --set-switch)"
missing=$(for p in $OPAM_PACKAGES; do opam list --installed --short | grep -qx "$p" || echo "$p"; done)
[[ -z $missing ]] || opam install -y $missing
opam switch export --full --freeze "$ORACLE_ROOT/opam-switch.lock" 2>/dev/null || \
  opam switch export "$ORACLE_ROOT/opam-switch.lock"

log "private clone of the oracle at $ORACLE_COMMIT"
if [[ ! -d $ORACLE_ROOT/src/.git ]]; then
  # Launchpad's git can fail now and then: three tries, a partial clone removed each time
  for i in 1 2 3; do
    git clone -q "$ORACLE_SRC_ORIGIN" "$ORACLE_ROOT/src" && break
    rm -rf "$ORACLE_ROOT/src"
    ((i < 3)) || { log "cloning $ORACLE_SRC_ORIGIN failed three times"; exit 1; }
    sleep $((20 * i))
  done
fi
git -C "$ORACLE_ROOT/src" checkout -q "$ORACLE_COMMIT"
test "$(git -C "$ORACLE_ROOT/src" rev-parse HEAD)" = "$ORACLE_COMMIT"

log "dune build (testing profile) + install-for-testing"
cd "$ORACLE_ROOT/src"
ln -sf CONFIGME.testing.sh CONFIGME.choice
dune build 2>&1 | tail -20
# install-for-testing: installs into the opam switch and lays the privileged gates (root-owned,
# /usr/local/bin) + the sudoers socle for $ORACLE_USER.
make install-for-testing WITH_SUDOERS=no
make install-privileged-gates USER="$ORACLE_USER" || true
/usr/local/bin/marionnet-sudoers.sh install "$ORACLE_USER"
# (b) the NAT bridge grant, used by L2-14 and L3-10 (the LAN bridge grant is never given:
# it would enslave the host NIC of the test machine).
/usr/local/bin/marionnet-sudoers.sh install --enable-natbridge "$ORACLE_USER"
# 32-bit UML kernels (router image guignol): opt-in in the oracle Makefile, needed by L3.
dpkg --add-architecture i386 && apt-get -o Acquire::Retries=5 update -q && apt-get -o Acquire::Retries=5 install -y -q libc6:i386
/usr/local/bin/marionnet-sudoers.sh check --explain || true

log "/dev/net/tun"
# The standard mode on Debian/Ubuntu is 0666: an unprivileged process (vde_switch -tap, the
# UML kernel's eth42=tuntap) attaches to a tap it OWNS through it. Some containers create the
# node 0600, which silently leaves every tap without carrier.
# Not fatal: a `docker build' has no /dev/net/tun at all (the device is given at `docker run'
# time, --device /dev/net/tun, with the mode of the host's node).
{ [[ -c /dev/net/tun ]] || /usr/local/bin/marionnet-tun-device.sh create; } && chmod 0666 /dev/net/tun \
  || echo "warning: no /dev/net/tun here; give it to the container at run time (mode 0666)" >&2

# IPv4 forwarding on, as on the host where the goldens were recorded: the NAT gate turns it
# on (`priv forward-on') only when it finds it off, and turns it back off at `down', so the
# L2-14 trace depends on it. A reboot resets it to 0.
log "net.ipv4.ip_forward=1"
sysctl -q -w net.ipv4.ip_forward=1 \
  || echo "warning: cannot set net.ipv4.ip_forward (the L2-14 trace expects it on)" >&2

log "permissions for $ORACLE_USER"
chmod -R a+rX "$ORACLE_ROOT"
cat > "$ORACLE_ROOT/env.sh" <<EOF
# Source this to get the oracle on PATH.
export OPAMROOT=$OPAMROOT
eval "\$(opam env --root=$OPAMROOT --switch=$OCAML_VERSION --set-root --set-switch 2>/dev/null)"
export MARIONNET_ORACLE_BIN=\$OPAM_SWITCH_PREFIX/bin/marionnet.native
export MARIONNET_ORACLE_SRC=$ORACLE_ROOT/src
EOF
log "done: $(bash -c ". $ORACLE_ROOT/env.sh; command -v marionnet.native")"
