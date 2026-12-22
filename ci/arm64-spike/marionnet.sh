#!/bin/bash
# marionnet.sh BIN — marionnet-rs itself (BIN, not modified in any way) running a lab whose
# "kernel" is linux-container: machines and routers are rootless containers, everything else
# (switch, cables, defects, history, control channel, project file) is Marionnet's own.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -u
BIN=${1:?usage: marionnet.sh PATH-OF-marionnet-rs}
here=$(cd "$(dirname "$0")" && pwd)
W=$(mktemp -d "${TMPDIR:-/tmp}/mrn-XXXX"); [[ -d $W ]] || exit 1
FRR=${IMG_FRR:-docker.io/kathara/frr:9}
QUAGGA=${IMG_QUAGGA:-docker.io/kathara/quagga}
t() { local d=$1 out rc t0; shift; t0=$(date +%s%N); out=$("$@" 2>&1); rc=$?
  local ms=$(( ($(date +%s%N) - t0) / 1000000 ))
  if ((rc == 0)); then printf 'PASS  marionnet %s (%d ms)\n' "$d" "$ms"
  else printf 'FAIL  marionnet %s — rc=%d %s\n' "$d" "$rc" "$(tail -3 <<<"$out" | tr '\n' ' ' | cut -c1-400)"; fi; }
info() { printf 'INFO  marionnet %s\n' "$*"; }
until_ok() { local n=$1; shift; for _ in $(seq "$n"); do "$@" >/dev/null 2>&1 && return 0; sleep 1; done; "$@"; }
not() { ! "$@"; }

# The "installation": one kernel, and images that are one line of text
I=$W/images; mkdir -p "$I/kernels" "$I/filesystems" "$W/tmp"
install -m 755 "$here/linux-container" "$I/kernels/linux-container"
echo "$FRR" > "$I/filesystems/machine-kathara-frr"
echo "$QUAGGA" > "$I/filesystems/router-kathara-quagga"
for f in machine-kathara-frr router-kathara-quagga; do
  printf "SUPPORTED_KERNELS='[container]'\nMEMORY_MIN_SIZE=16\nMEMORY_SUGGESTED_SIZE=64\nMULTIPLE_CONSOLES_SUPPORT=true\nX11_SUPPORT=none\nINIT_SYSTEM=sysv\nGHOSTIFICATION=netns\n" > "$I/filesystems/$f.conf"
done
export MARIONNET_PREFIX=$I MARIONNET_TMPDIR=$W/tmp
SOCK=$W/ctl.sock
launch() { "$BIN" --control-socket "$SOCK" ${BIN_ARGS:-} </dev/null >"$W/marionnet.log" 2>&1 & MRN=$!; for _ in $(seq 100); do [[ -S $SOCK ]] && return 0; sleep 0.1; done; return 1; }
ask() {  # ask REQUEST: the reply on stdout; 0 when it says ok
  python3 - "$SOCK" "$1" <<'PY'
import json, socket, sys
s = socket.socket(socket.AF_UNIX); s.settimeout(200); s.connect(sys.argv[1]); s.sendall((sys.argv[2] + "\n").encode())
data = b""
while not data.endswith(b"\n"):
    c = s.recv(65536)
    if not c: break
    data += c
r = json.loads(data); print(json.dumps(r)); sys.exit(0 if r.get("ok") else 1)
PY
}
inside() {  # inside MACHINE COMMAND: Marionnet's own `exec`; the command's output and status
  ask "exec $1 --timeout=30 $2" | python3 -c 'import json,sys; r=json.loads(sys.stdin.read()); print(r.get("output", r)); sys.exit(r.get("status", 1))'
}
play() { while IFS= read -r l; do [[ -z $l ]] || ask "$l" >/dev/null || { echo "refused: $l: $(ask "$l")"; return 1; }; done; }
ours() { podman ps -a --filter "name=^mrn-" --format '{{.Names}} {{.Status}}'; }
cleanup() { kill -9 "$MRN" 2>/dev/null; sleep 1; podman ps -aq --filter "name=^mrn-" | xargs -r podman rm -f -t0 >/dev/null 2>&1; pkill -u "$(id -u)" -f "${W:?}/" 2>/dev/null; }
trap cleanup EXIT

launch; t "marionnet-rs starts" test -S "$SOCK"
info "$("$BIN" --version 2>/dev/null) on $(uname -m), kernel $(uname -r)"
printf 'hostname ripd\npassword zebra\nrouter rip\n version 2\n network 10.0.0.0/8\n redistribute connected\n timers basic 5 30 20\n' > "$W/ripd.conf"
printf 'echo "started by the rc file" > /root/rc-was-here\n' > "$W/m1.rc"
lab() { play <<LAB
new $W/lab.mar
add machine m1
add machine m2
add switch s1
add router r1
add router r2
connect c1 m1:eth0 s1:port1
connect c2 s1:port2 r1:port1
connect c3 r1:port2 r2:port1 --crossover
connect c4 r2:port2 m2:eth0 --crossover
ifconfig-set m1 eth0 ipv4-address 10.1.0.1/24
ifconfig-set m1 eth0 ipv4-gateway 10.1.0.254
ifconfig-set r1 port1 ipv4-address 10.1.0.254/24
ifconfig-set r1 port2 ipv4-address 10.2.0.1/24
ifconfig-set r2 port1 ipv4-address 10.2.0.2/24
ifconfig-set r2 port2 ipv4-address 10.3.0.254/24
ifconfig-set m2 eth0 ipv4-address 10.3.0.1/24
ifconfig-set m2 eth0 ipv4-gateway 10.3.0.254
rc-set m1 --from=$W/m1.rc --enable
rc-set r1 --from=$W/ripd.conf --field=quagga_rip --enable --select
rc-set r2 --from=$W/ripd.conf --field=quagga_rip --enable --select
LAB
}
t "a lab: two machines, a switch, two RIP routers, four cables" lab
T=$(date +%s%N); t "start-all" ask "start-all"
t "every component is on" ask "wait-all --state=on --timeout=25"
[[ $(ours | wc -l) == 4 ]] || { echo "FAIL  marionnet the machines did not start: $(ours)"; find "$W/tmp" -name 'container*.log' -exec tail -n 12 {} +; exit 1; }
info "all on after $(( ($(date +%s%N) - T) / 1000000 )) ms: $(ours | wc -l) containers"
t "exec: a command inside m1, through Marionnet" until_ok 30 inside m1 "hostname | grep -qx m1"
t "the address Marionnet's ifconfig gave" inside m1 "ip -4 addr show eth0 | grep 10.1.0.1/24"
t "the startup script of m1 ran" inside m1 "grep started /root/rc-was-here"
t "m1 reaches m2 through the switch and two RIP routers" until_ok 60 inside m1 "ping -c1 -W1 10.3.0.1"
t "traceroute: both routers on the way" inside m1 "traceroute -n -w1 -q1 10.3.0.1 | tee /dev/stderr | grep -q 10.2.0.2"
t "report: the guest describes itself" ask "report m1 --timeout=60"
lossy() { play <<<"defects-set c3 rightward loss 50" && sleep 1.5 && inside m1 "ping -q -i0.05 -c200 -W1 10.3.0.1 | grep loss" | tee /dev/stderr | grep -oE '[0-9.]+% packet' | awk -F% '{exit !($1>30 && $1<70)}'; }
t "a defect set on a running cable (loss 50%)" lossy
play <<<"defects-set c3 rightward loss 0"; sleep 1
t "the cable is good again" until_ok 10 inside m1 "ping -c3 -i0.2 -W1 10.3.0.1"
frozen() { ask "suspend m2" >/dev/null && sleep 0.6 && not inside m1 "ping -c2 -i0.2 -W1 10.3.0.1"; }
t "suspend m2: it no longer answers" frozen
thawed() { ask "resume m2" >/dev/null && until_ok 10 inside m1 "ping -c1 -W1 10.3.0.1"; }
t "resume m2: it answers again" thawed
if [[ -n ${DISPLAY:-} ]] && command -v xdotool >/dev/null; then
  typed() { local w; w=$(xdotool search --name '@m1:|^m1 ' | head -1); [[ -n $w ]] || { echo "no window"; return 1; }
    xdotool windowfocus --sync "$w"; xdotool type --delay 40 "hostname > /root/typed"; xdotool key Return; until_ok 5 inside m1 "grep -qx m1 /root/typed"; }
  t "the terminal window of m1: what is typed there runs in m1" typed
fi
inside m1 "echo kept > /root/mine; rm -f /root/.bashrc" >/dev/null
restart() { ask "stop m1" >/dev/null && ask "wait m1 --state=off --timeout=40" >/dev/null && ask "start m1" >/dev/null && ask "wait m1 --state=on --timeout=40"; }
t "stop and start m1" restart
t "its disk is as it was left" until_ok 20 inside m1 "grep -qx kept /root/mine && ! test -e /root/.bashrc"
info "disk states: $(find "$W/tmp" -name '*.cow' -printf '%f %s bytes; ' 2>/dev/null)"
closing() { ask "close --save" >/dev/null; for _ in $(seq 40); do [[ -z $(ours) ]] && return 0; sleep 0.25; done; ours; return 1; }
t "close: no container is left" closing
info "lab.mar: $(stat -c %s "$W/lab.mar") bytes"
t "open the saved project" ask "open $W/lab.mar"
t "start m1 alone" ask "start m1"
t "its disk came back with the project" until_ok 30 inside m1 "grep -qx kept /root/mine"
crash() { kill -9 "$MRN"; for _ in $(seq 60); do [[ -z $(ours) ]] && return 0; sleep 0.25; done; ours; return 1; }
t "kill -9 marionnet-rs: no container is left" crash
if [[ -n ${VERBOSE:-} ]]; then find "$W/tmp" -name 'container*.log' -exec tail -n 30 {} +; tail -5 "$W/marionnet.log"; fi
