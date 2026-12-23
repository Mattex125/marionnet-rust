#!/bin/bash
# marionnet-container-init — the init of a machine that is a container (marionnet-rs).
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
#
# Deposited in the machine's hostfs by marionnet-container, which runs it as process 1. It
# plays the part that the image's init and uml/guest/marionnet-relay play in a User-Mode
# Linux guest: the names of the machine, then the scripts Marionnet deposits in the hostfs
# (the startup configuration among them), sourced in the same order, with the same
# variables; at the end, the hooks those scripts leave in /etc/rc0.d, then the time for every
# program to end. The network cards are plugged and configured from outside, before the scripts
# run.
#
#   marionnet-container-init init       process 1: lives until SIGTERM (a Stop, `poweroff`)
#   marionnet-container-init relay      Marionnet's scripts, in a process of their own: an
#                                       `exit` in the student's does not end the machine
#   marionnet-container-init services   a router's daemons
#   marionnet-container-init stop       the shutdown

H=/mnt/hostfs
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

append_line_if_needed() {
  grep -qxF -- "$1" "$2" 2>/dev/null || echo "$1" >> "$2"
}

# stand_in NAME: a program of ours (its text on the standard input) that comes before the
# image's own of that name; one of the user's stays
stand_in() {
  mkdir -p /usr/local/sbin
  [[ -e /usr/local/sbin/$1 ]] || { cat > "/usr/local/sbin/$1" && chmod 755 "/usr/local/sbin/$1"; }
}

# What a machine without any privilege on this computer has to ask in another way.
stand_ins() {
  local f v ip
  # `poweroff` and its names talk to an init that is not here
  for f in poweroff halt shutdown; do
    stand_in $f <<< $'#!/bin/sh\nkill -TERM 1'
  done
  # `ip tunnel` wants a device (tunl0, gre0, sit0) that comes with a module of the kernel:
  # asked in this way, the kernel loads it only for the administrator of the computer; asked
  # by `ip link`, for anybody
  ip=$(PATH=/usr/sbin:/usr/bin:/sbin:/bin command -v ip) && stand_in ip <<END
#!/bin/sh
# Marionnet: makes the kernel load what "ip tunnel" needs, then runs the real ip
case " \$* " in
  *" tu"*" ipip "*) k=ipip ;;
  *" tu"*" gre "*) k=gre ;;
  *" tu"*" sit "*) k=sit ;;
  *" tu"*" ip6gre "*) k=ip6gre ;;
  *" tu"*" ip6ip6 "* | *" tu"*" ipip6 "*) k=ip6tnl ;;
  *) exec $ip "\$@" ;;
esac
$ip link add marionnet0 type \$k 2>/dev/null && $ip link del marionnet0
exec $ip "\$@"
END
  # the old iptables, where the kernel has it not: the new one gives the same rules
  for v in ip ip6; do
    [[ ! -e /proc/net/${v}_tables_names ]] || continue
    for f in "" -save -restore; do
      ! command -v ${v}tables-nft$f >/dev/null ||
        stand_in ${v}tables-legacy$f <<< $'#!/bin/sh\nexec '"${v}tables-nft$f"$' "$@"'
    done
  done
}

# As the init of any machine before it halts: every program is told to end, and has ten seconds
# for it (a database writes what it has in memory). A shell in a terminal does not listen to
# that: it is told that its terminal is gone.
end_the_programs() {
  local p stat i
  [[ $$ == 1 ]] || return
  kill -TERM -1
  for p in /proc/[0-9]*; do
    read -r stat < "$p/stat" || continue
    set -- ${stat##*) }
    # what comes after the name; the fifth word is the terminal, or 0
    [[ $5 == 0 ]] || kill -HUP "${p#/proc/}"
  done
  # those that somebody had suspended hear it only now
  kill -CONT -1
  for ((i = 0; i < 100; i++)); do
    set -- /proc/[0-9]*
    (($# > 1)) || break
    sleep 0.1
  done
}

case ${1:-init} in

init)
  exec </dev/null >>$H/container-boot.log 2>&1
  stopping=
  trap 'stopping=yes' TERM
  # Podman mounts these over the image's own: without the mounts, what is written in them
  # is on the machine's disk, and is saved with it
  for f in hostname hosts resolv.conf; do umount "/etc/$f" 2>/dev/null; done
  stand_ins
  # wait until the network cards are there and configured
  read -r _ < $H/container.plugged
  rm -f $H/container.plugged
  (
    bash "$0" relay
    bash "$0" services
    : > /run/marionnet-booted
  ) &
  while [[ -z $stopping ]]; do
    sleep infinity &
    wait $!
  done
  # the two together take less than marionnet-container waits before it kills the machine
  timeout 50 bash "$0" stop
  end_the_programs 2>/dev/null
  ;;

relay)
  # the words of the kernel's command line that a guest's scripts can read
  source $H/container-parameters
  [[ $debug_mode != true ]] || set -x
  echo "$hostname" > /etc/hostname
  [[ -s /etc/hosts ]] || printf '127.0.0.1\tlocalhost\n::1\tlocalhost ip6-localhost ip6-loopback\n' > /etc/hosts
  append_line_if_needed "127.0.0.1 $hostname" /etc/hosts
  echo "$hostname" > $H/GUESTNAME
  export HOSTFS_MOUNTED=yes
  source $H/boot_parameters
  relays=("$H"/marionnet-relay*) next=0
  source_the_relays() {
    local i
    while ((next < ${#relays[@]})); do
      i=${relays[next++]}
      echo "Source-ing $i ..."
      source "$i"
    done
  }
  # an `exit` in the student's script skips the rest of that script, not the others
  trap source_the_relays EXIT
  source_the_relays
  ;;

services)
  source $H/container-parameters
  # those that have a configuration: the ones selected in Marionnet
  if [[ $guestkind == router ]]; then
    chown -R quagga:quagga /etc/quagga
    for d in zebra ripd ripngd ospfd ospf6d bgpd isisd; do
      [[ ! -e /etc/quagga/$d.conf ]] || /etc/init.d/$d start
    done
  fi
  ;;

stop)
  source $H/container-parameters
  for i in /etc/rc0.d/K*marionnet*; do
    [[ ! -x $i ]] || "$i" stop
  done
  [[ ! -x /etc/init.d/S99marionnet-kathara ]] || /etc/init.d/S99marionnet-kathara stop
  # as uml/guest/marionnet-relay: the name may change while the machine is off
  if grep -qxF -- "127.0.0.1 $hostname" /etc/hosts 2>/dev/null; then
    hosts=$(grep -vxF -- "127.0.0.1 $hostname" /etc/hosts)
    printf '%s\n' "$hosts" > /etc/hosts
  fi
  sync
  ;;

esac
