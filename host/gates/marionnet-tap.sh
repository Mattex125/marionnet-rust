#!/bin/bash

# This file is part of Marionnet, a virtual network laboratory
# Copyright (C) 2026  Jean-Vincent Loddo
# Copyright (C) 2026  Université Sorbonne Paris Nord

# This program is free software: you can redistribute it and/or modify
# it under the terms of the GNU General Public License as published by
# the Free Software Foundation, either version 2 of the License, or
# (at your option) any later version.

# This program is distributed in the hope that it will be useful,
# but WITHOUT ANY WARRANTY; without even the implied warranty of
# MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
# GNU General Public License for more details.

# You should have received a copy of the GNU General Public License
# along with this program.  If not, see <http://www.gnu.org/licenses/>.

# ---------------------------------------------------------------------------
# THE ONE PRIVILEGED ENTRY POINT that makes and unmakes the ghost taps.
# It is run as root by Marionnet through sudo, and by nothing else.
#
# --- WHY IT EXISTS: sudo-rs HAS NO WILDCARD ANY MORE ---
#
# Until episode 49 the socle (block a) of marionnet-sudoers.sh granted the six
# `ip' commands directly, and scoped them with globs, because a tap name is
# generated -- "mtap<pid>-<seq>" -- and cannot be written down in advance:
#
#     NOPASSWD: /usr/sbin/ip tuntap add dev mtap* mode tap user <login>
#     NOPASSWD: /usr/sbin/ip link set mtap* *
#     ... four more of the same shape
#
# Ubuntu 26.04 ships sudo-rs as its `sudo', and sudo-rs REFUSES a `*' inside a
# command argument -- the whole file, not the line: `visudo' answers `syntax
# error: wildcards are not allowed in command arguments' six times and installs
# nothing (measured on Kubuntu 26.04, 2026-09-09). The only form it still admits
# is a `*' as the LAST argument, meaning "zero or more arguments follow".
#
# There is no way to write those six rules without an inner glob, so the glob
# had to leave the sudoers file. It leaves it the way the repository already
# solves this class of problem (marionnet-dnsmasq.sh, episode 10c;
# marionnet-ipv6.sh, episode 11; marionnet-tun-device.sh, episode 40): a small
# door whose SUBCOMMAND is a literal word, so the sudoers rule is `<door> <verb>
# *' -- literal but for the trailing star -- and whose arguments are validated
# HERE, in root, where the check is opposable.
#
# The three constants that used to be spelled out in the sudoers rule (the tap
# naming scheme, the host address of the ghost network, the ghost network
# prefix) are therefore written HERE. They are not in the caller's hands, and
# they are not in a file the caller can edit: this script is installed root-owned
# and unwritable, which marionnet-sudoers.sh verifies before granting anything
# (root_owned_all_the_way) -- a NOPASSWD rule naming a script its caller can
# replace is a root shell for that caller.
#
# --- WHAT IT GRANTS, SAID PLAINLY ---
#
# The right to create a tap NAMED LIKE OURS, owned by the caller, wired either
# to the ghost network (a /32 host route inside 172.23.0.0/16) or to a bridge
# that already exists on this machine; and the right to destroy such a tap.
# Nothing else: no interface of the host can be named here, no address outside
# the ghost network can be routed, and no bridge can be created.
#
# It is NARROWER than the six rules it replaces. Two grants that were there
# before are gone:
#
#   * `ip link set mtap* *' accepted any trailing words -- `master <anything>'
#     included, on any bridge or none. Here the bridge must exist AND be a
#     bridge;
#   * the tap owner was a rule argument, and a GROUP principal could not name a
#     login, so the rule degenerated to `user *': a member could create a tap
#     owned by somebody else. Here the owner is not an argument at all -- it is
#     read from SUDO_UID. A caller can only ever give a tap to themselves.
#
# --- THE CONTRACT WITH bin/tap_provider.ml ---
#
#   create-ghost   <tap> <ip42>    make <tap>, give it the host address, bring it
#                                  up, and route <ip42>/32 through it.
#   create-bridged <tap> <bridge>  make <tap>, promisc, up, enslaved to <bridge>.
#   delete         <tap>           destroy the link (its address and route with it).
#   probe                          a no-op that costs nothing and answers the only
#                                  question the caller has: "does sudo let me
#                                  through without a password?".
#
#   exit status  0 on success. On failure, the exit status of the `ip' command
#                that failed, and ITS OWN WORDS on stderr, copied verbatim.
#
# That last point is not a detail: tap_provider.ml READS those words
# (`unavailability_of_error') to tell a missing /dev/net/tun from a refusal of
# sudo. Prefixing them, translating them or replacing them by a cause we know how
# to phrase is exactly the defect of episode 48. For the same reason the language
# is frozen below: a cause is recognised by the words of the tool, so the tool
# must always speak the same language.
#
# Nothing is sourced -- not even bashbricks: a door runs as root, and what it
# reads at run time is part of what it grants. No environment variable is read
# except SUDO_UID, and no path is ever accepted from the caller.
# ---------------------------------------------------------------------------

set -euo pipefail

# A diagnostic that READS a tool must freeze the tool's language (episode 48):
# LC_ALL alone leaves a French sudo French, LANGUAGE overrides it for gettext.
export LC_ALL=C
export LANGUAGE=

TOOL=$(basename "$0")

# --- Constants. The whole point of this script: they are here, not in sudoers,
# --- and not in the caller's hands. Kept in step with bin/tap_provider.ml
# --- (tap_prefix, max_tap_name_length, eth42_host_address, ghost_network_prefix).

TAP_PREFIX=mtap
MAX_TAP_NAME_LENGTH=15
ETH42_HOST_ADDRESS=172.23.0.254
GHOST_NETWORK_PREFIX=172.23.

# The probe interface. Deliberately NOT of the form the taps take, so that it can
# never designate a real one: `ip tuntap del' on a name that does not exist is a
# successful no-op, which is what makes it a probe with no side effect at all.
PROBE_TAP=${TAP_PREFIX}probe

# Same candidate list as bin/scripts/marionnet-sudoers.sh and bin/tap_provider.ml.
# Here the path is free -- sudoers names THIS script, not `ip' -- but the list is
# shared so that a machine where the three agree keeps agreeing.
IP_BINARY_CANDIDATES=(/usr/sbin/ip /sbin/ip /usr/bin/ip /bin/ip)

function die {
  echo "$TOOL: $*" 1>&2
  exit 1
}

function ip_binary {
  local candidate
  for candidate in "${IP_BINARY_CANDIDATES[@]}"; do
    [[ -x $candidate ]] && { echo "$candidate"; return 0; }
  done
  die "no iproute2 \`ip' found (looked for: ${IP_BINARY_CANDIDATES[*]})"
}

IP=$(ip_binary)

# run_ip ARGS...: run `ip ARGS' and, on failure, copy ITS OWN output to stderr,
# unchanged, and exit with ITS OWN status. See the header: the caller recognises
# causes by these words. On success the output is kept silent -- `ip' says nothing
# useful when it works, and a door is not a place to be chatty.
function run_ip {
  local output status=0
  output=$("$IP" "$@" 2>&1) || status=$?
  if (( status != 0 )); then
    [[ -n $output ]] && echo "$output" 1>&2
    exit $status
  fi
  return 0
}

# run_ip_quietly ARGS...: for the undo path only, where a second failure must not
# hide the first one's words.
function run_ip_quietly {
  "$IP" "$@" >/dev/null 2>&1 || true
}

# --- Validation. Everything below runs in root, which is the only place where a
# --- check is worth anything: a check made by the caller is a check the caller
# --- can skip.

function require_root {
  [[ $(id -u) = 0 ]] || die "must be run as root (through sudo, by Marionnet)"
}

# The login the tap is given to. NOT an argument: sudo tells us who called, and
# that is the only owner this door will ever accept.
function caller_login {
  local uid=${SUDO_UID:-} login
  [[ $uid =~ ^[0-9]+$ ]] || die "SUDO_UID is not set: this door is meant to be reached through sudo"
  login=$(getent passwd "$uid" | cut -d: -f1) || true
  [[ -n ${login:-} ]] || die "no account has the uid $uid"
  echo "$login"
}

# Our naming scheme, verbatim from tap_provider.ml (`our_tap_regexp'): the pid is
# what makes the garbage collection of orphan taps exact, so a name that does not
# carry one is not a tap of ours and this door has no business touching it.
function validate_tap_name {
  local tap=$1
  [[ $tap =~ ^${TAP_PREFIX}[0-9]+-[0-9]+$ ]] ||
    die "'$tap' is not a Marionnet tap name (expected ${TAP_PREFIX}<pid>-<seq>)"
  (( ${#tap} <= MAX_TAP_NAME_LENGTH )) ||
    die "'$tap' is longer than the $MAX_TAP_NAME_LENGTH characters an interface name may have"
}

# An address of the ghost network, and nothing else: this is what bounds the ONE
# route this door can add. tap_provider.ml refuses the same thing before calling
# (make_eth42_tap), but a check made outside root is a wish, not a guard.
function validate_ghost_address {
  local address=$1 octet
  [[ $address = ${GHOST_NETWORK_PREFIX}* ]] ||
    die "refusing to route $address: outside the ${GHOST_NETWORK_PREFIX}0.0/16 ghost network"
  [[ $address =~ ^[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}$ ]] ||
    die "'$address' is not an IPv4 address"
  for octet in ${address//./ }; do
    (( 10#$octet <= 255 )) || die "'$address' is not an IPv4 address"
  done
}

# The bridge must already BE a bridge on this machine. The rule this door
# replaces (`ip link set mtap* *') asked nothing of the sort: it accepted
# `master <anything>'. Creating bridges is block (b)/(c) business, never the
# socle's.
function validate_bridge {
  local bridge=$1 line name
  [[ $bridge =~ ^[A-Za-z0-9_.:-]{1,15}$ ]] ||
    die "'$bridge' is not a plausible interface name"
  while read -r line; do
    # "3: br0: <BROADCAST,MULTICAST,UP> mtu 1500 ..." -- and a name may be
    # displayed as "name@parent".
    name=${line#*: }
    name=${name%%:*}
    name=${name%%@*}
    [[ $name = "$bridge" ]] && return 0
  done < <("$IP" -o link show type bridge 2>/dev/null)
  die "'$bridge' is not an existing bridge on this machine"
}

# --- The four verbs

# The daemon's contract, verbatim, in iproute2 syntax (it used to live in
# tap_provider.ml `make_eth42_tap'; the route needs the link up, hence the order).
# Coming here as one call rather than four is what makes it atomic: a sequence
# interrupted half-way now cleans up on the spot, in root, instead of leaving the
# caller to notice.
function do_create_ghost {
  local tap=$1 ip42=$2 login
  validate_tap_name "$tap"
  validate_ghost_address "$ip42"
  login=$(caller_login)
  run_ip tuntap add dev "$tap" mode tap user "$login"
  # From here on the tap exists: any failure must leave nothing half-built.
  trap 'run_ip_quietly link del "$tap"' EXIT
  run_ip addr add "$ETH42_HOST_ADDRESS/32" dev "$tap"
  run_ip link set "$tap" up
  run_ip route add "$ip42/32" dev "$tap"
  trap - EXIT
}

# Same, for a tap wired to a bridge (tap_provider.ml `make_bridge_tap'): promisc
# and up like the daemon's `ifconfig 0.0.0.0 promisc up', then enslaved like its
# `brctl addif'.
function do_create_bridged {
  local tap=$1 bridge=$2 login
  validate_tap_name "$tap"
  validate_bridge "$bridge"
  login=$(caller_login)
  run_ip tuntap add dev "$tap" mode tap user "$login"
  trap 'run_ip_quietly link del "$tap"' EXIT
  run_ip link set "$tap" promisc on
  run_ip link set "$tap" up
  run_ip link set "$tap" master "$bridge"
  trap - EXIT
}

# Destroying the link destroys its address and its route with it. No ownership
# check beyond the naming scheme, on purpose: purging the taps left over by a
# CRASHED instance (tap_provider.ml `purge_orphan_taps') is exactly the case
# where the creator is gone.
function do_delete {
  local tap=$1
  validate_tap_name "$tap"
  run_ip link del "$tap"
}

# The probe. `ip tuntap del' on a name that exists nowhere returns 0 and creates
# nothing, and it is covered by the same sudoers rule as the rest -- so it asks
# the exact question ("can I get through sudo without a password?") at no cost
# and with no side effect. Two tempting probes that DON'T work are documented in
# tap_provider.ml: `sudo -n -l' answers a different question, and the sudoers
# file itself is unreadable (0440 root:root).
function do_probe {
  run_ip tuntap del dev "$PROBE_TAP" mode tap
}

function usage {
  cat 1>&2 <<EOF
Usage: $TOOL create-ghost   TAP ADDRESS   # tap + ${ETH42_HOST_ADDRESS}/32 + up + route ADDRESS/32
       $TOOL create-bridged TAP BRIDGE    # tap + promisc + up + master BRIDGE
       $TOOL delete         TAP           # destroy the link, its address and its route
       $TOOL probe                        # no-op: answers "does sudo let me through?"

TAP must be named ${TAP_PREFIX}<pid>-<seq>, ADDRESS must be inside the
${GHOST_NETWORK_PREFIX}0.0/16 ghost network, and BRIDGE must already be a bridge on this
machine. The tap owner is never an argument: it is the account sudo says called.

Run as root through sudo, by Marionnet. The sudoers rule that grants it names a
literal subcommand and a trailing star -- the only shape sudo-rs still admits.
EOF
}

case "${1:-}" in
  create-ghost)   (( $# == 3 )) || { usage; die "create-ghost: takes TAP and ADDRESS, got $(( $# - 1 )) argument(s)"; }
                  require_root; do_create_ghost "$2" "$3" ;;
  create-bridged) (( $# == 3 )) || { usage; die "create-bridged: takes TAP and BRIDGE, got $(( $# - 1 )) argument(s)"; }
                  require_root; do_create_bridged "$2" "$3" ;;
  delete)         (( $# == 2 )) || { usage; die "delete: takes TAP, got $(( $# - 1 )) argument(s)"; }
                  require_root; do_delete "$2" ;;
  probe)          (( $# == 1 )) || { usage; die "probe: takes no argument, got $(( $# - 1 ))"; }
                  require_root; do_probe ;;
  -h|--help)      usage ;;
  *)              usage; die "unknown or missing subcommand '${1:-}'" ;;
esac
