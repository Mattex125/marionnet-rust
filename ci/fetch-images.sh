#!/bin/bash
# ci/fetch-images.sh [PATTERN...] — the original's guest images and kernels in
# /opt/oracle/images, with its own installer (checksums verified). Patterns as its --only:
# without one, the kernels, guignol and wheezy (what L3 boots) and trixie (L3-18, Kathará).
# As root, after ci/setup-oracle.sh. Idempotent.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
(($#)) || set -- linux-6.12.95 guignol wheezy trixie
only=()
for p in "$@"; do only+=(--only "$p"); done
here=$(cd "$(dirname "$0")/.." && pwd)
"$here/ci/retry.sh" 3 bash /opt/oracle/src/bin/scripts/marionnet-install.sh --fetch-only \
  --prefix /opt/oracle/images --yes "${only[@]}"
