#!/usr/bin/env python3
# fuzz_labs.py OUT_DIR SEED COUNT [CORPUS_DIR...] — writes COUNT random labs for the
# differential fuzzing of the K1 cases, and prints their list (`DIR[<TAB>--force-lab]`).
#
# Two sources, half each when a corpus is given:
#  - a grammar of Kathará's files (lab.conf, lab.dep, lab.links, lab.ext) whose pieces are
#    the troublesome ones: Unicode letters and digits, underscores inside numbers, quotes,
#    comments, odd whitespace, CRLF, option values on both sides of every check;
#  - mutations of real labs (CORPUS_DIR: folders holding a lab.conf): a line duplicated,
#    dropped, swapped, or a character inserted, deleted or replaced.
# The same SEED gives the same labs. The alphabet leaves out the characters whose Unicode
# properties changed after Unicode 15 and the CJK numerals (see marionnet-core's kathara::py).
#
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
import os
import random
import sys

NAMES = ["pc1", "pc2", "r1", "r2", "a", "b", "s", "1x", "_y", "x" * 30, "x" * 31, "PC", "pc-1",
         "shared", "_test", "pè", "web_server"]
CDS = ["A", "B", "C", "lan", "100", "città", "A-B", "A.B", "é", "x y", "_", "Ω"]
NUMS = ["0", "1", "2", "3", "00", "01", "1_0", "0_1", "1__0", "_1", "١", "०",
        "²", "½", "x", "99999999999999999999", "7", "1٣"]
MACS = ["02:42:ac:11:00:02", "02:42:AC:11:00:FF", "02:42:ac:11:00", "02-42-ac-11-00-02", "",
        "zz:zz:zz:zz:zz:zz"]
OPTIONS = {
    "image": ["kathara/base", "kathara/frr", "kathara/quagga", ""],
    "mem": ["128m", "1g", "x"],
    "cpus": ["0.5", "2"],
    "exec": ["echo hi", "a=b", "echo #1"],
    "bridged": ["true", "True", "yes", "0", "off", "maybe", "TRUE"],
    "privileged": ["1", "no", "x"],
    "ipv6": ["true", "false"],
    "sysctl": ["net.ipv4.ip_forward=1", "net.ipv4.x=-5", "net.ipv4.x=--5", "net.a.b=½",
               "net.a.b=٣", "net.x=1", "kernel.x=1", "net.a.b=1=2", "net.a-b.c_d= 7 ",
               "net.ipv4.tcp=bbr", "net.a.b="],
    "env": ["A=1", "B= x ", "C=x=y", "NOEQ", "A-B=1", "è=1", "=1"],
    "ulimit": ["memlock=-1:-1", "nofile=1024:2048", "nproc=5000:100", "core=7", "x=-2",
               "x=-1:5", "x=y", "stack=8:-1", "x=٣"],
    "port": ["8080:80/tcp", "53/UDP", "80/icmp", "x:80", "1:2/tcp/x", "1:2:3", "30:1", "3000:2",
             "+5:6", " 7:8"],
    "volume": ["data|/data", "/a/../b|/b|rw", "a|/b|wx", "a", "||a||/b||rx||"],
    "shell": ["/bin/sh"],
    "num_terms": ["2"],
    "foo": ["bar"],
}
META = ["LAB_NAME", "LAB_DESCRIPTION", "LAB_VERSION", "LAB_AUTHOR", "LAB_EMAIL", "LAB_WEB",
        "LAB_OTHER"]
SPACES = ["", " ", "  ", "\t", " ", "\x1c", "　"]
QUOTES = ['"', "'", "", '"', '"']


def quoted(r, v):
    q = r.choice(QUOTES)
    if r.random() < 0.05:
        return q + v + r.choice(['"', "'", ""])
    return q + v + q


def comment(r):
    return r.choice(["", "", "", " # c", "  #c", "#c", "\t# it's", " # \"q\""])


def conf_line(r):
    k = r.random()
    if k < 0.45:
        cd = r.choice(CDS)
        if r.random() < 0.2:
            cd = cd + "/" + r.choice(MACS)
        return f"{r.choice(NAMES)}[{r.choice(NUMS)}]={quoted(r, cd)}{comment(r)}"
    if k < 0.8:
        opt = r.choice(list(OPTIONS))
        return f"{r.choice(NAMES)}[{opt}]={quoted(r, r.choice(OPTIONS[opt]))}{comment(r)}"
    if k < 0.9:
        return f"{r.choice(META)}={quoted(r, r.choice(['demo', 'a=b', 'x y', '']))}"
    return r.choice(["# comment", "  # indented", "", "   ", "garbage", "pc1[0]", "[0]=A",
                     "pc1[]=A", "pc1 [0]=A"])


def lab_conf(r):
    lines = [conf_line(r) for _ in range(r.randint(0, 12))]
    # a well-formed core half of the time, so that the deeper checks are reached
    if r.random() < 0.5:
        n = r.randint(1, 4)
        for i in range(n):
            for j in range(r.randint(1, 3)):
                lines.append(f'd{i}[{j}]="{r.choice(["A", "B", "C"])}"')
    r.shuffle(lines)
    lines = [r.choice(SPACES) + l if r.random() < 0.1 else l for l in lines]
    nl = "\r\n" if r.random() < 0.1 else "\n"
    text = nl.join(lines) + (nl if r.random() < 0.9 else "")
    return text


def lab_dep(r, names):
    out = []
    for _ in range(r.randint(1, 4)):
        k = r.choice(names)
        deps = " ".join(r.choice(names) for _ in range(r.randint(1, 3)))
        out.append(f"{k}:{r.choice(['', ' ', ' ', chr(9), '  '])}{deps}")
    if r.random() < 0.2:
        out.append(r.choice(["# c", "bad line", "a -> b"]))
    return "\n".join(out) + "\n"


def lab_links(r):
    out = []
    for _ in range(r.randint(1, 4)):
        cd = r.choice(["A", "B", "C", "Z", "città"])
        arg = r.choice(["type", "type", "ageing_time", "group_fwd_mask", "external", "mtu"])
        val = {"type": ["bridge", "hub", "p2p", "switch"],
               "ageing_time": ["0", "300", "-1", "0x10", "4294967296", "x"],
               "group_fwd_mask": ["0x4000", "4", "8", "65536"],
               "external": ["enp9s0", "enp9s0.20", "enp9s0.5000", "en-p", "eth0.0"],
               "mtu": ["1500"]}[arg]
        out.append(f"{cd}[{arg}]={quoted(r, r.choice(val))}{comment(r)}")
    return "\n".join(out) + "\n"


def lab_ext(r):
    return "\n".join(f"{r.choice(['A', 'B', 'Z'])}{r.choice([' ', chr(9), ''])}"
                     f"{r.choice(['enp9s0', 'eth1.20', 'eth1.0', 'e-1'])}"
                     for _ in range(r.randint(1, 3))) + "\n"


def mutate(r, text):
    lines = text.split("\n")
    for _ in range(r.randint(1, 3)):
        if not lines:
            break
        i = r.randrange(len(lines))
        op = r.randint(0, 5)
        if op == 0:
            lines.insert(i, lines[i])
        elif op == 1:
            del lines[i]
        elif op == 2:
            j = r.randrange(len(lines))
            lines[i], lines[j] = lines[j], lines[i]
        elif lines[i]:
            p = r.randrange(len(lines[i]))
            ch = r.choice(['"', "'", "#", " ", "[", "]", "=", "/", "_", "1", "١", "x"])
            if op == 3:
                lines[i] = lines[i][:p] + ch + lines[i][p:]
            elif op == 4:
                lines[i] = lines[i][:p] + lines[i][p + 1:]
            else:
                lines[i] = lines[i][:p] + ch + lines[i][p + 1:]
    return "\n".join(lines)


def main():
    out, seed, count = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
    corpus = [os.path.join(c, f) for c in sys.argv[4:] for f in ["lab.conf"]
              if os.path.isfile(os.path.join(c, f))]
    r = random.Random(seed)
    for n in range(count):
        d = os.path.join(out, f"fuzz-{seed}-{n:05d}")
        os.makedirs(d, exist_ok=True)
        files = {}
        if corpus and n % 2:
            src = r.choice(corpus)
            with open(src, encoding="utf-8") as fh:
                files["lab.conf"] = mutate(r, fh.read())
            for extra in ("lab.dep", "lab.links", "lab.ext"):
                p = os.path.join(os.path.dirname(src), extra)
                if os.path.isfile(p):
                    with open(p, encoding="utf-8") as fh:
                        files[extra] = mutate(r, fh.read()) if r.random() < 0.5 else fh.read()
        else:
            files["lab.conf"] = lab_conf(r)
            names = NAMES[:6] + ["d0", "d1", "d2"]
            if r.random() < 0.3:
                files["lab.dep"] = lab_dep(r, names)
            if r.random() < 0.3:
                files["lab.links"] = lab_links(r)
            if r.random() < 0.1:
                files["lab.ext"] = lab_ext(r)
        for f, t in files.items():
            with open(os.path.join(d, f), "w", encoding="utf-8", newline="") as fh:
                fh.write(t)
        print(d)


if __name__ == "__main__":
    main()
