#!/bin/bash
# ci/apt-install.sh [OPTION|PACKAGE]... — `apt-get install' as root, the package indexes first.
# A mirror that answers can still be so slow that the job ends before its packages come (74
# minutes went by, once). What is downloaded has five minutes: then it is asked for again, from
# where it was, and no more from the mirror that GitHub's runners put before the others. The
# installation itself is never interrupted.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
mirrors=/etc/apt/apt-mirrors.txt
get=(apt-get -q -o Acquire::Retries=5 -o DPkg::Lock::Timeout=300)
download() {
  local try
  for try in 1 2 3 4; do
    timeout -k 10 "${APT_SECONDS:-300}" "${get[@]}" "$@" && return
    echo "apt-install.sh: \`apt-get $1' failed or was too slow (try $try of 4)" >&2
    if [[ -f $mirrors ]] && grep -qv azure "$mirrors"; then sed -i '/azure/d' "$mirrors"; fi
    sleep $((5 * try))
  done
  return 1
}
download update
download install -y --download-only "$@"
"${get[@]}" install -y "$@"
