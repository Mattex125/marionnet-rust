#!/bin/bash
# ci/setup-containers.sh [--without-docker] [--switches] PACKAGE.deb — a student's computer, for
# the suite with container guests (INSTALLED=yes ci/suite.sh rust L3,C 1 -- --guests container):
# the package installed with what it depends on, the run user `mrn` with no privilege but the
# NAT bridge's gate, and Kathará's images, downloaded by that user as anybody would.
# As root, on a throw-away Ubuntu or Debian (a CI runner): it changes the whole system.
#   --without-docker   stop Docker, and take out of the kernel the modules it had loaded: what
#                      a machine needs must then be loaded on demand, as on a computer that has
#                      just been switched on
#   --switches         the images of the P4 and SDN labs too (1 GB to download), for C-13
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
without_docker=no switches=no
while [[ ${1:-} == --* ]]; do
  case $1 in
    --without-docker) without_docker=yes ;;
    --switches) switches=yes ;;
    *) echo "setup-containers.sh: unknown option $1" >&2; exit 2 ;;
  esac
  shift
done
package=$(realpath "${1:?usage: setup-containers.sh [--without-docker] [--switches] PACKAGE.deb}")
export DEBIAN_FRONTEND=noninteractive

# as on a real computer (GitHub's runners allow user namespaces to everybody)
restriction=kernel.apparmor_restrict_unprivileged_userns
if sysctl -n $restriction >/dev/null 2>&1; then sysctl -qw $restriction=1; fi

if [[ $without_docker == yes ]]; then
  systemctl stop docker.socket docker.service containerd.service 2>/dev/null || true
  ip link del docker0 2>/dev/null || true
  nft flush ruleset 2>/dev/null || true
  for i in iptables-legacy ip6tables-legacy; do
    for t in filter nat mangle raw; do
      $i -t $t -F 2>/dev/null && $i -t $t -X 2>/dev/null || true
    done
  done
  # in several rounds: they hold one another
  for _ in 1 2 3 4 5 6; do
    for m in $(lsmod | awk '$3 == 0 {print $1}' | grep -E '^(x_tables|xt_|ipt|ip6t|ip_tables|ip6_tables|arp|eb|nf_|nft_|nfnetlink|bridge|br_netfilter|stp|llc|veth|vxlan|8021q|garp|mrp|ipip|ip_gre|gre|sit|tunnel4|ip_tunnel|sch_|openvswitch|nsh|overlay|tun$)'); do
      modprobe -r "$m" 2>/dev/null || true
    done
  done
fi

# the runners' /usr/local/bin can be written by everybody, which marionnet-sudoers.sh refuses
chmod go-w /usr/local /usr/local/bin
# the package brings its own dependencies; where the machines can also be UML guests, those of
# the containers are only suggested. The rest is the suite's
"$here/ci/apt-install.sh" "$package" \
  podman uidmap crun catatonit dbus-user-session xvfb xauth xdotool >/dev/null
marionnet --version

id mrn >/dev/null 2>&1 || useradd -m -s /bin/bash mrn
loginctl enable-linger mrn # its /run/user, also when it is not logged in
marionnet-sudoers.sh install --enable-natbridge mrn

# in a session of the user's, as a terminal would open; the runners give everybody the
# configuration folder of the runner's own user
as_mrn() {
  systemd-run --quiet --pipe --wait --collect --uid=mrn -p PAMName=login -p RuntimeMaxSec=900 \
    -p WorkingDirectory=/home/mrn -- /usr/bin/env -u XDG_CONFIG_HOME "$@" 2>&1
}
fetch() {
  local i
  for i in 1 2 3; do
    as_mrn marionnet images fetch "$@" | grep -vE '^(Copying|Writing|Trying|Getting|Storing)' && return
    sleep $((20 * i))
  done
  echo "setup-containers.sh: the images were not downloaded" >&2
  return 1
}
fetch --containers
[[ $switches == no ]] || fetch kathara/bmv2 kathara/sdn kathara/pox
# on a PC the original's small guests beside them (14 MB), for the case with both (C-08)
[[ $(uname -m) != x86_64 ]] || fetch --only guignol --only i386
as_mrn marionnet doctor

# the lab of the original that L3-06 plays, from its sources at the oracle's commit
src=/opt/oracle/src
if [[ ! -d $src/doc-src/labs ]]; then
  commit=$(sed -n 's/^ORACLE_COMMIT=.*:-\([0-9a-f]\{40\}\)}"$/\1/p' "$here/oracle/setup-native.sh")
  git init -q "$src"
  RETRY_SECONDS=300 "$here/ci/retry.sh" 3 \
    git -C "$src" fetch -q --depth 1 https://git.launchpad.net/marionnet "$commit"
  git -C "$src" checkout -q FETCH_HEAD -- doc-src/labs
fi
echo "network modules loaded: $(lsmod | awk 'NR > 1 {print $1}' | grep -E '^(x_tables|ip_tables|xt_|nf_|nft_|bridge|8021q|ipip|ip_gre|vxlan|sch_|tun$)' | sort | tr '\n' ' ')"
