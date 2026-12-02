#!/bin/bash
# L2 stub of marionnet-lanbridge.sh: the real one would enslave the host NIC of the test
# machine. It answers the JSON contract of bin/lan_bridge_host.ml with the bridge the harness
# created beforehand ($MRN_TEST_BRIDGE), and records how it was called.
# SPDX-License-Identifier: GPL-2.0-or-later
printf '{"tool":"lanbridge","argv":[%s]}\n' "$(printf '"%s",' "$@" | sed 's/,$//')" >> "$MRN_SPY_LOG"
owner=$PPID
for ((i=1;i<=$#;i++)); do [[ ${!i} == --owner-pid ]] && { j=$((i+1)); owner=${!j}; }; done
case "$1" in
  check-privileges) echo '{"privileged":true,"ok":true}' ;;
  status)           echo '{"bridges":[],"ok":true}' ;;
  up)               printf '{"ok":true,"bridge":"%s","interface":"dummy0","owner_pid":%s,"adopted":false,"addresses":[]}\n' "$MRN_TEST_BRIDGE" "$owner" ;;
  down)             echo '{"ok":true,"kept":false}' ;;
  *)                echo '{"ok":true}' ;;
esac
