#!/usr/bin/env python3
# make-v2-fixtures.py SOCKET OUTDIR — the v2 projects of L1-23, made by the original Marionnet
# as it was before the JSON format (upstream a4055b1, the last commit writing v2), driven
# through its control socket. Run that build with the oracle's images (see
# crates/oracle-harness/fixtures/legacy/README.md); the files it saves are the fixtures.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
import json, os, socket, sys, time

SOCK, OUT = sys.argv[1], sys.argv[2]

def ask(line, ok=True):
    s = socket.socket(socket.AF_UNIX); s.connect(SOCK); s.sendall((line + "\n").encode()); d = b""
    while not d.endswith(b"\n"):
        c = s.recv(1 << 20)
        if not c: break
        d += c
    r = json.loads(d)
    if ok and not r.get("ok"):
        sys.exit(f"{line}: {r}")
    return r

def project(name, lines):
    path = os.path.join(OUT, name + ".mar")
    ask(f"new {path}")
    for l in lines:
        ask(l)
    ask("save")
    ask("close")
    print(path)

os.makedirs(OUT, exist_ok=True)
DISTRIB = "debian-wheezy-08367"

project("v2-empty", [])

project("v2-lab", [
    # every kind
    "add machine pc1", "add machine pc2 --ports=2", "add machine srv",
    "add switch S1 --ports=6", "add hub H1", "add router R1", "add router R2",
    "add cloud C1", "add world_gateway G1", "add world_bridge B1",
    # cables: straight and crossover
    "connect c1 pc1:eth0 S1:port1", "connect c2 pc2:eth0 S1:port2",
    "connect c3 S1:port3 R1:port0", "connect c4 R1:port1 R2:port0 --crossover",
    "connect c5 R2:port1 H1:port1", "connect c6 srv:eth0 H1:port2",
    "connect c7 R2:port2 C1:port0", "connect c8 C1:port1 G1:port1",
    "connect c9 pc2:eth1 B1:eth0",
    # labels (one not ASCII), memory, distribution
    "set pc1 label Alice’s PC", "set srv label web server", "set S1 label floor 1",
    f"set pc1 distrib {DISTRIB}", "set srv memory 256",
    # addresses: IPv4 with gateways, IPv6, an MTU
    "ifconfig-set pc1 eth0 ipv4-address 10.0.1.1/24", "ifconfig-set pc1 eth0 ipv4-gateway 10.0.1.254",
    "ifconfig-set pc2 eth0 ipv4-address 10.0.1.2/24", "ifconfig-set pc2 eth1 ipv6-address 2001:db8::2/64",
    "ifconfig-set srv eth0 ipv4-address 10.0.3.10/24", "ifconfig-set srv eth0 mtu 1400",
    "ifconfig-set R1 port0 ipv4-address 10.0.1.254/24", "ifconfig-set R1 port1 ipv4-address 10.0.2.1/30",
    "ifconfig-set R2 port0 ipv4-address 10.0.2.2/30", "ifconfig-set R2 port1 ipv4-address 10.0.3.254/24",
    # defects: ports and cables, both directions
    "defects-set srv eth0 inward loss 30", "defects-set srv eth0 outward minimum-delay-ms 40",
    "defects-set srv eth0 outward maximum-delay-ms 60", "defects-set c4 leftward duplication 5",
    "defects-set c4 rightward flipped-bits 1", "defects-set S1 port1 inward loss 2",
    # startup scripts: a machine's (a firewall) and a router's
    "rc-set srv --enable nft add table inet filter; nft add chain inet filter input '{ type filter hook input priority 0; }'",
    "rc-set R1 --enable echo 1 > /proc/sys/net/ipv4/ip_forward",
])

project("v2-history", [
    "add machine m1", "add switch S1", "connect c1 m1:eth0 S1:port1",
    f"set m1 distrib {DISTRIB}", "set m1 kernel 6.12.95-i386",
    "ifconfig-set m1 eth0 ipv4-address 192.168.0.1/24",
])
# a state in the history: start m1, let it boot, stop it, comment the state
path = os.path.join(OUT, "v2-history.mar")
ask(f"open {path}")
ask("start m1")
ask("wait m1 --state=on --timeout=120")
time.sleep(20)
ask("stop m1")
ask("wait m1 --state=off --timeout=180")
h = ask("history m1")
cow = None
def find_cow(x):
    global cow
    if isinstance(x, dict):
        for k, v in x.items():
            if isinstance(v, str) and v.endswith(".cow") and cow is None:
                cow = v
            find_cow(v)
    elif isinstance(x, list):
        for v in x:
            find_cow(v)
find_cow(h)
if cow:
    ask(f"history-set {cow} comment after the first boot")
ask("save")
ask("close")
print(path, "(history:", cow, ")")
