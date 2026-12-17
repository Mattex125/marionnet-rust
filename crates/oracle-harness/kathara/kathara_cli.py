#!/usr/bin/env python3
# kathara_cli.py ARGS... — Kathará's own command line (`python -m kathara ARGS...`), as the K3/K4
# cases run it. Unchanged, except in two ways.
# - It never asks Docker Hub whether an image has a newer version: the images are the ones
#   pinned by digest in kathara.lock (ci/pin-kathara.sh), and must stay so for the whole run.
#   Kathará's check would otherwise need the network at every lstart and, on a newer image,
#   ask a question on a closed stdin.
# - On a host whose kernel has no IPv6 at all (no /proc/sys/net/ipv6: some development
#   sandboxes), Docker refuses every container, because Kathará always sets net.ipv6.* sysctls
#   (to disable IPv6 when a device does not ask for it). On such a host only, those sysctls
#   are dropped before they reach Docker, and a line on stderr says so. The GitHub runners
#   have IPv6: nothing is changed there.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
import os
import runpy
import sys

from Kathara.manager.docker.DockerImage import DockerImage

DockerImage.check_for_updates = lambda self, image_name: None

if not os.path.isdir("/proc/sys/net/ipv6"):
    import docker.models.containers as containers
    from Kathara.manager.docker import DockerMachine as dm

    print("kathara_cli.py: this kernel has no IPv6; Kathará's net.ipv6 sysctls are dropped",
          file=sys.stderr)
    create = containers.ContainerCollection.create

    def create_without_ipv6(self, image, command=None, **kwargs):
        if kwargs.get("sysctls"):
            kwargs["sysctls"] = {k: v for k, v in kwargs["sysctls"].items()
                                 if not k.startswith("net.ipv6.")}
        return create(self, image, command, **kwargs)

    containers.ContainerCollection.create = create_without_ipv6
    driver_opt = dm.DockerMachine._create_driver_opt

    def driver_opt_without_ipv6(self, machine, interface, iface_sysctls):
        opts = driver_opt(self, machine, interface, iface_sysctls)
        key = "com.docker.network.endpoint.sysctls"
        if key in opts:
            opts[key] = ",".join(s for s in opts[key].split(",") if not s.startswith("net.ipv6."))
        return opts

    dm.DockerMachine._create_driver_opt = driver_opt_without_ipv6

sys.argv = ["kathara"] + sys.argv[1:]
runpy.run_module("kathara", run_name="__main__", alter_sys=True)
