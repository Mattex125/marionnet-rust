#!/bin/bash
# modules.sh — what the kernel loaded by itself for the student's machines, then the modules
# that an ordinary user cannot make it load, as a package's modules-load.d would. As root.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
echo "loaded by themselves: $(lsmod | awk 'NR>1{print $1}' | sort | comm -13 /tmp/modules-before - | tr '\n' ' ')"
for m in tun 8021q ip_tables iptable_filter iptable_nat iptable_mangle ip6_tables ip6table_filter ipip ip_gre sit sch_netem; do
  if grep -q "^$m " /proc/modules; then s="was there"
  elif modprobe "$m" 2>/dev/null; then if grep -q "^$m " /proc/modules; then s="loaded now"; else s="built in"; fi
  else s="MISSING from this kernel"; fi
  printf 'module %-16s %s\n' "$m" "$s"
done
