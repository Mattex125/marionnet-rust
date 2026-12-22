#!/bin/bash
# prepare.sh — what the package of Marionnet would do once, as root: the kernel modules that an
# ordinary user cannot make the kernel load (modules-load.d), and an AppArmor profile of ours,
# which the programs of a machine inherit; without it the computer's own profiles (its
# tcpdump's, say) take hold of the programs of the machines that have the same path.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
echo "loaded by themselves: $(lsmod | awk 'NR>1{print $1}' | sort | comm -13 /tmp/modules-before - | tr '\n' ' ')"
for m in tun 8021q ip_tables iptable_filter iptable_nat iptable_mangle ip6_tables ip6table_filter ipip ip_gre sit sch_netem; do
  if grep -q "^$m " /proc/modules; then s="was there"
  elif modprobe "$m" 2>/dev/null; then if grep -q "^$m " /proc/modules; then s="loaded now"; else s="built in"; fi
  else s="MISSING from this kernel"; fi
  printf 'module %-16s %s\n' "$m" "$s"
done

if [[ -d /sys/kernel/security/apparmor ]]; then
  cat > /etc/apparmor.d/marionnet-container <<'PROFILE'
abi <abi/4.0>,
include <tunables/global>

profile marionnet-container /{home/studente/spike/all.sh,tmp/mrn-*/images/kernels/linux-container} flags=(attach_disconnected,mediate_deleted) {
  file,
  capability,
  network,
  userns,
  mount,
  remount,
  umount,
  pivot_root,
  signal,
  ptrace,
  unix,
  dbus,
  mqueue,
}
PROFILE
  apparmor_parser -r /etc/apparmor.d/marionnet-container && echo "module: AppArmor profile marionnet-container loaded"
  dmesg | grep 'apparmor="DENIED"' | grep -oE 'operation="[^"]*"|profile="[^"]*"|name="[^"]*"|peer="[^"]*"' | paste -sd' ' | sed 's/operation=/\noperation=/g' | sort | uniq -c | sort -rn | head -40 | sed 's/^/denied so far: /'
fi
