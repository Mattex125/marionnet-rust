#!/bin/bash
# marionnet_telnet.sh HOST [PORT] [TIMEOUT] — a telnet that waits for its server.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
#
# The Quagga terminals of a router are opened while the router is still booting: wait (at
# most TIMEOUT seconds, 30 by default) until HOST accepts connections on PORT (23 by default),
# then become `telnet HOST PORT`. Same interface as the original Marionnet's script.

usage() {
  echo "Usage: marionnet_telnet.sh HOST [PORT] [TIMEOUT]"
  exit "${1:-0}"
}
[[ $1 = -h || $1 = --help ]] && usage 0
[[ -n $1 ]] || usage 2
HOST=$1
PORT=${2:-23}
TIMEOUT=${3:-30}
type -t telnet >/dev/null || { echo "marionnet_telnet.sh: telnet is not installed" >&2; exit 127; }
deadline=$((SECONDS + TIMEOUT))
until (exec 3<>"/dev/tcp/$HOST/$PORT") 2>/dev/null; do
  if (( SECONDS >= deadline )); then
    echo "marionnet_telnet.sh: $HOST:$PORT did not answer within ${TIMEOUT}s" >&2
    read -r -p "Press Enter to close." _
    exit 1
  fi
  sleep 1
done
exec telnet "$HOST" "$PORT"
