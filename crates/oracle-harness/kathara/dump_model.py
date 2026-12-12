#!/usr/bin/env python3
# dump_model.py LAB_DIR [--force-lab] — the oracle of the K1 cases: Kathará's own parsers
# (the `kathara` package, pinned in crates/oracle-harness/kathara.lock) read a lab exactly as
# `kathara lstart` does, and the result is printed as the canonical JSON that the Rust parser
# of marionnet-rs (marionnet_core::kathara) must reproduce byte for byte.
#
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
#
# What is read, in lstart's order (src/Kathara/cli/command/LstartCommand.py, 3.9.0):
#   lab.conf (LabParser; without it an IOError, or with --force-lab the folders: FolderParser),
#   lab.dep (DepParser, then Lab.apply_dependencies), an empty lab (EmptyLabError),
#   lab.links (LinksParser, then Lab.assign_link_meta without `external`),
#   lab.ext (ExtParser), the clash of the two, and the external links attached.
# Left out on purpose: lstart's platform and root checks for external links (they concern
# the host, not the lab) and everything that starts containers.
#
# Output: {"ok": true, "lab": ..., "devices": [...], "collision_domains": [...],
#          "dependencies": [...] | null, "warnings": [...]}
#      or {"ok": false, "error": {"class": ..., "message": ...}, "warnings": [...]}
import json
import logging
import sys


class Collect(logging.Handler):
    def __init__(self):
        super().__init__(level=logging.WARNING)
        self.messages = []

    def emit(self, record):
        self.messages.append(record.getMessage())


def plain(v):
    """Kathará's meta values as JSON: enums by value, tuple keys joined with `|`."""
    if hasattr(v, "value") and type(v).__module__.startswith("Kathara"):
        return v.value
    if isinstance(v, dict):
        return {("|".join(map(str, k)) if isinstance(k, tuple) else str(k)): plain(x)
                for k, x in sorted(v.items(), key=lambda kv: str(kv[0]))}
    if isinstance(v, (list, tuple)):
        return [plain(x) for x in v]
    if isinstance(v, (str, int, float, bool)) or v is None:
        return v
    # ExternalLink and the like
    return {k: plain(x) for k, x in sorted(vars(v).items())} if hasattr(v, "__dict__") else str(v)


def external(e):
    return {"interface": e.interface, "vlan": e.vlan}


def load(path, force_lab):
    from Kathara.parser.netkit.DepParser import DepParser
    from Kathara.parser.netkit.ExtParser import ExtParser
    from Kathara.parser.netkit.FolderParser import FolderParser
    from Kathara.parser.netkit.LabParser import LabParser
    from Kathara.parser.netkit.LinksParser import LinksParser
    from Kathara.exceptions import EmptyLabError

    try:
        lab = LabParser.parse(path)
    except IOError:
        if not force_lab:
            raise
        lab = FolderParser.parse(path)
    dependencies = DepParser.parse(path)
    if dependencies:
        lab.apply_dependencies(dependencies)
    if len(lab.machines) <= 0:
        raise EmptyLabError()
    link_metas = {}
    try:
        link_metas = LinksParser.parse(path)
    except FileNotFoundError:
        pass
    if link_metas:
        lab.assign_link_meta({x: {k: val for k, val in v.items() if k != 'external'}
                              for x, v in link_metas.items()})
    ext_links = {}
    try:
        ext_links = ExtParser.parse(path) or {}
        logging.warning("`lab.ext` is deprecated and will be removed in future versions. "
                        "Migrate to `lab.links`.")
    except FileNotFoundError:
        pass
    link_ext = {x: v['external'] for x, v in link_metas.items() if 'external' in v}
    duplicated = link_ext.keys() & ext_links.keys()
    if duplicated:
        raise ValueError(
            f"Collision domains {', '.join(map(lambda x: f'`{x}`', sorted(duplicated)))} "
            f"are defined in both `lab.links` and `lab.ext`.")
    externals = {**ext_links, **link_ext}
    if externals:
        lab.attach_external_links(externals)
    return lab, dependencies


def main():
    path = sys.argv[1]
    force_lab = "--force-lab" in sys.argv[2:]
    handler = Collect()
    root = logging.getLogger()
    root.handlers = [handler]
    root.setLevel(logging.WARNING)
    out = {}
    try:
        lab, dependencies = load(path, force_lab)
        out["ok"] = True
        out["lab"] = {k: getattr(lab, k) for k in
                      ("name", "description", "version", "author", "email", "web")}
        out["devices"] = [{
            "name": m.name,
            "interfaces": [{"num": n, "cd": i.link.name, "mac": i.mac_address}
                           for n, i in m.interfaces.items()],
            "meta": plain(m.meta),
        } for m in lab.machines.values()]
        out["collision_domains"] = [{
            "name": l.name,
            "members": list(l.machines.keys()),
            "type": plain(l.meta.get("type")),
            "external": [external(e) for e in l.meta.get("external", [])],
            "meta": plain({k: v for k, v in l.meta.items() if k not in ("type", "external")}),
        } for l in lab.links.values()]
        out["dependencies"] = dependencies
    except BaseException as e:  # noqa: BLE001 -- the error IS the observation
        if isinstance(e, (KeyboardInterrupt, SystemExit)):
            raise
        out = {"ok": False, "error": {"class": type(e).__name__, "message": str(e)}}
    out["warnings"] = handler.messages
    json.dump(out, sys.stdout, indent=2, ensure_ascii=False, sort_keys=False)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
