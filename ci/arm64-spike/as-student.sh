#!/bin/bash
# as-student.sh SCRIPT [ARG...] — run a script of ~studente/spike as that user, in a login
# session of its own (as a terminal opened by the student would be). As root.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu
exec systemd-run --quiet --pipe --wait --collect --uid=studente -p PAMName=login \
  -p WorkingDirectory=/home/studente/spike -E "N=${N:-}" -E "VERBOSE=${VERBOSE:-}" -- \
  /usr/bin/env -u XDG_CONFIG_HOME /bin/bash -lc 'exec ./"$0" "$@"' "$@"   # the runner sets its own user's for everyone
