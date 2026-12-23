#!/bin/bash
# probe.sh SYSCTLS [FILE...] — what the K3/K4 cases compare of a device, as plain text. The same
# script runs in Kathará's containers and in Marionnet's guests (whose `ip` may be from 2014:
# no JSON); the harness parses and normalizes it. SYSCTLS: extra sysctl names, comma separated
# (or none); FILE: paths whose MD5 is wanted (the lab's files, as they should have landed).
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
extra=$1; shift
echo "### hostname"; hostname
echo "### addr"; ip -4 -o addr show 2>/dev/null
echo "### addr6"; ip -6 -o addr show 2>/dev/null
echo "### link"; ip -o link show 2>/dev/null
echo "### route"; ip -4 route show 2>/dev/null
echo "### route6"; ip -6 route show 2>/dev/null
# FRR installs its routes on nexthop objects (`nhid N`), whose next hops `ip route` does not
# print on a kernel without multipath routing (Marionnet's): the objects themselves
echo "### nexthop"; ip nexthop show 2>/dev/null
echo "### sysctl"
for k in net.ipv4.ip_forward net.ipv4.conf.all.rp_filter net.ipv4.conf.default.rp_filter \
         net.ipv4.icmp_ratelimit $(echo "$extra" | tr ',' ' ' | sed 's/^none$//'); do
  echo "$k=$(sysctl -n "$k" 2>/dev/null)"
done
echo "### hosts"; cat /etc/hosts 2>/dev/null
echo "### startup"; grep '^+' /var/log/startup.log 2>/dev/null
echo "### files"
for f in "$@"; do
  if [ -f "$f" ]; then echo "$(md5sum < "$f" | cut -c1-32) $f"; else echo "- $f"; fi
done
echo "### daemons"
for d in zebra ripd ripngd ospfd ospf6d bgpd isisd bfdd staticd radvd named lighttpd apache2 nginx dnsmasq; do
  pidof "$d" >/dev/null 2>&1 && echo "$d"
done
echo "### end"
