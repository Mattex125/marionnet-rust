#!/bin/bash
# marionnet-container-init — the init of a machine that is a container (marionnet-rs).
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
#
# Deposited in the machine's hostfs by marionnet-container, which runs it as process 1. It
# plays the part that the image's init and uml/guest/marionnet-relay play in a User-Mode
# Linux guest: the names of the machine, then the scripts Marionnet deposits in the hostfs
# (the startup configuration among them), sourced in the same order, with the same
# variables; at the end, the hooks those scripts leave in /etc/rc0.d. The network cards are
# plugged and configured from outside, before the scripts run.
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

case ${1:-init} in

init)
  exec </dev/null >>$H/container-boot.log 2>&1
  stopping=
  trap 'stopping=yes' TERM
  # Podman mounts these over the image's own: without the mounts, what is written in them
  # is on the machine's disk, and is saved with it
  for f in hostname hosts resolv.conf; do umount "/etc/$f" 2>/dev/null; done
  # `poweroff` and its names talk to an init that is not here: the image's, if any, give way
  mkdir -p /usr/local/sbin
  for f in poweroff halt shutdown; do
    [[ ! -e /usr/local/sbin/$f ]] || continue
    printf '#!/bin/sh\nkill -TERM 1\n' > "/usr/local/sbin/$f"
    chmod 755 "/usr/local/sbin/$f"
  done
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
  timeout 60 bash "$0" stop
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
