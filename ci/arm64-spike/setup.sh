#!/bin/bash
# setup.sh — make a GitHub runner look like a student's computer: an ordinary user without
# any privilege, Ubuntu's restriction on user namespaces in force, no Docker, and none of the
# kernel modules Docker had loaded. As root. The only step of the spike that is root.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu
here=$(cd "$(dirname "$0")" && pwd); . /etc/os-release
export DEBIAN_FRONTEND=noninteractive
apt-get -qq -o Acquire::Retries=5 update
apt-get -qq -o Acquire::Retries=5 install -y --no-install-recommends \
  podman crun catatonit uidmap dbus-user-session vde2 python3 iproute2 procps xterm xvfb xauth xdotool >/dev/null

echo "== the computer"
echo "$PRETTY_NAME, $(uname -rm), $(nproc) CPUs, $(awk '/MemTotal/{printf "%d MB", $2/1024}' /proc/meminfo), pages of $(getconf PAGESIZE) bytes"
echo "virtualization: $(systemd-detect-virt || true); /dev/kvm: $(ls -l /dev/kvm 2>&1)"
echo "vde2 $(dpkg-query -W -f '${Version}' vde2), podman $(dpkg-query -W -f '${Version}' podman), crun $(dpkg-query -W -f '${Version}' crun)"

echo "== Ubuntu's restriction on unprivileged user namespaces"
key=kernel.apparmor_restrict_unprivileged_userns
echo "as the runner has it: $(sysctl -n $key 2>&1)"
if sysctl -n $key >/dev/null 2>&1; then sysctl -qw $key=1; echo "now, as on a real computer: $(sysctl -n $key)"; fi
systemctl is-active apparmor || true
grep -l podman /etc/apparmor.d/* 2>/dev/null | head -3

echo "== without Docker and its modules"
systemctl stop docker.socket docker.service containerd.service 2>/dev/null || true
ip link del docker0 2>/dev/null || true
nft flush ruleset 2>/dev/null || true
for t in filter nat mangle raw; do for i in iptables-legacy ip6tables-legacy; do $i -t $t -F 2>/dev/null && $i -t $t -X 2>/dev/null; done; done || true
for _ in 1 2 3 4 5 6; do
  for m in $(lsmod | awk '$3 == 0 {print $1}' | grep -E '^(xt_|ipt_|ip6t_|nf_|nft_|nfnetlink|ip_tables|ip6_tables|iptable_|ip6table_|x_tables|br_netfilter|bridge|stp|llc|veth|vxlan|8021q|garp|mrp|ipip|ip_gre|gre|sit|tunnel4|ip_tunnel|sch_netem|sch_tbf|tun|overlay|ip_vs|dummy|macvlan)'); do
    modprobe -r "$m" 2>/dev/null || true
  done
done
lsmod | awk 'NR>1{print $1}' | sort > /tmp/modules-before
echo "network modules left: $(grep -E '^(xt_|ipt|nf|ip6|ip_|x_tables|br|8021q|sch_|tun|vxlan|overlay)' /tmp/modules-before | tr '\n' ' ')"

echo "== an ordinary user"
id studente >/dev/null 2>&1 || useradd -m -s /bin/bash studente
id studente; grep -h studente /etc/subuid /etc/subgid
install -d -o studente -g studente /home/studente/spike
install -m 755 -o studente -g studente "$here"/{lab.sh,all.sh,marionnet.sh,linux-container,pull.sh} /home/studente/spike/
