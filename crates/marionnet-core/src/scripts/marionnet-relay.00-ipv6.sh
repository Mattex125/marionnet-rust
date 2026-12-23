#!/bin/bash
# marionnet-relay.00-ipv6 — the cards that have an IPv6 address and no IPv4 one (marionnet-rs).
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
#
# The relay of the older guest images gives such a card its address and leaves it down: only an
# IPv4 address brings a card up there (the relay of the newer ones says `up' for both). Marionnet
# puts this file in the hostfs of a guest with such a card and such an image; the relay sources
# it after the configuration of the network and before the user's startup configuration.
(
  for ((n = 0; n < ethernet_interfaces_no; n++)); do
    ipv4=ipv4_address_eth$n ipv6=ipv6_address_eth$n gateway=ipv6_gateway_eth$n
    [[ -n ${!ipv6} && -z ${!ipv4} ]] || continue
    ! ifconfig eth$n | grep -qw UP || continue
    ifconfig eth$n up
    # it was refused: a card that is down reaches nothing
    [[ -z ${!gateway} ]] || route -A inet6 add default gw ${!gateway} eth$n
  done
)
