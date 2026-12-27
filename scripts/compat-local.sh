#!/bin/bash
# scripts/compat-local.sh [--levels L1,L2,L3,K1,K2] [--backends oracle,rust,gui] [--repeat N]
#                         [--setup] [-- MRN-SUITE OPTIONS]
#
# The compatibility checks of the CI (.github/workflows/compat.yml), on this machine, to save
# GitHub's time: the same scripts (ci/), the same suite, the same report (results/).
#
#   --setup     first build and install the original Marionnet (ci/setup-oracle.sh, ~10 min
#               the first time) and fetch the guest images (ci/fetch-images.sh, ~1 GB)
#   --levels    default L1,L2,L3,K1,K2    --backends  default oracle,rust,gui
#               (K3,K4 on request: Kathará's labs live, about 4 minutes each; Docker)
#   --repeat    rounds of each (default 1; the CI plays L3 twice)
#
# Needs: Linux x86_64, root (sudo), /dev/net/tun, about 15 GB free; for L3-18, L3-22, L3-26 and
# K4 a CPU without AMX; for K1 to K4 Python 3.12+ (Kathará is installed in a venv under
# ~/.cache/marionnet-ci), and for K3 and K4 a Docker daemon.
# Without --setup, the cases that need the original or the images report SKIP with the reason.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
levels=L1,L2,L3,K1,K2
backends=oracle,rust,gui
repeat=1
setup=no
extra=()
while (($#)); do
  case $1 in
    --levels) levels=$2; shift ;;
    --backends) backends=$2; shift ;;
    --repeat) repeat=$2; shift ;;
    --setup) setup=yes ;;
    --) shift; extra=("$@"); break ;;
    -h|--help) sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "compat-local.sh: unknown option $1 (try --help)" >&2; exit 2 ;;
  esac
  shift
done
SUDO=""
((EUID == 0)) || SUDO=sudo

if [[ $setup == yes ]]; then
  $SUDO bash "$here/ci/setup-oracle.sh"
  $SUDO bash "$here/ci/fetch-images.sh"
fi
(cd "$here" && cargo build --release)

# Kathará is prepared as the invoking user (its cache lives in their home), then handed over
if [[ $levels == *K* ]]; then
  kvars=$(bash "$here/ci/fetch-kathara.sh")   # a failed fetch stops here (set -e)
  eval "$(sed 's/^/export /' <<<"$kvars")"
fi

rc=0
IFS=, read -ra bs <<<"$backends"
for b in "${bs[@]}"; do
  echo "=== backend $b, levels $levels"
  $SUDO env "PATH=$PATH" "MRN_KATHARA_PYTHON=${MRN_KATHARA_PYTHON:-}" \
    "MRN_KATHARA_LABS=${MRN_KATHARA_LABS:-}" \
    bash "$here/ci/suite.sh" "$b" "$levels" "$repeat" -- "${extra[@]}" || rc=1
done
echo
echo "Reports in $here/results/. $( ((rc)) && echo 'Something FAILED: see above.' || echo 'All green.')"
exit $rc
