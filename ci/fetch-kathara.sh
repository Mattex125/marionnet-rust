#!/bin/bash
# ci/fetch-kathara.sh [CACHE_DIR] — the Kathará side of the K cases, as pinned in
# crates/oracle-harness/kathara.lock: a venv with Kathará, and the configuration files of the
# official labs (Kathara-Labs, at its pinned commit: lab.conf/.dep/.links/.ext only, no slides).
# Prints the two variables the suite reads (MRN_KATHARA_PYTHON, MRN_KATHARA_LABS).
# Idempotent; the same on a developer's machine and in the CI.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
cache=${1:-${XDG_CACHE_HOME:-$HOME/.cache}/marionnet-ci}
# shellcheck disable=SC1091
source <(grep -E '^[A-Z_]+=' "$here/crates/oracle-harness/kathara.lock")
mkdir -p "$cache"
venv="$cache/kathara-venv"
if ! "$venv/bin/python" -c 'import Kathara' 2>/dev/null \
   || [[ $("$venv/bin/pip" show kathara 2>/dev/null | sed -n 's/^Version: //p') != "${KATHARA_PIP#*==}" ]]; then
  rm -rf "$venv"
  python3 -m venv "$venv"
  "$venv/bin/pip" install -q "$KATHARA_PIP" >&2
fi
labs="$cache/kathara-labs-$KATHARA_LABS_COMMIT"
if [[ ! -f $labs/.complete ]]; then
  rm -rf "$labs"
  git clone -q --filter=blob:none --no-checkout "$KATHARA_LABS_REPO" "$labs" >&2
  git -C "$labs" checkout -q "$KATHARA_LABS_COMMIT" -- \
    $(git -C "$labs" ls-tree -r --name-only "$KATHARA_LABS_COMMIT" | grep -E '(^|/)lab\.(conf|dep|links|ext)$')
  touch "$labs/.complete"
fi
echo "MRN_KATHARA_PYTHON=$venv/bin/python"
echo "MRN_KATHARA_LABS=$labs"
