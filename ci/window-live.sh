#!/bin/bash
# ci/window-live.sh — the window with real guests: the LEDs of the cables, a ping that makes
# them flash, a defect, Restart Now, a start from the snapshots (tests/live.rs of
# marionnet-gui, built beforehand as window-live beside the other executables: BIN_DIR, bin).
# As root (taps), with the images of the original (ci/setup-oracle.sh, ci/fetch-images.sh).
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -uo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
log=$(mktemp)
trap 'rm -f "$log"' EXIT
export MRN_LIVE_TESTS=1 GDK_BACKEND=x11 GSK_RENDERER=cairo NO_AT_BRIDGE=1 GTK_A11Y=none
timeout 1000 xvfb-run -a -s "-screen 0 1280x1024x24" "${BIN_DIR:-$here/bin}/window-live" 2>&1 | tee "$log"
rc=${PIPESTATUS[0]}
((rc == 0)) && exit 0
said=$(tail -15 "$log" | sed 's/%/%25/g' | awk '{ printf "%s%%0A", $0 }')
echo "::error title=The window with real guests (code $rc)::$said"
exit "$rc"
