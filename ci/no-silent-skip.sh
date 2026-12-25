#!/bin/bash
# ci/no-silent-skip.sh [CASE...] — a case that is skipped is green, and says nothing: fails
# unless the cases skipped in the reports of results/ are exactly these. It says too what the
# others left out, where the kernel of the computer lacks a module.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
expected=$(printf '%s\n' "$@" | sort -u | xargs)
# a report is a list of rounds, each a list of cases
skipped=$(jq -r '.[-1][] | select(.outcome=="SKIP") | .id' results/*-check.json | sort -u | xargs)
if [[ $skipped != "$expected" ]]; then
  echo "::error::skipped: ${skipped:-nothing}; expected: ${expected:-nothing}"
  exit 1
fi
# said on the page of the run too: nobody opens the log of a green job
[[ -z $skipped ]] || echo "::notice title=Not played here, as expected::$skipped"
jq -r '
  .[-1][] | select(.outcome != "FAIL") | . as $case | .detail // ""
  | capture("left out, this kernel cannot: (?<what>[^;]*)")
  | "::notice title=Left out by \($case.id), this kernel cannot::\(.what)"
' results/*-check.json
echo "skipped, as expected: ${skipped:-nothing}"
