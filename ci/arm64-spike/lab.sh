#!/bin/bash
# lab.sh GROUP — what a Marionnet lab needs, asked of rootless Podman containers plugged into
# Marionnet's own VDE switches and cables. Run as a user with no privilege at all.
# GROUP: security tools base routing cables gateway life scale. One "PASS|FAIL|INFO" line per fact.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -u
G=${1:?usage: lab.sh GROUP}
FRR=${IMG_FRR:-docker.io/kathara/frr:9}
QUAGGA=${IMG_QUAGGA:-docker.io/kathara/quagga}
BASE=${IMG_BASE:-docker.io/kathara/base}
W=$(mktemp -d "${TMPDIR:-/tmp}/lab-$G-XXXX")
[[ -d $W ]] || { echo "no working directory" >&2; exit 1; }
P=$G-
# Kathará's own capabilities; they exist only inside the user namespace of the container
CAPS=NET_ADMIN,NET_RAW,NET_BROADCAST,NET_BIND_SERVICE,SYS_ADMIN

info() { printf 'INFO  %-9s %s\n' "$G" "$*"; }
t() {  # t DESCRIPTION COMMAND...: one fact
  local d=$1 out rc t0; shift; t0=$(date +%s%N)
  out=$("$@" 2>&1); rc=$?
  local ms=$(( ($(date +%s%N) - t0) / 1000000 ))
  if ((rc == 0)); then printf 'PASS  %-9s %s (%d ms)\n' "$G" "$d" "$ms"
  else printf 'FAIL  %-9s %s — rc=%d %s\n' "$G" "$d" "$rc" "$(tail -3 <<<"$out" | tr '\n' ' ' | cut -c1-260)"; fi
}
mk() {  # mk NAME [IMAGE]
  podman run -d --name "$P$1" --hostname "$1" --init --network none --cap-add "$CAPS" \
    --security-opt unmask=/proc/sys ${PODMAN_EXTRA:-} "${2:-$FRR}" sleep infinity >/dev/null || return 1
}
x() { local m=$1; shift; timeout 60 podman exec "$P$m" bash -c "$*"; }
pid() { podman inspect -f '{{.State.Pid}}' "$P$1"; }
sw() { vde_switch -d -s "$W/$1" ${2:-} </dev/null >/dev/null 2>&1; for _ in $(seq 50); do [[ -S $W/$1/ctl ]] && return; sleep 0.05; done; return 1; }
plug() {  # plug NAME ETH SWITCH: our vde_plug2tap, in the network namespace of the machine
  nsenter -t "$(pid "$1")" -U -n --preserve-credentials vde_plug2tap -d -s "$W/$3" "$2" </dev/null >/dev/null 2>&1
  for _ in $(seq 40); do x "$1" "ip link show $2" >/dev/null 2>&1 && return 0; sleep 0.05; done; return 1
}
addr() { x "$1" "ip addr add $3 dev $2; ip link set $2 up"; }
cable() { # cable NAME A B [WIREFILTER OPTIONS]: a cable between two switches, as marionnet-rs makes it
  local n=$1 a=$2 b=$3; shift 3; [[ -p $W/$n.in ]] || mkfifo "$W/$n.in"
  (exec 9<>"$W/$n.in"; exec wirefilter "$@" -v "$W/$a:$W/$b" <&9 >/dev/null 2>&1) & echo $! >"$W/$n.pid"; sleep 0.3
}
uncable() { kill "$(cat "$W/$1.pid")" 2>/dev/null; sleep 0.2; }
pingok() { x "$1" "ping -c${3:-2} -i0.2 -W2 $2"; }
until_ok() { local n=$1; shift; for _ in $(seq "$n"); do "$@" >/dev/null 2>&1 && return 0; sleep 1; done; "$@"; }
not() { ! "$@"; }
cleanup() {
  podman ps -aq --filter "name=^$P" | xargs -r podman rm -f -t0 >/dev/null 2>&1
  pkill -u "$(id -u)" -f "${W:?}/" 2>/dev/null
}
trap cleanup EXIT

case $G in
security)
  info "user: $(id)"
  t "the user has no capability at all" grep -q 'CapEff:.*0000000000000000' /proc/self/status
  t "the user cannot use sudo" not sudo -n true
  t "the user is not in the docker group" bash -c '! id -nG | grep -qw docker'
  links=$(ip -o link | wc -l)
  t "a machine starts" mk m
  same_uid() { [[ $(ps -o uid= -p "$(pid m)" | tr -d ' ') == "$(id -u)" ]]; }
  t "root inside is this ordinary user outside" same_uid
  t "privileged, with the host's /etc in it: cannot read the host's passwords" \
    not podman run --rm --network none ${PODMAN_EXTRA:-} --privileged -v /etc:/h:ro "$FRR" cat /h/shadow
  t "privileged, with the host's /usr in it: cannot write there" \
    not podman run --rm --network none ${PODMAN_EXTRA:-} --privileged -v /usr:/h "$FRR" touch /h/marionnet-was-here
  t "root inside cannot change the host's clock" not x m 'date -s 2001-01-01'
  links_same() { [[ $(ip -o link | wc -l) == "$links" ]]; }
  t "the host's network has no new interface" links_same
  ;;
tools)
  # Programs a student runs in a machine, against the AppArmor profiles that the computer has
  # for its own programs of the same path
  mk m; mk n "$BASE"
  info "a machine's processes run as: $(x m 'cat /proc/self/attr/current' 2>&1 | tr -d '\0')"
  info "profiles of the computer: $(ls /etc/apparmor.d 2>/dev/null | grep -vE '^(abi|abstractions|disable|force-complain|local|tunables|apache2.d)$' | wc -l) files"
  confined() {  # confined MACHINE: every program of the machine whose path has a profile of the computer
    local paths; paths=$(grep -rhoE '^(profile[[:space:]]+[^[:space:]]+[[:space:]]+)?/[^[:space:]]+' /etc/apparmor.d --include='*' 2>/dev/null | grep -oE '/[^[:space:]]+$' | grep -vE '[*@]' | sort -u)
    # shellcheck disable=SC2046
    x "$1" "for p in $(eval echo $(tr '\n' ' ' <<<"$paths")); do [ -f \$p ] && [ -x \$p ] && printf '%s ' \$p; done"
  }
  info "programs of kathara/frr with a profile here: $(confined m)"
  info "programs of kathara/base with a profile here: $(confined n)"
  label() { x m '(tcpdump -ni lo >/dev/null 2>&1 & echo $! >/tmp/pid; wait) & sleep 1; tr -d "\0" </proc/$(cat /tmp/pid)/attr/current; kill -9 $(cat /tmp/pid)' 2>&1; }
  info "tcpdump in a machine runs as: $(label)"
  t "a signal ends tcpdump" x m 'tcpdump -ni lo >/dev/null 2>&1 & p=$!; sleep 1; kill $p || exit 1; for i in 1 2 3 4 5 6 7 8 9 10; do kill -0 $p 2>/dev/null || exit 0; sleep 0.2; done; exit 1'
  t "tcpdump writes a capture where the student likes" x m 'mkdir -p /srv/x && cd /srv/x && (tcpdump -c1 -ni lo -w mycapture >/tmp/o 2>&1 & sleep 1; ping -c2 -i0.2 127.0.0.1 >/dev/null; sleep 1); cat /tmp/o; test -s mycapture && tcpdump -r mycapture'
  t "dnsmasq with a configuration of its own" x n 'mkdir -p /srv/y && printf "port=5353\nno-resolv\naddress=/lab.test/10.9.8.7\n" > /srv/y/d.conf && (dnsmasq -C /srv/y/d.conf --pid-file=/srv/y/pid) && dig +short +time=2 -p 5353 @127.0.0.1 lab.test | tee /dev/stderr | grep -qx 10.9.8.7'
  t "named with a zone of its own" x n 'mkdir -p /srv/z && printf "zone \"lab.test\" { type master; file \"/srv/z/db\"; };\noptions { directory \"/srv/z\"; listen-on port 5300 { any; }; pid-file \"/srv/z/pid\"; recursion no; dnssec-validation no; };\n" > /srv/z/named.conf && printf "\$TTL 60\n@ IN SOA ns root 1 60 60 60 60\n@ IN NS ns\nns IN A 10.1.1.1\nwww IN A 10.4.5.6\n" > /srv/z/db && chown -R bind /srv/z && named -u bind -c /srv/z/named.conf; sleep 1.5; dig +short +time=2 -p 5300 @127.0.0.1 www.lab.test | tee /dev/stderr | grep -qx 10.4.5.6'
  t "ping, as a user of the machine" x m 'useradd -m tizio 2>/dev/null; su tizio -c "ping -c1 -W1 127.0.0.1"'
  t "less, man-like pagers, ssh-keygen, python3" x m 'echo a | less -F && ssh-keygen -q -t ed25519 -N "" -f /srv/key && python3 -c "print(1)"'
  ;;
base)
  sw s && mk a && mk b && plug a eth0 s && plug b eth0 s || { echo "FAIL  $G set-up"; exit 1; }
  addr a eth0 10.0.0.1/24; addr b eth0 10.0.0.2/24
  t "ping through a Marionnet switch" pingok a 10.0.0.2
  t "sysctl: ip_forward off and on, from inside" x a 'sysctl -w net.ipv4.ip_forward=0 && [[ $(cat /proc/sys/net/ipv4/ip_forward) == 0 ]] && sysctl -w net.ipv4.ip_forward=1'
  t "sysctl: rp_filter, icmp_ratelimit, send_redirects" x a 'sysctl -w net.ipv4.conf.all.rp_filter=0 net.ipv4.icmp_ratelimit=0 net.ipv4.conf.all.send_redirects=0'
  t "MTU and MAC of an interface" x a 'ip link set eth0 mtu 1400 && ip link set eth0 down && ip link set eth0 address 02:04:06:aa:bb:cc && ip link set eth0 up && ip link show eth0 | grep -q 02:04:06:aa:bb:cc && ip link set eth0 mtu 1500'
  t "ping after the change of MAC" until_ok 10 pingok a 10.0.0.2 1
  t "ifconfig, route (net-tools)" x a 'ifconfig eth0 10.0.0.1 netmask 255.255.255.0 && route -n'
  t "tcpdump sees the traffic" x a '(ping -c4 -i0.4 10.0.0.2 >/dev/null &) ; timeout 8 tcpdump -c2 -ni eth0 icmp'
  t "arping" x a 'arping -c2 -I eth0 10.0.0.2'
  v6() { x a 'sysctl -qw net.ipv6.conf.all.disable_ipv6=0 net.ipv6.conf.eth0.disable_ipv6=0; ip -6 addr add 2001:db8::1/64 dev eth0 nodad' && x b 'sysctl -qw net.ipv6.conf.all.disable_ipv6=0 net.ipv6.conf.eth0.disable_ipv6=0; ip -6 addr add 2001:db8::2/64 dev eth0 nodad' && until_ok 5 x a 'ping -6 -c2 -W3 2001:db8::2'; }
  t "IPv6 addresses and ping" v6
  ra() { x b 'sysctl -qw net.ipv6.conf.all.forwarding=1; printf "interface eth0 { AdvSendAdvert on; MinRtrAdvInterval 3; MaxRtrAdvInterval 4; prefix 2001:db8:5::/64 { }; };\n" > /etc/radvd.conf; radvd -m logfile -l /tmp/r.log' && until_ok 12 x a 'ip -6 addr show eth0 | grep -q 2001:db8:5:'; }
  t "IPv6 autoconfiguration (radvd)" ra
  # a tagged frame: a cable carries it, a switch drops it unless it was given that VLAN
  vlan() { x a "ip link add link $1 name $1.10 type vlan id 10 && ip addr add $2.1/24 dev $1.10 && ip link set $1 up && ip link set $1.10 up" && x b "ip link add link $1 name $1.10 type vlan id 10 && ip addr add $2.2/24 dev $1.10 && ip link set $1 up && ip link set $1.10 up"; }
  sw cab -hub; plug a eth5 cab; plug b eth5 cab; vlan eth5 10.10.5
  t "802.1Q VLAN between two machines, on a cable" until_ok 3 pingok a 10.10.5.2
  sw trunk "-M $W/trunk.mgmt"; plug a eth6 trunk; plug b eth6 trunk; vlan eth6 10.10.6
  t "802.1Q VLAN: a switch without it drops it" not pingok a 10.10.6.2 1
  onsw() { python3 - "$W/$1.mgmt" "${@:2}" <<'PY'
import socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.settimeout(3)
def reply():
    b = b""
    while not b.endswith(b"vde$ "): b += s.recv(4096)
    return b.decode()
reply()
for c in sys.argv[2:]:
    s.sendall((c + "\n").encode()); r = reply(); print(c, "->", r.strip()[:60])
    if "1000 Success" not in r: sys.exit(1)
PY
  }
  t "802.1Q VLAN: the switch is told of it, on its console" onsw trunk "vlan/create 10" "vlan/addport 10 1" "vlan/addport 10 2"
  t "802.1Q VLAN between two machines, through that switch" until_ok 3 pingok a 10.10.6.2
  t "bridge with STP inside a machine" x a 'ip link add br0 type bridge stp_state 1 && ip link set br0 up && ip link del br0'
  t "brctl" x a 'brctl addbr br1 && brctl stp br1 on && brctl delbr br1'
  tun() { local r; x a "ip tunnel add t$1 mode $1 local 10.0.0.1 remote 10.0.0.2 && ip addr add 10.20.0.1/30 dev t$1 && ip link set t$1 up" && x b "ip tunnel add t$1 mode $1 local 10.0.0.2 remote 10.0.0.1 && ip addr add 10.20.0.2/30 dev t$1 && ip link set t$1 up" && pingok a 10.20.0.2; r=$?; x a "ip tunnel del t$1" 2>/dev/null; x b "ip tunnel del t$1" 2>/dev/null; return $r; }
  t "IP-in-IP tunnel between two machines" tun ipip
  t "GRE tunnel between two machines" tun gre
  vx() { x a 'ip link add vx0 type vxlan id 5 dev eth0 remote 10.0.0.2 dstport 4789 && ip addr add 10.30.0.1/24 dev vx0 && ip link set vx0 up' && x b 'ip link add vx0 type vxlan id 5 dev eth0 remote 10.0.0.1 dstport 4789 && ip addr add 10.30.0.2/24 dev vx0 && ip link set vx0 up' && until_ok 5 pingok a 10.30.0.2; }
  t "VXLAN between two machines" vx
  netem() { local r; x b 'tc qdisc add dev eth0 root netem delay 50ms' || return 1; x a 'ping -c5 -i0.2 -W2 10.0.0.2 | tail -1' | tee /dev/stderr | awk -F/ '{exit !($5>45 && $5<70)}'; r=$?; x b 'tc qdisc del dev eth0 root'; return $r; }
  t "tc netem: 50 ms of delay, measured" netem
  t "tc tbf (bandwidth)" x b 'tc qdisc add dev eth0 root tbf rate 1mbit burst 32kbit latency 400ms && tc qdisc del dev eth0 root'
  t "multipath routes" x a 'ip route add 9.9.9.0/24 nexthop via 10.0.0.2 nexthop via 10.0.0.3 && ip route del 9.9.9.0/24'
  t "policy routing (ip rule)" x a 'ip rule add from 5.5.5.5 table 100 && ip rule del from 5.5.5.5 table 100'
  drop() { x b 'iptables -A INPUT -p icmp -j DROP' && not x a 'ping -c1 -W1 10.0.0.2' && x b 'iptables -D INPUT -p icmp -j DROP' && pingok a 10.0.0.2 1; }
  t "iptables: a DROP really blocks" drop
  t "iptables: conntrack state match" x b 'iptables -A INPUT -m state --state ESTABLISHED,RELATED -j ACCEPT && iptables -F INPUT'
  t "iptables: LOG, limit, multiport, REJECT" x b 'iptables -A FORWARD -p tcp -m multiport --dports 80,443 -m limit --limit 3/s -j LOG && iptables -A FORWARD -p tcp -j REJECT --reject-with tcp-reset && iptables -F FORWARD'
  t "iptables-legacy" x b 'iptables-legacy -A INPUT -p tcp --dport 81 -j DROP && iptables-legacy -F INPUT'
  t "ip6tables" x b 'ip6tables -A INPUT -p ipv6-icmp -j ACCEPT && ip6tables -F INPUT'
  # h -- b (router, source NAT) -- a: a must see the router's address
  sw s2 && mk h && plug h eth0 s2 && plug b eth1 s2
  addr h eth0 192.168.7.2/24; addr b eth1 192.168.7.1/24; x h 'ip route replace default via 192.168.7.1'
  route() { x b 'sysctl -qw net.ipv4.ip_forward=1'; x a 'ip route add 192.168.7.0/24 via 10.0.0.2'; until_ok 5 pingok h 10.0.0.1; }
  t "a machine routes between two networks" route
  tr() { x h 'traceroute -n -w1 -q1 10.0.0.1' | tee /dev/stderr | grep -qE '^ *1 +192.168.7.1'; }
  t "traceroute shows the router" tr
  unset -f tr
  snat() { x b 'iptables -t nat -A POSTROUTING -o eth0 -s 192.168.7.0/24 -j MASQUERADE' || return 1; (sleep 1; x h 'ping -c4 -i0.3 -W1 10.0.0.1' >/dev/null 2>&1) & x a "timeout 8 tcpdump -c1 -ni eth0 'icmp[icmptype]=icmp-echo' 2>/dev/null" | tee /dev/stderr | grep -q '10.0.0.2 > 10.0.0.1'; }
  t "source NAT (MASQUERADE), seen from the other side" snat
  dnat() { podman exec -d "${P}h" python3 -m http.server 8000 --directory /etc/frr; x b 'iptables -t nat -A PREROUTING -i eth0 -p tcp --dport 80 -j DNAT --to 192.168.7.2:8000' && until_ok 6 x a 'curl -fsS -m5 http://10.0.0.2/ | grep -q daemons'; }
  t "destination NAT (port forwarding)" dnat
  t "users and files: useradd, chown, su" x a 'useradd -m tizio && echo x > /home/tizio/f && chown tizio /home/tizio/f && su tizio -c "cat ~/f && ! cat /etc/shadow"'
  dhcp() { mk d "$BASE" && plug d eth0 s2 && addr d eth0 192.168.7.9/24 && podman exec -d "${P}d" dnsmasq -d -i eth0 --bind-interfaces --dhcp-range=192.168.7.50,192.168.7.60,1h --port=0; sleep 1; x h 'ip addr flush dev eth0; timeout 25 dhclient -1 -v eth0; ip -4 addr show eth0' | tee /dev/stderr | grep -qE '192\.168\.7\.(5[0-9]|60)/'; }
  t "DHCP: a lease from dnsmasq to dhclient" dhcp
  ;;
routing)
  sw s12 && sw s23 && for r in 1 2 3; do mk r$r & done; wait
  plug r1 eth0 s12; plug r2 eth0 s12; plug r2 eth1 s23; plug r3 eth0 s23
  addr r1 eth0 10.12.0.1/24; addr r2 eth0 10.12.0.2/24; addr r2 eth1 10.23.0.2/24; addr r3 eth0 10.23.0.3/24
  for r in 1 2 3; do x r$r "ip addr add $r.$r.$r.$r/32 dev lo; sysctl -qw net.ipv4.ip_forward=1"; done
  put() { podman exec -i "$P$1" bash -c "cat > $2"; }
  conf_ospf() { printf 'interface eth0\n ip ospf hello-interval 1\n ip ospf dead-interval 4\ninterface eth1\n ip ospf hello-interval 1\n ip ospf dead-interval 4\nrouter ospf\n network 10.0.0.0/8 area 0\n network %s.%s.%s.%s/32 area 0\n' $1 $1 $1 $1; }
  conf_rip() { printf 'router rip\n version 2\n network 10.0.0.0/8\n redistribute connected\n timers basic 2 12 12\n'; }
  conf_bgp() {
    printf 'router bgp 6500%s\n bgp router-id %s.%s.%s.%s\n no bgp ebgp-requires-policy\n no bgp network import-check\n' $1 $1 $1 $1 $1
    case $1 in 1) echo ' neighbor 10.12.0.2 remote-as 65002';; 2) printf ' neighbor 10.12.0.1 remote-as 65001\n neighbor 10.23.0.3 remote-as 65003\n';; 3) echo ' neighbor 10.23.0.2 remote-as 65002';; esac
    printf ' address-family ipv4 unicast\n  network %s.%s.%s.%s/32\n' $1 $1 $1 $1; }
  frr() {  # frr PROTO: the three routers with that daemon alone
    for r in 1 2 3; do
      (x r$r "/usr/lib/frr/frrinit.sh stop >/dev/null 2>&1; sed -i -E 's/^([a-z0-9]+d)=yes/\1=no/; s/^zebra=no/zebra=yes/; s/^$1d=no/$1d=yes/' /etc/frr/daemons"
       conf_$1 $r | put r$r /etc/frr/frr.conf
       x r$r "timeout 20 /usr/lib/frr/frrinit.sh start >/dev/null 2>&1 </dev/null") &
    done; wait
  }
  reach3() { x r1 'ping -c1 -W1 -I 1.1.1.1 3.3.3.3'; }
  for p in ospf rip bgp; do
    frr $p; T=$SECONDS
    t "FRR $p: r1 reaches r3's loopback through r2" until_ok 50 reach3
    info "FRR $p: reachable after about $((SECONDS - T)) s: $(x r1 'ip route show 3.3.3.3' 2>&1 | head -1)"
  done
  t "vtysh" x r1 'vtysh -c "show version" | grep -q FRR'
  sw q && mk q1 "$QUAGGA" && mk q2 "$QUAGGA" && plug q1 eth0 q && plug q2 eth0 q
  addr q1 eth0 10.9.0.1/24; addr q2 eth0 10.9.0.2/24
  for r in 1 2; do
    (x q$r "ip addr add 10.9.$r.1/24 dev lo; sed -i -E 's/^(zebra|ospfd)=no/\1=yes/' /etc/quagga/daemons 2>/dev/null; touch /etc/quagga/zebra.conf"
     printf 'interface eth0\n ip ospf hello-interval 1\n ip ospf dead-interval 4\nrouter ospf\n network 10.0.0.0/8 area 0\n' | put q$r /etc/quagga/ospfd.conf
     x q$r 'chown -R quagga:quagga /etc/quagga; (/etc/init.d/zebra start; /etc/init.d/ospfd start) >/tmp/q.log 2>&1 </dev/null; sleep 1; pgrep -x ospfd >/dev/null || cat /tmp/q.log') &
  done; wait
  reachq() { x q1 'ping -c1 -W1 10.9.2.1'; }
  t "Quagga OSPF (the software of Marionnet's routers)" until_ok 50 reachq
  info "Quagga: $(x q1 'ip route | grep 10.9.2' 2>&1 | head -1) | $(x q1 'pgrep -l "zebra|ospfd" | tr "\n" " "' 2>&1)"
  ;;
cables)
  sw a && sw b && mk m1 && mk m2 && mk m3 && plug m1 eth0 a && plug m2 eth0 b && plug m3 eth0 a
  addr m1 eth0 10.0.0.1/24; addr m2 eth0 10.0.0.2/24; addr m3 eth0 10.0.0.3/24
  t "no cable, no traffic" not x m1 'ping -c1 -W1 10.0.0.2'
  cable c a b; t "plug the cable while running" until_ok 5 pingok m1 10.0.0.2 1
  uncable c; t "unplug it while running" not x m1 'ping -c1 -W1 10.0.0.2'
  cable c a b -l LR40
  loss() { local l; l=$(x m1 'ping -q -i0.02 -c300 -W1 10.0.0.2' | grep -oE '[0-9.]+% packet loss' | cut -d% -f1); echo "loss $l%"; awk -v l="$l" 'BEGIN{exit !(l>25 && l<55)}'; }
  t "a cable that loses 40% one way" loss; info "$(loss)"
  uncable c; cable c a b -d LR100
  delay() { x m1 'ping -c6 -i0.3 -W2 10.0.0.2 | tail -1' | tee /dev/stderr | awk -F/ '{exit !($5>95 && $5<130)}'; }
  t "a cable with 100 ms of delay one way" delay
  uncable c; cable c a b -D LR60
  dup() { x m1 'ping -c40 -i0.05 -W2 10.0.0.2' | tail -3 | tee /dev/stderr | grep -q duplicates; }
  t "a cable that duplicates 60%" dup
  uncable c; cable c a b
  # a hub floods, a switch does not
  third() { (sleep 1; x m1 'ping -c5 -i0.2 -W1 10.0.0.2' >/dev/null 2>&1) & x m3 "timeout 4 tcpdump -ni eth0 'icmp[icmptype]=icmp-echo' 2>/dev/null" | grep -c '10.0.0.1 > 10.0.0.2'; }
  until_ok 5 pingok m1 10.0.0.2 1 >/dev/null; n=$(third)
  t "switch: a third machine does not see the others' traffic ($n packets)" test "$n" -le 1
  sw hub -hub; uncable c; mk h1; mk h3; plug h1 eth0 hub; plug h3 eth0 hub; addr h1 eth0 10.0.0.1/24; addr h3 eth0 10.0.0.3/24
  cable h hub b; until_ok 5 pingok h1 10.0.0.2 1 >/dev/null
  thirdh() { (sleep 1; x h1 'ping -c5 -i0.2 -W1 10.0.0.2' >/dev/null 2>&1) & x h3 "timeout 4 tcpdump -ni eth0 'icmp[icmptype]=icmp-echo' 2>/dev/null" | grep -c '10.0.0.1 > 10.0.0.2'; }
  n=$(thirdh)
  t "hub: a third machine sees the others' traffic ($n packets)" test "$n" -ge 4
  ;;
gateway)
  sw g; slirpvde -s "$W/g" -dhcp </dev/null >"$W/slirp.log" 2>&1 & sleep 0.5
  mk m "$BASE" && plug m eth0 g; x m 'ip link set eth0 up'
  t "world gateway: a DHCP lease from slirpvde" x m 'timeout 30 dhclient -1 -v eth0 && ip -4 addr show eth0 | grep -q "inet 10.0.2."'
  info "$(x m 'ip -4 -br addr show eth0; ip route | head -1' 2>&1 | tr '\n' ' ')"
  t "world gateway: the machine reaches the Internet" x m 'echo nameserver 10.0.2.3 > /etc/resolv.conf; curl -fsS -m20 -o /dev/null -w "%{http_code}\n" https://github.com/'
  t "apt inside a machine" x m 'timeout 50 apt-get update -q 2>&1 | tail -2 | tee /dev/stderr | grep -q "Reading package lists"'
  ;;
life)
  T=$(date +%s%N); mk m; info "podman run: $(( ($(date +%s%N) - T) / 1000000 )) ms"
  T=$(date +%s%N); for _ in 1 2 3 4 5; do x m true; done; info "podman exec: $(( ($(date +%s%N) - T) / 5000000 )) ms each"
  podman exec -d "${P}m" bash -c 'while :; do date +%s%N > /tmp/tick; sleep 0.1; done'; sleep 0.6
  tick() { podman unshare cat "/proc/$(pid m)/root/tmp/tick"; }
  still() { local a b; podman pause "${P}m" >/dev/null || return 1; a=$(tick); sleep 1; b=$(tick); podman unpause "${P}m" >/dev/null; echo "$a $b"; [[ -n $a && $a == "$b" ]]; }
  t "suspend: a paused machine stands still" still
  moves() { local a b; a=$(tick); sleep 0.6; b=$(tick); echo "$a $b"; [[ -n $a && $a != "$b" ]]; }
  t "resume: it goes on" moves
  x m 'echo hello > /root/mark; mv /etc/motd /root/motd-moved; mkdir /srv/new; useradd tizio; chown tizio /srv/new'
  UP=$(podman inspect -f '{{.GraphDriver.Data.UpperDir}}' "${P}m")
  T=$(date +%s%N)
  t "the disk's changes saved as one file" podman unshare tar --xattrs --xattrs-include='*' --numeric-owner -C "$UP" -cf "$W/state.tar" .
  info "saved state: $(stat -c %s "$W/state.tar" 2>/dev/null) bytes, $(( ($(date +%s%N) - T) / 1000000 )) ms"
  restore() { local u; podman create --name "${P}n" --init --network none --cap-add "$CAPS" ${PODMAN_EXTRA:-} "$FRR" sleep infinity >/dev/null && u=$(podman inspect -f '{{.GraphDriver.Data.UpperDir}}' "${P}n") && podman unshare tar --xattrs --xattrs-include='*' --numeric-owner -C "$u" -xf "$W/state.tar" && podman start "${P}n" >/dev/null; }
  t "a new machine from the saved state" restore
  t "its files, its deletions and its owners are there" x n '[[ $(cat /root/mark) == hello && ! -e /etc/motd && $(stat -c %U /srv/new) == tizio ]]'
  # the machine must not outlive Marionnet: its life hangs on a pipe the parent holds
  mkfifo "$W/life"; (exec 8<>"$W/life"; exec podman run -i --rm --name "${P}o" --init --network none ${PODMAN_EXTRA:-} "$FRR" bash -c 'read -r _' <&8 >/dev/null 2>&1) & o=$!
  until_ok 10 podman exec "${P}o" true >/dev/null
  orphan() { kill -9 $o; for _ in $(seq 40); do podman container exists "${P}o" || return 0; sleep 0.25; done; podman ps -a --filter "name=${P}o"; return 1; }
  t "kill -9 of its parent takes a machine away" orphan
  ;;
scale)
  N=${N:-10}; free0=$(awk '/MemAvailable/{print $2}' /proc/meminfo); sw s
  T=$(date +%s%N); for i in $(seq $N); do (mk m$i && plug m$i eth0 s && addr m$i eth0 10.0.0.$i/24) & done; wait
  ms=$(( ($(date +%s%N) - T) / 1000000 ))
  all_up() { [[ $(podman ps -q --filter "name=^$P" | wc -l) == "$N" ]]; }
  t "$N machines on one switch" all_up
  info "$N machines started and wired in $ms ms, $(( ( free0 - $(awk '/MemAvailable/{print $2}' /proc/meminfo) ) / 1024 )) MB of memory in all"
  t "the first pings the last" until_ok 5 pingok m1 10.0.0.$N 1
  T=$(date +%s%N); podman ps -q --filter "name=^$P" | xargs podman rm -f -t0 >/dev/null 2>&1
  info "$N machines stopped in $(( ($(date +%s%N) - T) / 1000000 )) ms"
  ;;
*) echo "unknown group $G" >&2; exit 2 ;;
esac
