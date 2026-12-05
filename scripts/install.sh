#!/bin/bash
# install.sh [PREFIX] — install the built Rust Marionnet (cargo build --release first).
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
#
# PREFIX defaults to /usr/local; DESTDIR is honoured (packaging). What goes where:
#   bin/marionnet                    the GUI (also --headless, also the console port helper)
#   bin/marionnet-rs                 the headless server, without GTK
#   bin/marionnet_uml_port_helper    the console helper of the UML guests (beside the others)
#   bin/marionnet_telnet.sh          the Quagga terminals of the routers
#   bin/marionnet-*.sh               the original Marionnet's privileged gates (host/gates,
#                                    unmodified); a gate already installed and different (an
#                                    installation of the original Marionnet) is kept
#   share/applications, share/icons, share/mime   the desktop integration
#   share/doc/marionnet-rs           LICENSE, NOTICE, the provenance of the gates
# Run as root (or under fakeroot for a package): the gates must be root-owned all the way up,
# or marionnet-sudoers.sh refuses to grant them. The rest of a working host is in the
# distribution's packages (VDE, xterm, Graphviz...): `marionnet doctor` names what is missing,
# and `marionnet images fetch` installs the guest images.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
prefix=${1:-/usr/local}
root="${DESTDIR:-}$prefix"
bin=${BIN_DIR:-$here/target/release}
for b in marionnet marionnet-rs marionnet_uml_port_helper; do
  [[ -x $bin/$b ]] || { echo "install.sh: $bin/$b is missing: cargo build --release" >&2; exit 1; }
done
install -d "$root/bin" "$root/share/applications" "$root/share/mime/packages" \
  "$root/share/doc/marionnet-rs"
install -m 0755 "$bin/marionnet" "$bin/marionnet-rs" "$bin/marionnet_uml_port_helper" \
  "$here/scripts/marionnet_telnet.sh" "$root/bin/"
install -m 0644 "$here/data/org.marionnet.Marionnet.desktop" "$root/share/applications/"
for icon in "$here"/data/icons/hicolor/*/apps/org.marionnet.Marionnet.png; do
  size=$(basename "$(dirname "$(dirname "$icon")")")
  install -Dm 0644 "$icon" "$root/share/icons/hicolor/$size/apps/org.marionnet.Marionnet.png"
done
install -m 0644 "$here/data/org.marionnet.Marionnet.xml" "$root/share/mime/packages/"
install -m 0644 "$here/LICENSE" "$here/NOTICE" "$root/share/doc/marionnet-rs/"
install -m 0644 "$here/host/README.md" "$root/share/doc/marionnet-rs/README.host.md"
for g in "$here"/host/gates/*.sh; do
  dest="$root/bin/$(basename "$g")"
  if [[ -e $dest ]] && ! cmp -s "$g" "$dest"; then
    echo "install.sh: keeping the installed $(basename "$g") (another version of Marionnet's gates)" >&2
    continue
  fi
  install -m 0755 "$g" "$dest"
done
if [[ -z ${DESTDIR:-} ]]; then
  command -v update-mime-database >/dev/null && update-mime-database "$prefix/share/mime" || true
  command -v gtk4-update-icon-cache >/dev/null && \
    gtk4-update-icon-cache -q -t "$prefix/share/icons/hicolor" || true
  command -v update-desktop-database >/dev/null && \
    update-desktop-database -q "$prefix/share/applications" || true
fi
echo "installed in $root"
