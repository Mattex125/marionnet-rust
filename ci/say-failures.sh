#!/bin/bash
# ci/say-failures.sh — the cases that failed, with the reason, as annotations of the run: on
# its page, where a red job is looked at first, and not only in the log.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
shopt -s nullglob
# a report is a list of rounds, each a list of cases
for report in results/*-check.json; do
  jq -r '
    def text: gsub("%"; "%25") | gsub("\r"; "%0D") | gsub("\n"; "%0A");
    def title: text | gsub(":"; "%3A") | gsub(","; "%2C");
    [.[][] | select(.outcome == "FAIL")] | unique_by(.id)[]
    | "::error title=\("\(.id) \(.title)" | title)::\(.detail // "" | .[0:4000] | text)"
  ' "$report"
done
