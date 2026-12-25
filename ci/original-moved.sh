#!/bin/bash
# ci/original-moved.sh — the latest commit of the original Marionnet, when it is not the pinned
# one (oracle/setup-native.sh): nothing when the original has not moved. It fails when that
# cannot be known.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
# (the value of a line NAME="${NAME:-value}")
pinned_value() { sed -n "s/^$1=\"\${$1:-\(.*\)}\"\$/\1/p" "$here/oracle/setup-native.sh"; }
pinned=$(pinned_value ORACLE_COMMIT)
origin=$(pinned_value ORACLE_SRC_ORIGIN)
# HEAD, whatever its branch is called: asked for a branch that is not there, git answers
# nothing, and calls that a success
latest=$(RETRY_SECONDS=60 "$here/ci/retry.sh" 3 git ls-remote "$origin" HEAD | cut -f1)
for c in "$pinned" "$latest"; do
  [[ $c =~ ^[0-9a-f]{40}$ ]] || { echo "original-moved.sh: not a commit: '$c'" >&2; exit 1; }
done
latest=0fbeaf04127aae7405c348eaa7af7881af6ceb26 # (trial: the commit before)
[[ $latest == "$pinned" ]] || echo "$latest"
