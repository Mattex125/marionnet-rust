#!/bin/bash
# install.sh [--force] [PREFIX] — install the built Rust Marionnet (cargo build --release first).
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
#
# PREFIX defaults to /usr/local; DESTDIR is honoured (packaging). What goes where:
#   bin/marionnet                    the GUI (also --headless, also the console port helper)
#   bin/marionnet-rs                 the headless server, without GTK
#   bin/marionnet_uml_port_helper    the console helper of the UML guests (beside the others)
#   bin/marionnet_telnet.sh          the Quagga terminals of the routers
#   bin/marionnet-*.sh               the original Marionnet's privileged gates (host/gates,
#                                    unmodified); an older copy of ours is replaced
#   bin/bashbricks.sh                the library the gates of the bridges read, which look for
#                                    it beside them (not a command, not executable)
#   lib/marionnet-rs/marionnet-container   runs a machine that is a container (Podman); not a
#                                    command: marionnet starts it
#   /etc/apparmor.d/marionnet-container    its AppArmor profile, where AppArmor is in force
#                                    (Ubuntu, Debian)
#   share/applications, share/icons, share/mime   the desktop integration
#   share/doc/marionnet-rs           LICENSE, NOTICE, the provenance and digests of the gates
# An original Marionnet already in PREFIX (its marionnet.native, or gates that are not ours)
# stops the installation: a mixture of the two would run the original's gates, which this
# port was not validated against, and the original would be half overwritten. Remove it, or
# choose another PREFIX, or give --force to replace it.
# Run as root (or under fakeroot for a package): the gates must be root-owned all the way up,
# or marionnet-sudoers.sh refuses to grant them. The rest of a working host is in the
# distribution's packages (VDE, xterm, Graphviz...): `marionnet doctor` names what is missing,
# and `marionnet images fetch` installs the guest images.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
force=no
if [[ ${1:-} == --force ]]; then force=yes; shift; fi
prefix=${1:-/usr/local}
root="${DESTDIR:-}$prefix"
bin=${BIN_DIR:-$here/target/release}
for b in marionnet marionnet-rs marionnet_uml_port_helper marionnet-container; do
  [[ -x $bin/$b ]] || { echo "install.sh: $bin/$b is missing: cargo build --release" >&2; exit 1; }
done

# what is already there: ours (any version: host/gates.sha256 lists their digests), or not
foreign=()
[[ -e $root/bin/marionnet.native ]] && foreign+=("$root/bin/marionnet.native")
for g in "$here"/host/gates/*.sh; do
  dest="$root/bin/$(basename "$g")"
  if [[ -e $dest ]] && ! cmp -s "$g" "$dest"; then
    sum=$(sha256sum "$dest" | cut -d' ' -f1)
    grep -q "^$sum " "$here/host/gates.sha256" || foreign+=("$dest")
  fi
done
if (( ${#foreign[@]} > 0 )) && [[ $force == no ]]; then
  {
    echo "install.sh: an original Marionnet is installed in $prefix:"
    printf '    %s\n' "${foreign[@]}"
    echo "Remove it, or install in another prefix (install.sh /opt/marionnet-rs), or give"
    echo "--force to replace it (its programs and gates are overwritten by this port's)."
  } >&2
  exit 1
fi

install -d "$root/bin" "$root/share/applications" "$root/share/mime/packages" \
  "$root/share/doc/marionnet-rs"
install -m 0755 "$bin/marionnet" "$bin/marionnet-rs" "$bin/marionnet_uml_port_helper" \
  "$here/scripts/marionnet_telnet.sh" "$root/bin/"
install -Dm 0755 "$bin/marionnet-container" "$root/lib/marionnet-rs/marionnet-container"
# the profile names the program by its path: the two usual ones, or this one
profile="${DESTDIR:-}/etc/apparmor.d/marionnet-container"
if [[ -n ${DESTDIR:-} || -w /etc/apparmor.d ]]; then
  install -d "$(dirname "$profile")"
  case $prefix in
    /usr|/usr/local) cat "$here/data/apparmor/marionnet-container" ;;
    *) sed "s|^\(profile marionnet-container \)[^ ]*|\1\"$prefix/lib/marionnet-rs/marionnet-container\"|" \
         "$here/data/apparmor/marionnet-container" ;;
  esac > "$profile"
  chmod 0644 "$profile"
elif [[ -d /etc/apparmor.d ]]; then
  echo "install.sh: without root, the AppArmor profile of the container machines is not" \
    "installed (marionnet doctor says what it changes)" >&2
fi
# the menu starts this marionnet, whatever else is earlier in the PATH
program="$prefix/bin/marionnet"
[[ $program == *\ * ]] && program="\"$program\""
sed "s|^Exec=marionnet |Exec=$program |" "$here/data/org.marionnet.Marionnet.desktop" \
  > "$root/share/applications/org.marionnet.Marionnet.desktop"
chmod 0644 "$root/share/applications/org.marionnet.Marionnet.desktop"
# the icon: PNG at fixed sizes, the scalable SVG, and the symbolic one of the panels
for icon in "$here"/data/icons/hicolor/*/apps/org.marionnet.Marionnet*.{png,svg}; do
  [[ -e $icon ]] || continue
  size=$(basename "$(dirname "$(dirname "$icon")")")
  install -Dm 0644 "$icon" "$root/share/icons/hicolor/$size/apps/$(basename "$icon")"
done
install -m 0644 "$here/data/org.marionnet.Marionnet.xml" "$root/share/mime/packages/"
install -m 0644 "$here/LICENSE" "$here/NOTICE" "$root/share/doc/marionnet-rs/"
install -m 0644 "$here/host/README.md" "$root/share/doc/marionnet-rs/README.host.md"
install -m 0644 "$here/host/gates.sha256" "$root/share/doc/marionnet-rs/gates.sha256"
for g in "$here"/host/gates/*.sh; do
  install -m "$([[ -x $g ]] && echo 0755 || echo 0644)" "$g" "$root/bin/$(basename "$g")"
done
if [[ -z ${DESTDIR:-} ]]; then
  command -v update-mime-database >/dev/null && update-mime-database "$prefix/share/mime" || true
  command -v gtk4-update-icon-cache >/dev/null && \
    gtk4-update-icon-cache -q -t "$prefix/share/icons/hicolor" || true
  command -v update-desktop-database >/dev/null && \
    update-desktop-database -q "$prefix/share/applications" || true
  if [[ -w $profile ]] && aa-enabled --quiet 2>/dev/null; then
    apparmor_parser -r "$profile" || echo "install.sh: the AppArmor profile was not loaded" >&2
  fi
fi
echo "installed in $root"
