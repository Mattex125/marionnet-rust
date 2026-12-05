#!/bin/bash
# check-installed.sh VERSION — run as root in a fresh container where the marionnet-rs package
# has just been installed (packaging/test/run-in-container.sh): what a student's machine would
# see. It checks the executables, the gates, `marionnet doctor`, the image installer (kernels
# only: the filesystems are a gigabyte), the real UML kernels (the i386 one needs the 32-bit C
# library the package recommends), a headless session that runs a switch with the
# distribution's VDE, and the window under Xvfb.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
version=${1:?usage: check-installed.sh VERSION}
version=${version#v}
step() { echo "== $*"; }
fail() { echo "FAILED: $*" >&2; exit 1; }

step "version"
[[ $(marionnet --version) == "marionnet $version" ]] || fail "marionnet --version: $(marionnet --version)"

step "the gates, root-owned beside marionnet"
for g in sudoers tap tun-device natbridge dnsmasq ipv6 lanbridge; do
  f=$(command -v "marionnet-$g.sh") || fail "marionnet-$g.sh is not installed"
  [[ $(stat -c %U "$f") == root ]] || fail "$f is not root-owned"
done
id student >/dev/null 2>&1 || useradd -m student
marionnet-sudoers.sh print student >/dev/null || fail "marionnet-sudoers.sh print"
marionnet-sudoers.sh install student >/dev/null || fail "marionnet-sudoers.sh install"
marionnet-sudoers.sh check student || fail "marionnet-sudoers.sh check: the rule is not usable"
marionnet-sudoers.sh uninstall student >/dev/null || fail "marionnet-sudoers.sh uninstall"

step "doctor (no image yet: it must say so, and the programs must be there)"
set +e; report=$(su student -c "marionnet doctor"); code=$?; set -e
echo "$report"
[[ $code == 1 ]] || fail "doctor without images: exit $code"
grep -q "FAIL  Guest images" <<<"$report" || fail "doctor did not report the missing images"
for p in "VDE" "unixterm" "xterm" "Graphviz" "iproute2"; do
  grep -Eq "ok    Programs: $p" <<<"$report" || fail "doctor: $p is missing after installing the package"
done
# the world gateway's slirpvde: vde2's on Debian and Ubuntu, the package's own on Arch
grep -q "ok    Programs: slirpvde" <<<"$report" || fail "doctor: slirpvde is missing"

step "the kernels, through marionnet images fetch (as the student, in ~/.local)"
# once more after a pause: a network glitch is not what this checks
su student -c "marionnet images fetch --only kernels_" \
  || { sleep 10; su student -c "marionnet images fetch --only kernels_"; } || fail "images fetch"
k=/home/student/.local/share/marionnet/kernels
for kernel in "$k"/linux-6.12.95 "$k"/linux-6.12.95-i386; do
  [[ -x $kernel ]] || fail "$kernel was not installed"
  su student -c "$kernel --version" | grep -q "6.12.95" || fail "$kernel does not run here"
done
report=$(su student -c "marionnet doctor" || true)
grep -q "kernels in /home/student/.local/share/marionnet" <<<"$report" \
  || fail "doctor does not find the kernels the student fetched: $report"

step "a headless session runs a switch with the distribution's VDE"
sock=/tmp/mrn-check.sock
su student -c "MARIONNET_TMPDIR=/tmp marionnet --headless --control-socket $sock" &
for _ in $(seq 50); do [[ -S $sock ]] && break; sleep 0.2; done
ask() {
  python3 - "$sock" "$1" <<'PY'
import json, socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.sendall((sys.argv[2] + "\n").encode())
data = b""
while not data.endswith(b"\n"):
    c = s.recv(65536)
    if not c: break
    data += c
r = json.loads(data); print(json.dumps(r))
sys.exit(0 if r.get("ok") else 1)
PY
}
ask "new /tmp/lab.mar" >/dev/null || fail "new"
ask "add switch s1" >/dev/null || fail "add switch"
ask "add hub h1" >/dev/null || fail "add hub"
ask "start s1" >/dev/null || fail "start s1"
ask "wait s1 --state=on --timeout=20" || fail "the switch did not start"
pgrep -u student vde_switch >/dev/null || { ps aux; fail "no vde_switch process"; }
ask "add world_gateway G1" >/dev/null || fail "add world_gateway"
ask "start G1" >/dev/null || fail "start G1"
ask "wait G1 --state=on --timeout=20" || fail "the world gateway did not start"
pgrep -u student slirpvde >/dev/null || { ps aux; fail "no slirpvde process (world gateway)"; }
ask "stop G1" >/dev/null || fail "stop G1"
ask "stop s1" >/dev/null || fail "stop s1"
ask "wait s1 --state=off --timeout=20" >/dev/null || fail "the switch did not stop"
ask "save" || fail "save"
ask "quit" >/dev/null || true
wait || true
[[ -s /tmp/lab.mar ]] || fail "the project was not saved"

step "the window opens and stays up under Xvfb"
set +e
su student -c "GSK_RENDERER=cairo timeout 15 xvfb-run -a marionnet /tmp/lab.mar"
code=$?
set -e
[[ $code == 124 ]] || fail "the window ended with $code before the timeout"

step "removing the package takes its sudoers rules away"
marionnet-sudoers.sh install student >/dev/null || fail "marionnet-sudoers.sh install"
ls /etc/sudoers.d/marionnet* >/dev/null 2>&1 || fail "no sudoers rule to remove"
if command -v apt-get >/dev/null; then
  DEBIAN_FRONTEND=noninteractive apt-get remove -y -q marionnet-rs >/dev/null
else
  pacman -R --noconfirm "$(pacman -Qq | grep -x 'marionnet-rs\(-bin\)\?')" >/dev/null
fi
if ls /etc/sudoers.d/marionnet* >/dev/null 2>&1; then fail "the sudoers rules outlived the package"; fi
[[ ! -e /usr/bin/marionnet ]] || fail "marionnet is still installed"

echo "ALL CHECKS PASSED ($(. /etc/os-release; echo "$PRETTY_NAME"))"
