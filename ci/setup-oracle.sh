#!/bin/bash
# ci/setup-oracle.sh — the original Marionnet (the oracle, pinned in oracle/setup-native.sh)
# built and installed in /opt/oracle, with its privileged gates and the run user `mrn`.
# As root. Idempotent: with /opt/oracle restored from a cache it only checks.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
# The original's sudoers script refuses to grant scripts that any account could replace;
# GitHub's runners ship /usr/local and /usr/local/bin group- and world-writable.
chmod go-w /usr/local /usr/local/bin
# the packages, which setup-native.sh then finds in their place
eval "$(grep '^APT_[A-Z]*=' "$here/oracle/setup-native.sh")"
dpkg --add-architecture i386
# shellcheck disable=SC2086,SC2154
"$here/ci/apt-install.sh" --no-install-recommends $APT_BUILD $APT_RUNTIME $APT_HARNESS $APT_GUI libc6:i386
bash "$here/oracle/setup-native.sh"
