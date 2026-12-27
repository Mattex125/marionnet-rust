#!/bin/bash
# check-installed.sh VERSION — run as root in a fresh container where the marionnet-rs package
# has just been installed (packaging/test/run-in-container.sh): what a student's machine would
# see. It checks the executables, the gates, `marionnet doctor`, the image installer (kernels
# only: the filesystems are a gigabyte), the real UML kernels (the i386 one needs the 32-bit C
# library: the .deb depends on it, on Arch run-in-container.sh installs it), a headless session
# that runs a switch with the distribution's VDE, a machine that is a container run by the
# distribution's Podman (all there is on ARM), the window under Xvfb, and an upgrade from the first
# release.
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

step "the NAT bridge, granted to the student: built with its DHCP server, then taken away"
if command -v pacman >/dev/null; then pacman -S --noconfirm --needed jq dnsmasq >/dev/null; fi
nat_bridge() {
  su student -c 'marionnet-natbridge.sh up --owner-pid $$ --dhcp && ip -br addr show type bridge &&
      pgrep -a dnsmasq && marionnet-natbridge.sh down --owner-pid $$ && ! pgrep dnsmasq' \
    || fail "the NAT bridge"
  ! ip -br link | grep '^mnbr' || fail "a bridge was left"
}
marionnet-sudoers.sh install --enable-natbridge student >/dev/null || fail "install --enable-natbridge"
nat_bridge
su student -c 'marionnet-lanbridge.sh status' || fail "marionnet-lanbridge.sh status"
marionnet-sudoers.sh uninstall student >/dev/null || fail "marionnet-sudoers.sh uninstall"

step "doctor (no image yet: it must say so, and the programs must be there)"
set +e; report=$(su student -c "marionnet doctor"); code=$?; set -e
echo "$report"
[[ $code == 1 ]] || fail "doctor without images: exit $code"
if [[ $(uname -m) == x86_64 ]]; then images="Guest images"; else images="Container images"; fi
grep -q "FAIL  $images" <<<"$report" || fail "doctor did not report the missing images"
for p in "VDE" "unixterm" "xterm" "Graphviz" "iproute2" "jq" "iptables" "dnsmasq"; do
  grep -Eq "ok    Programs: $p" <<<"$report" || fail "doctor: $p is missing after installing the package"
done
# the world gateway's slirpvde: vde2's on Debian and Ubuntu, the package's own on Arch
grep -q "ok    Programs: slirpvde" <<<"$report" || fail "doctor: slirpvde is missing"

if [[ $(uname -m) == x86_64 ]]; then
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
fi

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

sock=/tmp/mrn-check2.sock
step "two machines that are containers (Podman, as the student, without any privilege)"
if ! command -v podman >/dev/null; then  # only suggested where the machines can be UML guests
  if command -v apt-get >/dev/null; then
    DEBIAN_FRONTEND=noninteractive apt-get install -y -q podman uidmap >/dev/null
  else
    pacman -S --noconfirm --needed podman >/dev/null
  fi
fi
fetch="marionnet images fetch --containers --only kathara/base"
su student -c "$fetch" || { sleep 10; su student -c "$fetch"; } || fail "images fetch --containers"
su student -c "MARIONNET_TMPDIR=/tmp marionnet --headless --control-socket $sock" &
for _ in $(seq 50); do [[ -S $sock ]] && break; sleep 0.2; done
for request in "new /tmp/lab2.mar" "add machine m1 --distrib=kathara-base" \
    "add machine m2 --distrib=kathara-base" "connect c1 m1:eth0 m2:eth0 --crossover" \
    "ifconfig-set m1 eth0 ipv4-address 10.0.0.1/24" "ifconfig-set m2 eth0 ipv4-address 10.0.0.2/24" \
    "start-all" "wait-all --state=on --timeout=40"; do
  ask "$request" || fail "$request"
done
# (a machine is "on" as soon as it is switched on: its container comes a moment later)
running() { su student -c "podman ps -q" | wc -l; }
for _ in $(seq 60); do [[ $(running) != 2 ]] || break; sleep 0.5; done
if [[ $(running) != 2 ]]; then
  # what Marionnet tells its user, and Podman's side of it
  ask "notifications" || true
  su student -c "podman version; podman ps -a" || true
  fail "not two containers"
fi
ask "exec m1 --timeout=30 ping -c3 -W2 10.0.0.2" | tee /dev/stderr | grep -q ' 0% packet loss' \
  || fail "m1 does not reach m2"
# a machine's disk is taken from Podman's storage and put back there: it depends on its version
ask "exec m1 --timeout=30 -- echo still-here > /root/note" >/dev/null || fail "exec: a file on the disk"
for request in "poweroff-all" "wait-all --state=off --timeout=30" "start m1" "wait m1 --state=on --timeout=40"; do
  ask "$request" >/dev/null || fail "$request"
done
for _ in $(seq 60); do [[ $(running) != 1 ]] || break; sleep 0.5; done
ask "exec m1 --timeout=30 -- cat /root/note" | tee /dev/stderr | grep -q 'still-here' \
  || fail "m1's disk was lost at a poweroff"
ask "poweroff-all" >/dev/null || fail "poweroff-all"
ask "wait-all --state=off --timeout=30" >/dev/null || fail "the machines did not stop"
[[ -z $(su student -c "podman ps -aq") ]] || fail "a container was left"
ask "quit" >/dev/null || true
wait || true

step "the window opens and stays up under Xvfb, and the desktop entry has its class"
set +e
su student -c "GSK_RENDERER=cairo timeout 15 xvfb-run -a sh -c '
  (sleep 10; xwininfo -root -tree > /tmp/windows 2>&1) &
  exec marionnet /tmp/lab.mar'"
code=$?
set -e
[[ $code == 124 ]] || fail "the window ended with $code before the timeout"
class=$(sed -n 's/^StartupWMClass=//p' /usr/share/applications/org.marionnet.Marionnet.desktop)
grep -F "(\"$class\" \"$class\")" /tmp/windows || fail "no window of the class «$class»: $(cat /tmp/windows)"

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

if [[ $(uname -m) == x86_64 ]] && command -v apt-get >/dev/null; then
  step "an upgrade from the first release: what was granted stays, and its NAT bridge is repaired"
  old=marionnet-rs_0.1.0_amd64.deb
  curl -fsSL --retry 5 --retry-all-errors --connect-timeout 30 --speed-time 60 -o "/tmp/$old" \
    "https://github.com/Mattex125/marionnet-rust/releases/download/v0.1.0/$old" || fail "no $old"
  DEBIAN_FRONTEND=noninteractive apt-get install -y -q "/tmp/$old" >/dev/null
  marionnet-sudoers.sh install --enable-natbridge student >/dev/null || fail "0.1.0: the grant"
  DEBIAN_FRONTEND=noninteractive apt-get install -y -q "/dist/marionnet-rs_${version}_amd64.deb" >/dev/null
  [[ $(marionnet --version) == "marionnet $version" ]] || fail "after the upgrade: $(marionnet --version)"
  marionnet-sudoers.sh check student || fail "the upgrade lost what was granted"
  nat_bridge
fi

echo "ALL CHECKS PASSED ($(. /etc/os-release; echo "$PRETTY_NAME"))"
