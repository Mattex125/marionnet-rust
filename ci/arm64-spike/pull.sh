#!/bin/bash
# pull.sh — the container images, by the digests of kathara.lock; and what Podman is here
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -u
echo "session: $(cat /proc/self/cgroup); XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-none}"
get() { for i in 1 2 3 4; do podman pull -q "docker.io/kathara/$1@$2" >/dev/null && podman tag "docker.io/kathara/$1@$2" "docker.io/kathara/$1:$3" && return; sleep $((i * 5)); done; echo "cannot pull $1" >&2; return 1; }
get frr sha256:b645f8e7d77ffdb8e1cdf5f642adf758b4bfb42c543545ec9cf5df00add5ea84 9 & a=$!
get quagga sha256:280919e451f68633ef51f05527bc035ed9404650e374c670ccec695afbc612b9 latest & b=$!
get base sha256:8a2e70ac8f51bb283b8549fd686f65f9a1ef4487fe2c81849cb74d301e61970b latest & c=$!
wait $a && wait $b && wait $c || exit 1
podman info --format 'podman {{.Version.Version}}, rootless {{.Host.Security.Rootless}}, cgroup {{.Host.CgroupsVersion}} ({{.Host.CgroupManager}}), controllers {{.Host.CgroupControllers}}, runtime {{.Host.OCIRuntime.Name}}, storage {{.Store.GraphDriverName}} {{index .Store.GraphStatus "Native Overlay Diff"}}'
podman images --format '{{.Repository}}:{{.Tag}} {{.Size}}'
podman image inspect --format '{{.Architecture}}' docker.io/kathara/frr:9
echo "architecture seen inside: $(podman run --rm --network none docker.io/kathara/frr:9 uname -m)"
# binaries linked for 64 KB pages run on any page size (Asahi Linux uses 16 KB)
podman run --rm --network none docker.io/kathara/frr:9 python3 -c '
import struct
for f in ("/bin/bash", "/usr/lib/frr/ospfd", "/usr/bin/python3"):
    d = open(f, "rb").read(4096); off, = struct.unpack_from("<Q", d, 32); size, n = struct.unpack_from("<HH", d, 54)
    print(f, "aligned to", max(struct.unpack_from("<Q", d, off + i * size + 48)[0] for i in range(n) if struct.unpack_from("<I", d, off + i * size)[0] == 1) // 1024, "KB")'
