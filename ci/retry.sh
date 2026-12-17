#!/bin/bash
# ci/retry.sh N COMMAND... — run COMMAND up to N times, 20 s then 40 s… apart, until it
# succeeds: for what depends on the network (package indexes, PyPI, GitHub, image mirrors),
# whose failures are transient. Only idempotent commands are wrapped with it.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -uo pipefail
n=${1:?usage: ci/retry.sh N COMMAND...}
shift
for ((i = 1; ; i++)); do
  "$@" && exit 0
  rc=$?
  if ((i >= n)); then
    echo "retry.sh: \`$*\` failed $n times (last status $rc)" >&2
    exit "$rc"
  fi
  echo "retry.sh: \`$*\` failed (status $rc), trying again ($((i + 1))/$n)" >&2
  sleep $((20 * i))
done
