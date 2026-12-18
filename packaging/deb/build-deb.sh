#!/bin/bash
# build-deb.sh VERSION [OUTDIR] — the .deb of marionnet-rs, from a release build.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
#
# Run on the OLDEST supported Debian-family release (Ubuntu 24.04): the package then installs
# on it and on every newer one (Ubuntu 26.04, Debian 13), because the libraries are only
# required at the versions found where it was built. The binaries come from
# `cargo build --release` (or $BIN_DIR); the layout is scripts/install.sh's, under /usr.
# The library dependencies are computed by dpkg-shlibdeps; the programs Marionnet runs are
# listed below by hand.
set -euo pipefail
version=${1:?usage: build-deb.sh VERSION [OUTDIR]}
version=${version#v}
here=$(cd "$(dirname "$0")/../.." && pwd)
out=${2:-$here/dist}
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

DESTDIR="$stage/root" "$here/scripts/install.sh" /usr >/dev/null

# what Debian policy asks of every package's documentation: the copyright file (machine
# readable, the full license in the system's common-licenses) and a Debian changelog
doc="$stage/root/usr/share/doc/marionnet-rs"
cat > "$doc/copyright" <<'COPYRIGHT'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: marionnet-rs
Source: https://github.com/Mattex125/marionnet-rust

Files: *
Copyright: 2026 marionnet-rs contributors
License: GPL-2+

Files: usr/bin/marionnet-*.sh
Copyright: 2007-2026 Jean-Vincent Loddo
           2007-2013 Luca Saiu
           2023-2026 Université Sorbonne Paris Nord
License: GPL-2+
Comment: the original Marionnet's privileged helpers, unmodified; their provenance and
 digests are in README.host.md and gates.sha256. marionnet-rs as a whole is a rewrite of
 Marionnet (https://www.marionnet.org): see NOTICE.

License: GPL-2+
 This program is free software; you can redistribute it and/or modify it under the
 terms of the GNU General Public License as published by the Free Software Foundation;
 either version 2 of the License, or (at your option) any later version.
 .
 On Debian systems, the complete text of the GNU General Public License version 2 can
 be found in /usr/share/common-licenses/GPL-2.
COPYRIGHT
printf 'marionnet-rs (%s) unstable; urgency=medium\n\n  * Release %s: see https://github.com/Mattex125/marionnet-rust/releases/tag/v%s\n\n -- marionnet-rs contributors <marionnet-rs@users.noreply.github.com>  %s\n' \
  "$version" "$version" "$version" "$(date -R -u -d "@${SOURCE_DATE_EPOCH:-$(date +%s)}")" \
  | gzip -9n > "$doc/changelog.Debian.gz"

# the shared libraries the executables need, at the versions of this build host
mkdir -p "$stage/shlibs/debian"
printf 'Source: marionnet-rs\n\nPackage: marionnet-rs\nArchitecture: amd64\n' \
  > "$stage/shlibs/debian/control"
libs=$(cd "$stage/shlibs" && dpkg-shlibdeps -O \
  "$stage/root/usr/bin/marionnet" "$stage/root/usr/bin/marionnet-rs" 2>/dev/null \
  | sed -n 's/^shlibs:Depends=//p')
[[ -n $libs ]] || { echo "build-deb.sh: dpkg-shlibdeps found no library" >&2; exit 1; }

# what Marionnet runs, by package (marionnet doctor checks the same list)
# libc6-i386 is a dependency, not a recommendation: the routers' kernel (and wheezy's) is a
# 32-bit program, and apt leaves a recommendation out when it would have to upgrade an
# installed package for it (seen on Ubuntu 26.04: libc6-i386 2.43-2ubuntu2.8 wants libc6
# of the same version, the system had 2.43-2ubuntu2.7, and the routers could not start)
runs="vde2, xterm, graphviz, telnet | inetutils-telnet, iproute2, sudo, bash, curl, ca-certificates, xz-utils, libc6-i386, tar, gzip, unzip"
size=$(du -sk "$stage/root" | cut -f1)
mkdir -p "$stage/root/DEBIAN"
cat > "$stage/root/DEBIAN/control" <<CONTROL
Package: marionnet-rs
Version: $version
Architecture: amd64
Maintainer: marionnet-rs contributors <marionnet-rs@users.noreply.github.com>
Installed-Size: $size
Depends: $libs, $runs
Recommends: dnsmasq-base, iptables
Provides: marionnet
Conflicts: marionnet
Replaces: marionnet
Section: net
Priority: optional
Homepage: https://github.com/Mattex125/marionnet-rust
Description: virtual network laboratory (Rust port of Marionnet)
 Marionnet lets you build networks of Linux machines, routers, switches,
 hubs and cables on a canvas, then run them: every machine is a real
 User-Mode Linux guest, every cable a VDE link with programmable defects.
 .
 This package is the Rust port: the graphical application, the headless
 server with its control socket, and the privileged helpers of the original
 Marionnet (inert until "marionnet-sudoers.sh install" grants them). The
 guest images are downloaded with "marionnet images fetch";
 "marionnet doctor" checks the rest of the host.
CONTROL
# removed (not upgraded): the sudoers rules granting the gates go with them, but only when
# every gate they name is one of ours in /usr/bin (an original Marionnet in /usr/local writes
# the same files for its own gates: those rules stay)
cat > "$stage/root/DEBIAN/prerm" <<'PRERM'
#!/bin/sh
set -e
if [ "$1" = remove ] && [ -x /usr/bin/marionnet-sudoers.sh ] \
   && ls /etc/sudoers.d/marionnet* >/dev/null 2>&1; then
  gates=$(grep -ho '[^ ,:=]*/marionnet-[a-z-]*\.sh' /etc/sudoers.d/marionnet* 2>/dev/null | sort -u)
  if [ -n "$gates" ] && ! echo "$gates" | grep -qv '^/usr/bin/'; then
    /usr/bin/marionnet-sudoers.sh uninstall || true
  else
    echo "marionnet-rs: /etc/sudoers.d/marionnet* names another Marionnet's helpers: left in place"
  fi
fi
PRERM
cat > "$stage/root/DEBIAN/postinst" <<'POSTINST'
#!/bin/sh
set -e
if [ "$1" = configure ]; then
  m=marionnet
  for d in /usr/local/bin /usr/local/sbin; do
    if [ -e "$d/marionnet" ] || [ -L "$d/marionnet" ]; then
      m=/usr/bin/marionnet
      echo "Note: $d/marionnet (another Marionnet, the original?) comes first in the PATH:"
      echo "  typed in a terminal, 'marionnet' starts that one. To make it start marionnet-rs,"
      echo "  rename it (it stays usable):  sudo mv $d/marionnet $d/marionnet-original"
      echo "  or start this one as /usr/bin/marionnet."
    fi
  done
  if [ -z "$2" ]; then
    echo "marionnet-rs is now the 'marionnet' command (in place of an original Marionnet's)."
    echo "Marionnet: the guest images come apart. Open Marionnet, or run"
    echo "  $m images fetch     (for you)  or  sudo $m images fetch --system"
    echo "then '$m doctor' to check the rest."
  fi
fi
POSTINST
chmod 0755 "$stage/root/DEBIAN/prerm" "$stage/root/DEBIAN/postinst"
mkdir -p "$out"
deb="$out/marionnet-rs_${version}_amd64.deb"
dpkg-deb --root-owner-group -Zxz --build "$stage/root" "$deb" >/dev/null
echo "$deb"
