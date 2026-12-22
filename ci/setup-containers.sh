#!/bin/bash
# ci/setup-containers.sh [--without-docker] PACKAGE.deb — a student's computer, for the suite
# with container guests (INSTALLED=yes ci/suite.sh rust L3,C 1 -- --guests container): the
# package installed with what it depends on, the run user `mrn` with no privilege but the NAT
# bridge's gate, and Kathará's images, downloaded by that user as anybody would.
# As root, on a throw-away Ubuntu or Debian (a CI runner): it changes the whole system.
#   --without-docker   stop Docker, and take out of the kernel the modules it had loaded: what
#                      a machine needs must then be loaded on demand, as on a computer that has
#                      just been switched on
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
without_docker=no
[[ ${1:-} != --without-docker ]] || { without_docker=yes; shift; }
package=$(realpath "${1:?usage: setup-containers.sh [--without-docker] PACKAGE.deb}")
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
    for m in $(lsmod | awk '$3 == 0 {print $1}' | grep -E '^(x_tables|xt_|ipt|ip6t|ip_tables|ip6_tables|arp|eb|nf_|nft_|nfnetlink|bridge|br_netfilter|stp|llc|veth|vxlan|8021q|garp|mrp|ipip|ip_gre|gre|sit|tunnel4|ip_tunnel|sch_|overlay|tun$)'); do
      modprobe -r "$m" 2>/dev/null || true
    done
  done
fi

# the runners' /usr/local/bin can be written by everybody, which marionnet-sudoers.sh refuses
chmod go-w /usr/local /usr/local/bin
"$here/ci/retry.sh" 3 apt-get -qq -o Acquire::Retries=5 update
# the package brings its own dependencies; where the machines can also be UML guests, those of
# the containers are only suggested. The rest is the suite's
"$here/ci/retry.sh" 3 apt-get -qq -o Acquire::Retries=5 install -y "$package" \
  podman uidmap crun catatonit dbus-user-session xvfb xauth xdotool >/dev/null
marionnet --version

id mrn >/dev/null 2>&1 || useradd -m -s /bin/bash mrn
loginctl enable-linger mrn # its /run/user, also when it is not logged in
marionnet-sudoers.sh install --enable-natbridge mrn

# in a session of the user's, as a terminal would open; the runners give everybody the
# configuration folder of the runner's own user
"$here/ci/retry.sh" 3 systemd-run --quiet --pipe --wait --collect --uid=mrn -p PAMName=login \
  -p WorkingDirectory=/home/mrn -- /usr/bin/env -u XDG_CONFIG_HOME \
  marionnet images fetch --containers 2>&1 | grep -vE '^(Copying|Writing|Trying|Getting|Storing)' || true
runuser -u mrn -- env HOME=/home/mrn "XDG_RUNTIME_DIR=/run/user/$(id -u mrn)" bash -c 'cd && marionnet doctor' || true
[[ -f /home/mrn/.local/share/marionnet/containers/machine-kathara-base ]] || {
  echo "setup-containers.sh: the images were not downloaded" >&2
  exit 1
}
echo "network modules loaded: $(lsmod | awk 'NR > 1 {print $1}' | grep -E '^(x_tables|ip_tables|xt_|nf_|nft_|bridge|8021q|ipip|ip_gre|vxlan|sch_|tun$)' | sort | tr '\n' ' ')"
