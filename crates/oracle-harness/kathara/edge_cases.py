#!/usr/bin/env python3
# edge_cases.py OUT_DIR — writes the hand-made labs of the K1 cases, one folder each: every
# rule of Kathará's lab readers, and every quirk of them found by reading its code (3.9.0),
# so that the Rust reader is compared with Kathará on each (dump_model.py on both sides).
#
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
import os
import sys

OK2 = 'pc1[0]="A"\npc2[0]="A"\n'

# name -> {file: content}; str is written as UTF-8, bytes as they are; a name ending in
# "/" is a folder (FolderParser cases)
CASES = {
    # -- lab.conf: the assignment line
    "conf-double-quotes": {"lab.conf": OK2},
    "conf-single-quotes": {"lab.conf": "pc1[0]='A'\npc2[0]='A'\n"},
    "conf-no-quotes": {"lab.conf": "pc1[0]=A\npc2[0]=A\n"},
    "conf-mismatched-quotes": {"lab.conf": "pc1[0]=\"A'\n"},
    "conf-quote-not-closed": {"lab.conf": 'pc1[0]="A\n'},
    "conf-empty-quoted": {"lab.conf": 'pc1[0]=""\n'},
    "conf-empty-value": {"lab.conf": "pc1[0]=\n"},
    "conf-text-after-quote": {"lab.conf": 'pc1[0]="A"x\n'},
    "conf-comment-after-quoted": {"lab.conf": 'pc1[0]="A"   # eth0\npc1[image]="kathara/base" # img\n'},
    "conf-comment-after-unquoted": {"lab.conf": "pc1[0]=A # eth0 joins the value\n"},
    "conf-comment-after-unquoted-meta": {"lab.conf": "pc1[0]=A\npc1[image]=kathara/frr # it stays\n"},
    "conf-unquoted-with-quote-in-comment": {"lab.conf": "pc1[0]=A #it's eth0\n"},
    "conf-hash-without-space": {"lab.conf": "pc1[0]=A#x\n"},
    "conf-hash-in-quoted-value": {"lab.conf": 'pc1[0]="A"\npc1[exec]="echo #1"\n'},
    "conf-equals-in-value": {"lab.conf": 'pc1[0]="A"\npc1[exec]="a=b=c"\n'},
    "conf-spaces-around": {"lab.conf": '   pc1[0]="A"   \n\t\n'},
    "conf-space-before-bracket": {"lab.conf": 'pc1 [0]="A"\n'},
    "conf-space-after-equals": {"lab.conf": 'pc1[0]= "A"\n'},
    "conf-crlf": {"lab.conf": 'pc1[0]="A"\r\npc2[0]="A"\r\n'},
    "conf-no-final-newline": {"lab.conf": 'pc1[0]="A"\npc2[0]="A"'},
    "conf-blank-lines": {"lab.conf": '\n\n   \npc1[0]="A"\n\n'},
    "conf-unicode-spaces": {"lab.conf": '\x1c pc1[0]="A"　\n'},
    "conf-comment": {"lab.conf": '# a comment\npc1[0]="A"\n'},
    "conf-indented-comment": {"lab.conf": '  # an indented comment\npc1[0]="A"\n'},
    "conf-tab-indented-comment": {"lab.conf": '\t# tab\npc1[0]="A"\n'},
    "conf-garbage-line": {"lab.conf": 'pc1[0]="A"\nthis is not an assignment\n'},
    # -- device names
    "name-30-chars": {"lab.conf": 'a' * 30 + '[0]="A"\n'},
    "name-31-chars": {"lab.conf": 'a' * 31 + '[0]="A"\n'},
    "name-uppercase": {"lab.conf": 'PC1[0]="A"\n'},
    "name-digits-underscore": {"lab.conf": '1_r[0]="A"\n_x[0]="A"\n'},
    "name-reserved-shared": {"lab.conf": 'shared[0]="A"\n'},
    "name-reserved-test": {"lab.conf": '_test[0]="A"\n'},
    "name-dash": {"lab.conf": 'pc-1[0]="A"\n'},
    "name-unicode": {"lab.conf": 'pcè[0]="A"\n'},
    # -- interfaces
    "iface-not-sequential": {"lab.conf": 'pc1[0]="A"\npc1[2]="B"\n'},
    "iface-missing-zero": {"lab.conf": 'pc1[1]="A"\n'},
    "iface-repeated": {"lab.conf": 'pc1[0]="A"\npc1[0]="B"\n'},
    "iface-same-cd-twice": {"lab.conf": 'pc1[0]="A"\npc1[1]="A"\n'},
    "iface-out-of-order": {"lab.conf": 'pc1[1]="B"\npc1[0]="A"\n'},
    "iface-leading-zeros": {"lab.conf": 'pc1[000]="A"\npc1[01]="B"\n'},
    "iface-underscore-number": {"lab.conf": 'pc1[0]="A"\npc1[1_0]="B"\n'},
    "iface-underscore-one": {"lab.conf": 'pc1[0_0]="A"\npc1[0_1]="B"\n'},
    "iface-arabic-digit": {"lab.conf": 'pc1[0]="A"\npc1[١]="B"\n'},
    "iface-devanagari-digit": {"lab.conf": 'pc1[०]="A"\n'},
    "iface-superscript-two": {"lab.conf": 'pc1[0]="A"\npc1[²]="B"\n'},
    "iface-huge-number": {"lab.conf": 'pc1[0]="A"\npc1[99999999999999999999999]="B"\n'},
    "iface-many": {"lab.conf": "".join(f'pc1[{i}]="C{i}"\n' for i in range(12))},
    # -- collision domains
    "cd-with-mac": {"lab.conf": 'pc1[0]="A/02:42:ac:11:00:02"\npc2[0]="A"\n'},
    "cd-mac-uppercase": {"lab.conf": 'pc1[0]="A/02:42:AC:11:00:FF"\n'},
    "cd-mac-invalid": {"lab.conf": 'pc1[0]="A/02:42:ac:11:00"\n'},
    "cd-mac-dashes": {"lab.conf": 'pc1[0]="A/02-42-ac-11-00-02"\n'},
    "cd-slash-only": {"lab.conf": 'pc1[0]="A/"\n'},
    "cd-leading-slash": {"lab.conf": 'pc1[0]="/A"\n'},
    "cd-double-slash": {"lab.conf": 'pc1[0]="A//02:42:ac:11:00:02"\n'},
    "cd-three-parts": {"lab.conf": 'pc1[0]="A/02:42:ac:11:00:02/x"\n'},
    "cd-dot": {"lab.conf": 'pc1[0]="A.B"\n'},
    "cd-dash": {"lab.conf": 'pc1[0]="A-B"\n'},
    "cd-space": {"lab.conf": 'pc1[0]="A B"\n'},
    "cd-unicode": {"lab.conf": 'pc1[0]="città"\npc2[0]="città"\n'},
    "cd-combining-mark": {"lab.conf": 'pc1[0]="é"\n'},
    "cd-digits": {"lab.conf": 'pc1[0]="100"\npc2[0]="100"\n'},
    "cd-many-members": {"lab.conf": "".join(f'pc{i}[0]="A"\n' for i in range(20))},
    # -- options
    "opt-all-plain": {"lab.conf": 'pc1[0]="A"\npc1[image]="kathara/frr"\npc1[mem]="256m"\npc1[cpus]="0.5"\npc1[shell]="/bin/sh"\npc1[num_terms]="2"\npc1[ipv6]="true"\npc1[entrypoint]="x"\npc1[args]="y"\npc1[foo]="bar"\n'},
    "opt-repeated": {"lab.conf": 'pc1[0]="A"\npc1[image]="a"\npc1[image]="b"\npc1[image]="b"\n'},
    "opt-exec-many": {"lab.conf": 'pc1[0]="A"\npc1[exec]="echo 1"\npc1[exec]="echo 2"\n'},
    "opt-bridged-true": {"lab.conf": 'pc1[0]="A"\npc1[bridged]="True"\n'},
    "opt-bridged-yes-no": {"lab.conf": 'pc1[0]="A"\npc1[bridged]="yes"\npc1[bridged]="off"\npc1[privileged]="1"\n'},
    "opt-bridged-invalid": {"lab.conf": 'pc1[0]="A"\npc1[bridged]="maybe"\n'},
    "opt-sysctl": {"lab.conf": 'pc1[0]="A"\npc1[sysctl]="net.ipv4.ip_forward=0"\npc1[sysctl]="net.ipv6.conf.all.forwarding=1"\npc1[sysctl]="net.core.somaxconn=  42 "\npc1[sysctl]="net.ipv4.tcp_congestion_control=bbr"\n'},
    "opt-sysctl-negative": {"lab.conf": 'pc1[0]="A"\npc1[sysctl]="net.ipv4.x=-5"\n'},
    "opt-sysctl-double-minus": {"lab.conf": 'pc1[0]="A"\npc1[sysctl]="net.ipv4.x=--5"\n'},
    "opt-sysctl-vulgar-half": {"lab.conf": 'pc1[0]="A"\npc1[sysctl]="net.ipv4.x=½"\n'},
    "opt-sysctl-arabic": {"lab.conf": 'pc1[0]="A"\npc1[sysctl]="net.ipv4.x=٣"\n'},
    "opt-sysctl-repeated": {"lab.conf": 'pc1[0]="A"\npc1[sysctl]="net.ipv4.x=0"\npc1[sysctl]="net.ipv4.x=1"\n'},
    "opt-sysctl-not-net": {"lab.conf": 'pc1[0]="A"\npc1[sysctl]="kernel.x=1"\n'},
    "opt-sysctl-one-segment": {"lab.conf": 'pc1[0]="A"\npc1[sysctl]="net.x=1"\n'},
    "opt-sysctl-two-equals": {"lab.conf": 'pc1[0]="A"\npc1[sysctl]="net.a.b=1=2"\n'},
    "opt-sysctl-dash-segment": {"lab.conf": 'pc1[0]="A"\npc1[sysctl]="net.ipv4.conf.eth-0.rp_filter=0"\n'},
    "opt-env": {"lab.conf": 'pc1[0]="A"\npc1[env]="A=1"\npc1[env]="B= two words "\npc1[env]="C=x=y"\n'},
    "opt-env-invalid": {"lab.conf": 'pc1[0]="A"\npc1[env]="NOEQUALS"\n'},
    "opt-env-bad-key": {"lab.conf": 'pc1[0]="A"\npc1[env]="A-B=1"\n'},
    "opt-ulimit": {"lab.conf": 'pc1[0]="A"\npc1[ulimit]="memlock=-1:-1"\npc1[ulimit]="nofile=1024:2048"\npc1[ulimit]="nproc=5000:100"\npc1[ulimit]="core=7"\npc1[ulimit]="stack=8:-1"\n'},
    "opt-ulimit-below-minus-one": {"lab.conf": 'pc1[0]="A"\npc1[ulimit]="nofile=-2"\n'},
    "opt-ulimit-soft-unlimited": {"lab.conf": 'pc1[0]="A"\npc1[ulimit]="nofile=-1:5"\n'},
    "opt-ulimit-invalid": {"lab.conf": 'pc1[0]="A"\npc1[ulimit]="nofile=x"\n'},
    "opt-port": {"lab.conf": 'pc1[0]="A"\npc1[bridged]="true"\npc1[port]="8080:80/tcp"\npc1[port]="53/UDP"\npc1[port]="2000:500/udp"\npc1[port]="30:1"\npc1[port]="3000:2"\n'},
    "opt-port-bad-protocol": {"lab.conf": 'pc1[0]="A"\npc1[port]="80/icmp"\n'},
    "opt-port-not-number": {"lab.conf": 'pc1[0]="A"\npc1[port]="x:80"\n'},
    "opt-port-two-slashes": {"lab.conf": 'pc1[0]="A"\npc1[port]="1:2/tcp/x"\n'},
    "opt-port-two-colons": {"lab.conf": 'pc1[0]="A"\npc1[port]="1:2:3"\n'},
    "opt-volume": {"lab.conf": 'pc1[0]="A"\npc1[volume]="data|/data"\npc1[volume]="/abs/../x|/x|rw"\npc1[volume]="||a||/b||rx||"\n'},
    "opt-volume-bad-mode": {"lab.conf": 'pc1[0]="A"\npc1[volume]="a|/b|wx"\n'},
    "opt-volume-one-part": {"lab.conf": 'pc1[0]="A"\npc1[volume]="a"\n'},
    "opt-only-options": {"lab.conf": 'pc1[image]="kathara/base"\n'},
    # -- lab meta-data
    "meta-all": {"lab.conf": 'LAB_NAME="demo"\nLAB_DESCRIPTION="a demo"\nLAB_VERSION=1.0\nLAB_AUTHOR="A, B"\nLAB_EMAIL=a@b.c\nLAB_WEB=http://x/\npc1[0]="A"\n'},
    "meta-quotes-mixed": {"lab.conf": 'LAB_NAME=\'it"s\'\npc1[0]="A"\n'},
    "meta-equals-in-value": {"lab.conf": 'LAB_DESCRIPTION=a=b\npc1[0]="A"\n'},
    "meta-indented": {"lab.conf": '  LAB_NAME="x"\npc1[0]="A"\n'},
    "meta-unknown": {"lab.conf": 'LAB_COLOUR="red"\npc1[0]="A"\n'},
    "meta-empty": {"lab.conf": 'LAB_NAME=\npc1[0]="A"\n'},
    "meta-only": {"lab.conf": 'LAB_NAME="x"\n'},
    # -- files
    "file-missing": {},
    "file-missing-plain": {},
    "file-empty": {"lab.conf": ""},
    "file-empty-plain": {"lab.conf": ""},
    "file-only-comments": {"lab.conf": "# nothing\n"},
    "file-invalid-utf8": {"lab.conf": b'pc1[0]="A"\npc2[0]="\xff"\n'},
    "file-truncated-utf8": {"lab.conf": b'pc1[0]="A"\n\xe2\x82'},
    "file-lab-conf-is-a-folder": {"lab.conf/": None},
    # -- lab.dep
    "dep-order": {"lab.conf": 'r1[0]="A"\nr2[0]="A"\npc[0]="A"\n', "lab.dep": "pc: r1 r2\nr2: r1\n"},
    "dep-chain": {"lab.conf": 'a[0]="A"\nb[0]="A"\nc[0]="A"\nd[0]="A"\n', "lab.dep": "c: b\nb: a\nd: a\n"},
    "dep-no-space": {"lab.conf": OK2, "lab.dep": "pc2:pc1\n"},
    "dep-tab": {"lab.conf": OK2, "lab.dep": "pc2:\tpc1\n"},
    "dep-two-spaces": {"lab.conf": OK2, "lab.dep": "pc2:  pc1\n"},
    "dep-loop": {"lab.conf": OK2, "lab.dep": "pc1: pc2\npc2: pc1\n"},
    "dep-self": {"lab.conf": OK2, "lab.dep": "pc1: pc1\n"},
    "dep-unknown-device": {"lab.conf": OK2, "lab.dep": "pc2: zz\n"},
    "dep-empty": {"lab.conf": OK2, "lab.dep": ""},
    "dep-comments-only": {"lab.conf": OK2, "lab.dep": "# nothing\n"},
    "dep-syntax": {"lab.conf": OK2, "lab.dep": "pc2 -> pc1\n"},
    "dep-repeated-key": {"lab.conf": 'a[0]="A"\nb[0]="A"\nc[0]="A"\n', "lab.dep": "c: a\nc: b\n"},
    # -- lab.links
    "links-types": {"lab.conf": 'a[0]="A"\nb[0]="A"\na[1]="B"\nc[0]="B"\nd[0]="C"\nb[1]="C"\n', "lab.links": 'A[type]="p2p"\nB[type]="hub"\nC[type]="bridge"\nC[ageing_time]="300"\nC[group_fwd_mask]="0x4000"\n'},
    "links-p2p-three": {"lab.conf": 'a[0]="A"\nb[0]="A"\nc[0]="A"\n', "lab.links": 'A[type]="p2p"\n'},
    "links-p2p-one": {"lab.conf": 'a[0]="A"\n', "lab.links": 'A[type]="p2p"\n'},
    "links-ageing-on-hub": {"lab.conf": OK2, "lab.links": 'A[type]="hub"\nA[ageing_time]="0"\n'},
    "links-ageing-no-type": {"lab.conf": OK2, "lab.links": 'A[ageing_time]="0"\n'},
    "links-ageing-invalid": {"lab.conf": OK2, "lab.links": 'A[type]="bridge"\nA[ageing_time]="-1"\n'},
    "links-ageing-hex": {"lab.conf": OK2, "lab.links": 'A[type]="bridge"\nA[ageing_time]="0x10"\n'},
    "links-ageing-too-big": {"lab.conf": OK2, "lab.links": 'A[type]="bridge"\nA[ageing_time]="4294967296"\n'},
    "links-fwd-mask-low-bits": {"lab.conf": OK2, "lab.links": 'A[type]="bridge"\nA[group_fwd_mask]="4"\n'},
    "links-bad-type": {"lab.conf": OK2, "lab.links": 'A[type]="switch"\n'},
    "links-bad-arg": {"lab.conf": OK2, "lab.links": 'A[mtu]="1500"\n'},
    "links-unknown-cd": {"lab.conf": OK2, "lab.links": 'Z[type]="hub"\n'},
    "links-type-changed": {"lab.conf": OK2, "lab.links": 'A[type]="hub"\nA[type]="bridge"\nA[type]="bridge"\n'},
    "links-external": {"lab.conf": OK2, "lab.links": 'A[external]="enp9s0"\nA[external]="enp9s0.20"\n'},
    "links-external-bad-vlan": {"lab.conf": OK2, "lab.links": 'A[external]="enp9s0.5000"\n'},
    "links-external-bad-name": {"lab.conf": OK2, "lab.links": 'A[external]="en-p9s0"\n'},
    "links-p2p-external": {"lab.conf": OK2, "lab.links": 'A[type]="p2p"\nA[external]="eth9"\n'},
    "links-syntax": {"lab.conf": OK2, "lab.links": 'A type hub\n'},
    "links-empty": {"lab.conf": OK2, "lab.links": ""},
    "links-unicode-name": {"lab.conf": 'pc1[0]="città"\n', "lab.links": 'città[type]="hub"\n'},
    # -- lab.ext
    "ext": {"lab.conf": OK2, "lab.ext": "A enp9s0\nA\tenp9s0.20\n"},
    "ext-bad-vlan": {"lab.conf": OK2, "lab.ext": "A enp9s0.0\n"},
    "ext-syntax": {"lab.conf": OK2, "lab.ext": "A\n"},
    "ext-empty": {"lab.conf": OK2, "lab.ext": ""},
    "ext-unknown-cd": {"lab.conf": OK2, "lab.ext": "Z enp9s0\n"},
    "ext-and-links": {"lab.conf": OK2, "lab.ext": "A enp9s0\n", "lab.links": 'A[external]="eth1"\n'},
    # -- folders (lstart -F)
    "folders": {"pc1/": None, "pc2/": None, ".hidden/": None, "shared/": None, "readme.txt": "x"},
    "folders-bad-name": {"PC1/": None},
}

# the folder cases are read with --force-lab
FORCE_LAB = {"folders", "folders-bad-name", "file-missing", "file-empty"}


def write(out):
    for name, files in CASES.items():
        d = os.path.join(out, name)
        os.makedirs(d, exist_ok=True)
        for f, content in files.items():
            p = os.path.join(d, f)
            if f.endswith("/"):
                os.makedirs(p, exist_ok=True)
            else:
                with open(p, "wb") as fh:
                    fh.write(content if isinstance(content, bytes) else content.encode("utf-8"))


if __name__ == "__main__":
    write(sys.argv[1])
    for n in CASES:
        print(n + ("\t--force-lab" if n in FORCE_LAB else ""))
