#!/bin/bash
# ci/cargo-test.sh ARGS... — `cargo test ARGS`; the tests that fail become annotations of the
# job, with what they said, for who does not have its log at hand.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -uo pipefail
log=$(mktemp)
trap 'rm -f "$log"' EXIT
cargo test "$@" 2>&1 | tee "$log"
rc=${PIPESTATUS[0]}
((rc == 0)) && exit 0
sed 's/\x1b\[[0-9;]*m//g; s/%/%25/g' "$log" | awk '
  function say() {
    if (name == "") return
    gsub(/:/, "%3A", name)
    printf "::error title=%s::%s\n", name, substr(text, 1, 3500)
    said++
    name = text = ""
  }
  /^---- .* stdout ----$/ { say(); name = $2; next }
  /^failures:$/ { say(); next }
  name != "" { text = text $0 "%0A" }
  { last[NR] = $0 }
  END {
    say()
    if (said) exit
    # a test with a main() of its own, or something that does not compile
    for (i = NR > 25 ? NR - 25 : 1; i <= NR; i++) text = text last[i] "%0A"
    printf "::error title=cargo test::%s\n", substr(text, 1, 3500)
  }'
exit "$rc"
