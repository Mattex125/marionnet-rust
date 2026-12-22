#!/bin/bash
# all.sh LOGDIR GROUP...: the groups side by side, one log each
d=$1; shift; mkdir -p "$d"; here=$(dirname "$(readlink -f "$0")")
for g in "$@"; do bash "$here/lab.sh" "$g" >"$d/$g.log" 2>"$d/$g.err" </dev/null & done; wait
for g in "$@"; do cat "$d/$g.log"; done
