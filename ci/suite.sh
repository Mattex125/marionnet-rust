#!/bin/bash
# ci/suite.sh BACKEND LEVELS [REPEAT] [-- MRN-SUITE OPTIONS] — the differential suite, as the
# CI runs it and as anyone can run it locally (scripts/compat-local.sh calls this).
#   BACKEND: oracle, rust or gui    LEVELS: L1,L2,L3,K1,K2,K3,K4,C (any)    REPEAT: rounds (default 1)
# Needs a release build (target/release, or BIN_DIR), and for each level what it uses:
# L1+: nothing but the build (cases that drive the original SKIP without it);
# L2/L3: the oracle and its gates (ci/setup-oracle.sh), L3: the images (ci/fetch-images.sh);
# K1, K2: Kathará (ci/fetch-kathara.sh, run here when missing); K2-03 also the oracle;
# K3, K4: Kathará's labs live, so Docker (its images and plugin pinned here, ci/pin-kathara.sh),
# and the images (K4: a CPU without AMX);
# with `-- --guests container` (L3, K3, K4, and C, which is about them): Podman and the images
# of `marionnet images fetch --containers`, fetched by the run user (ci/setup-containers.sh),
# in place of the oracle's images.
# As root (sessions run as the unprivileged user `mrn`). Reports in results/.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
backend=${1:?usage: ci/suite.sh BACKEND LEVELS [REPEAT] [-- OPTIONS]}
levels=${2:?usage: ci/suite.sh BACKEND LEVELS [REPEAT] [-- OPTIONS]}
repeat=${3:-1}
shift $(( $# >= 3 ? 3 : $# ))
[[ ${1:-} == -- ]] && shift
bin=${BIN_DIR:-$here/target/release}

# The run user reads the harness, its helpers and goldens: a copy where every account can,
# since a checkout under a home directory may not be
work=${MRN_WORK:-/opt/mrn-work}
rm -rf "$work" && mkdir -p "$work/bin" "$work/crates"
cp -a "$bin"/{mrn-suite,mrn-spy,mrn-fake-uml,marionnet-rs,marionnet,marionnet_uml_port_helper,marionnet-container} "$work/bin/" 2>/dev/null || true
cp -a "$here/crates/oracle-harness" "$work/crates/"
chmod -R a+rX "$work"

# the unprivileged user the sessions run as (ci/setup-oracle.sh makes it too)
id mrn >/dev/null 2>&1 || useradd -m -s /bin/bash mrn
if [[ $levels == *K* && -z ${MRN_KATHARA_PYTHON:-} ]]; then
  # in two steps: inside $(…) piped into eval a failing fetch would go unnoticed (set -e does
  # not see it), and every K case would then SKIP, green
  kvars=$(bash "$here/ci/fetch-kathara.sh")
  eval "$(sed 's/^/export /' <<<"$kvars")"
fi
if [[ $levels == *K* && -z ${MRN_KATHARA_PYTHON:-} ]]; then
  echo "ci/suite.sh: K levels asked for, but no Kathará (MRN_KATHARA_PYTHON)" >&2
  exit 1
fi
# the host settings L2 and L3 were recorded with (mrn-suite checks them)
if [[ $levels == *L2* || $levels == *L3* || $levels == *K3* || $levels == *K4* || $levels == *C* ]]; then
  chmod 0666 /dev/net/tun
  sysctl -q -w net.ipv4.ip_forward=1
fi
# Kathará's images and network plugin, as kathara.lock pins them (without Docker the live K
# cases SKIP, and there is nothing to pin)
if [[ $levels == *K3* || $levels == *K4* ]] && docker info >/dev/null 2>&1; then
  bash "$here/ci/pin-kathara.sh"
fi
export MRN_HARNESS_DIR="$work/crates/oracle-harness" MRN_HELPER_DIR="$work/bin"
# INSTALLED=yes: the port as a package installed it, not the build
if [[ ${INSTALLED:-} == yes ]]; then
  MARIONNET_RS_BIN=$(command -v marionnet-rs) MARIONNET_GUI_BIN=$(command -v marionnet)
else
  MARIONNET_RS_BIN="$work/bin/marionnet-rs" MARIONNET_GUI_BIN="$work/bin/marionnet"
fi
export MARIONNET_RS_BIN MARIONNET_GUI_BIN
if [[ -z ${MRN_IMAGES:-} && ! -d /opt/oracle/images/share/marionnet ]]; then
  # no images installed: the skeleton of their names and configuration files (enough for L1)
  "$here/crates/oracle-harness/fixtures/images-skeleton/make-skeleton.sh" "$work/images-skel" >/dev/null
  export MRN_IMAGES="$work/images-skel/share/marionnet"
fi
mkdir -p "$here/results"
exec "$work/bin/mrn-suite" check --backend "$backend" --level "$levels" --repeat "$repeat" \
  --out "$here/results" "$@"
