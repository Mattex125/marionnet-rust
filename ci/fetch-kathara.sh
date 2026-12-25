#!/bin/bash
# ci/fetch-kathara.sh [CACHE_DIR] — the Kathará side of the K cases, as pinned in
# crates/oracle-harness/kathara.lock: a venv with Kathará, and the official labs (Kathara-Labs,
# at its pinned commit: the labs' files, about 1 MB, without the slides, documents, pictures and
# zips, about 140 MB).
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
export RETRY_SECONDS=600
venv="$cache/kathara-venv"
if ! "$venv/bin/python" -c 'import Kathara' 2>/dev/null \
   || [[ $("$venv/bin/pip" show kathara 2>/dev/null | sed -n 's/^Version: //p') != "${KATHARA_PIP#*==}" ]]; then
  rm -rf "$venv"
  python3 -m venv "$venv"
  "$here/ci/retry.sh" 3 "$venv/bin/pip" install -q "$KATHARA_PIP" >&2
fi
labs="$cache/kathara-labs-$KATHARA_LABS_COMMIT"
if [[ ! -f $labs/.complete-files ]]; then
  rm -rf "$labs"
  # one shallow pack without the big blobs (slides), then the lab files out of it
  git -c gc.auto=0 init -q "$labs"
  "$here/ci/retry.sh" 3 git -C "$labs" -c gc.auto=0 fetch -q --depth 1 --filter=blob:limit=256k \
    "$KATHARA_LABS_REPO" "$KATHARA_LABS_COMMIT" >&2
  git -C "$labs" ls-tree -r -z --name-only "$KATHARA_LABS_COMMIT" \
    | grep -zviE '\.(pdf|pptx?|docx?|odp|png|jpe?g|gif|svg|zip|tar|tgz|gz)$' \
    | xargs -0 git -C "$labs" -c gc.auto=0 checkout -q "$KATHARA_LABS_COMMIT" -- >&2
  touch "$labs/.complete-files"
fi
echo "MRN_KATHARA_PYTHON=$venv/bin/python"
echo "MRN_KATHARA_LABS=$labs"
