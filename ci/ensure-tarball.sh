#!/bin/bash
# ci/ensure-tarball.sh oracle|images — the tarball the cache should have restored into
# $RUNNER_TEMP, rebuilt from the source when it did not (two restores that stalled, or an
# entry evicted between jobs). A slow job, not a red one. Run from the checkout.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
t=${RUNNER_TEMP:?}
# A restore cut short must not pass for a good one.
usable() { [[ -s $1 ]] && zstd -qt "$1" 2>/dev/null; }
case ${1:-} in
oracle)
  f=$t/oracle.tar.zst
  usable "$f" && exit 0
  rm -f "$f"
  echo "::warning::the cache did not give back the original: building it here"
  # shellcheck disable=SC2024  # the log belongs to the runner user, on purpose
  sudo env ${ORACLE_COMMIT:+ORACLE_COMMIT=$ORACLE_COMMIT} bash "$here/ci/setup-oracle.sh" \
    > "$t/setup-fallback.log" 2>&1 || { tail -80 "$t/setup-fallback.log"; exit 1; }
  sudo tar -C / -cf - opt/oracle | zstd -T0 -q -o "$f"
  ;;
images)
  f=$t/images.tar.zst
  usable "$f" && exit 0
  rm -f "$f"
  echo "::warning::the cache did not give back the images: fetching them here"
  zstd -dc "$t/oracle.tar.zst" | sudo tar -C / -xf -
  # half an hour for each try: a gigabyte, and a site that can fall silent
  sudo RETRY_SECONDS=1800 bash "$here/ci/fetch-images.sh"
  sudo tar -C / --sparse -cf - opt/oracle/images | zstd -T0 -q -o "$f"
  ;;
*) echo "usage: $0 oracle|images" >&2; exit 2 ;;
esac
ls -lh "$f"
