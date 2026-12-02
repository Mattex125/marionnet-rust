#!/bin/bash
# L2-21 stub of marionnet-natbridge.sh: `up' fails with the symbolic code in $MRN_NATBRIDGE_CODE
# (the technique of the oracle's own driven-sessions/nat-bridge-warning-names-its-cause.sh).
# SPDX-License-Identifier: GPL-2.0-or-later
printf '{"tool":"natbridge-stub","argv":[%s]}\n' "$(printf '"%s",' "$@" | sed 's/,$//')" >> "$MRN_SPY_LOG"
case "$1" in
  check-privileges) echo '{"privileged":true,"ok":true}' ;;
  status)           echo '{"bridges":[],"ok":true}' ;;
  check-ipv6)       echo '{"uplink":false,"ok":true}' ;;
  up)               printf '{"ok":false,"error":"%s","message":"the host command refused"}\n' "${MRN_NATBRIDGE_CODE:-E_SUDO_DENIED}"; exit 1 ;;
  *)                echo '{"ok":true}' ;;
esac
