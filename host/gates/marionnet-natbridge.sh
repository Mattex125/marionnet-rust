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
# The "automatic private NAT bridge" of the `modernisation-world-bridge' work-
# stream (option A of docs/modernisation-world-bridge.md § 2.1): a bridge that
# Marionnet creates and destroys entirely by itself, giving its virtual machines
# access to the Internet WITHOUT EVER TOUCHING THE HOST INTERFACE. That is what
# makes the setup barrier disappear: until now an admin had to create
# MARIONNET_BRIDGE by hand, enslave the physical card and move the host address
# onto the bridge -- the last two being destructive (useful-scripts/prepare_bridge.sh,
# retired from the source tree on 2026-08-23 and archived outside git).
#
# THIS SCRIPT IS THE IMPLEMENTATION, NOT A PROOF OF CONCEPT (it was one, at
# episode 2, under the name marionnet-natbridge-poc.sh in useful-scripts/). The
# OCaml side does NOT reimplement any of it: bin/nat_bridge_host.ml runs this command
# and reads its JSON. One sequence of `ip' and `iptables' calls, one source of
# truth -- including for the privileged command list, which
# `print-privileged-commands' publishes and bin/scripts/marionnet-sudoers.sh
# derives its rule from.
# The same file answers whether that rule is actually GRANTED here
# (`check-privileges'), which is what Marionnet asks before offering to install
# it: the list and the probe must not drift apart either.
#
# Since episode 50 the script has TWO halves, and the file is read as such: the
# unprivileged one, everything below the door, which decides and reports; and the
# DOOR itself -- `marionnet-natbridge.sh priv <verb> ...' -- which is the only
# thing sudo ever grants, and the only thing that runs as root. Its header, a few
# dozen lines down, says why (in one word: sudo-rs). Nothing between the two: the
# unprivileged half runs no privileged command of its own any more.
#
# --- THE OUTPUT CONTRACT (what the OCaml caller relies on) ---
#
#   stdout : EXACTLY ONE JSON object, on ONE line, on EVERY exit path, success
#            or failure. Nothing else is ever written there.
#   stderr : the human trace -- every privileged command is echoed before being
#            run. A tool that hides what it does to the host is worthless.
#            Never parsed.
#   status : 0 on success, non-zero on failure. The JSON also carries a symbolic
#            error code, because an `exit 1' does not say WHY.
#
# --- TRANSACTION ---
#
# Every successful mutating step pushes its own inverse on an undo stack. Any
# failure (including a signal, or an unexpected error caught by `trap ... ERR')
# unwinds that stack in LIFO order, and the report says honestly what could NOT
# be undone (`leftovers'), instead of claiming a clean rollback.
#
# --- WHY `set -eo pipefail' AND NOT `set -u' ---
#
# bashbricks is not nounset-clean (measured 2026-08-15 and again 2026-08-16:
# sourcing it under `set -u' aborts the shell at __bb_REPLACE_REFS, and ~59
# `local __bb_X' declarations are later tested as bare ${__bb_X}; the skill
# use-bashbricks documents this in gotchas.md § 13). So `set -u' is out.
# It is not the loss it looks like: `set -u' does NOT protect against the
# variable that is SET BUT EMPTY, which is precisely how a filtered command
# turns into a wildcard. The real guard is the explicit validator -- here
# require_pid / require_subnet / require_bridge, which every destructive
# command is preceded by, and whose regexps are anchored.
#
# --- THE DHCP SERVICE (--dhcp, episode 10c) ---
#
# `--dhcp' adds a dnsmasq bound to the bridge alone, handing out .100-.200 of
# the /24 and answering DNS for the guests -- the very service world_gateway
# already offered, and whose absence was the last difference between the two
# ways of reaching the Internet. It is OPTIONAL: without the flag not a single
# byte changes, and a teacher may still want guests configured by hand.
#
# dnsmasq is NOT started from here: it is started by marionnet-dnsmasq.sh, a
# deliberately tiny script which is the ONLY thing sudo grants for it. Read its
# header for the reason (in short: a sudoers wildcard argument swallows extra
# words, so a `dnsmasq ... --pid-file=* ...' rule would let anyone add
# `--dhcp-script=/tmp/evil' and run code as root). Stopping it, on the other
# hand, needs no privilege at all and is done here: dnsmasq drops to the calling
# user, so a plain TERM by pid is enough.
#
# --- IPv6 (--ipv6 / --radvd, episode 11) ---
#
# It used to say here: "what is deliberately NOT here: IPv6". It is here now,
# and in the same shape as the IPv4 half -- an address on the bridge, NAT to the
# outside, and a server that configures the guests -- because the same dnsmasq
# can send Router Advertisements (`--enable-ra'), so there is no radvd to install
# and no second daemon to supervise.
#
# Three things make it NOT a mere transposition of the IPv4 legs:
#
#   * IPv6 forwarding is not per-interface: turning it on makes the WHOLE host a
#     router, and a router ignores the advertisements it receives. Left alone,
#     the host would silently lose its own IPv6 default route minutes later. So a
#     second privileged door, marionnet-ipv6.sh, raises accept_ra to 2 at the
#     same time and remembers what it overwrote. It takes NO argument, which is
#     what lets its sudoers lines be entirely literal.
#   * that door is SHARED by every NAT bridge of this host, so it is released
#     only when the last of them goes (see ipv6_gate_release), and by `gc' after
#     a crash.
#   * everything IPv6 is conditioned on this host HAVING IPv6 -- a global address
#     and a default route. Without them the whole support is skipped, with the
#     warning E_NO_IPV6_UPLINK: handing the guests a default router that cannot
#     route anywhere would be a lie, and the dialog that offers all this greys
#     its three fields out for exactly the same reason. `check-ipv6' is the one
#     place that answers the question, for the dialog as for `up'.
#
# Naming and lifetime follow Tap_provider (bin/tap_provider.ml): every artefact
# carries the pid of the process that owns it -- the bridge is `mnbr<pid>' and
# every iptables rule carries the comment `marionnet-natbridge:mnbr<pid>' -- so
# `gc' can recognise, and only then remove, what a dead process left behind. The
# owner pid is NOT this script's pid (the script exits, the bridge must outlive
# it): it defaults to the caller's, and Marionnet passes its own with --owner-pid.
#
# --- SEVERAL BRIDGES FOR ONE PROCESS (--instance) ---
#
# Since episode 7 of the work-stream the NAT bridge is a COMPONENT of the virtual
# network, and a user may put down two of them: two components must then be two
# separate private networks, each with its own /24. One pid therefore owns N
# bridges, distinguished by an instance number: `mnbr<pid>-<n>', on the exact
# pattern of the taps (`mtap<pid>-<n>'). Without --instance the name stays
# `mnbr<pid>', unsuffixed, so everything written before this episode keeps
# working unchanged.
#
# Two consequences worth knowing:
#   * an interface name may not exceed IFNAMSIZ-1 = 15 characters, which
#     require_bridge enforces (a 7-digit pid leaves room for 3 digits of
#     instance);
#   * `mnbr123' is a PREFIX of `mnbr123-1', so a tag must never be looked up with
#     a plain substring match -- see tagged_rules_exist.
# ---------------------------------------------------------------------------

TOOL=$(basename "$0")

# --- Constants. BRIDGE_PREFIX and TAG_PREFIX are part of the contract with
# --- bin/nat_bridge_host.ml and with the sudoers rule: do not change them alone.
# --- They are defined HERE, above everything else, because the door below is
# --- made of them and runs before the rest of this file exists.

BRIDGE_PREFIX=mnbr
TAG_PREFIX=marionnet-natbridge

# ---------------------------------------------------------------------------
# THE DOOR -- `marionnet-natbridge.sh priv <verb> [args]' (episode 50)
#
# --- WHY IT EXISTS: sudo-rs HAS NO WILDCARD ANY MORE ---
#
# Until episode 50 block (b) of marionnet-sudoers.sh granted the twenty-odd `ip',
# `iptables' and `sysctl' commands below directly, and scoped them with globs,
# because a bridge is named after a pid -- `mnbr<pid>[-<instance>]' -- and its
# /24 is chosen at run time:
#
#     NOPASSWD: /usr/sbin/ip addr add *.1/24 dev mnbr*
#     NOPASSWD: /usr/sbin/iptables -t nat -A POSTROUTING -s *.0/24 ! -o mnbr* ...
#
# Ubuntu 26.04 ships sudo-rs as its `sudo', and sudo-rs REFUSES a `*' inside a
# command argument -- and rejects THE WHOLE FILE, not the line (measured on
# Kubuntu 26.04, 2026-09-09, episode 49: `syntax error: wildcards are not allowed
# in command arguments'). The only form it still admits is a `*' as the LAST
# argument, meaning "zero or more arguments follow".
#
# So the glob leaves the sudoers file the way this repository already solves that
# class of problem (marionnet-dnsmasq.sh, episode 10c; marionnet-ipv6.sh, episode
# 11; marionnet-tun-device.sh, episode 40; marionnet-tap.sh, episode 49): a door
# whose SUBCOMMAND is a literal word, so the sudoers rule reads `<door> priv
# <verb> *' -- literal but for the trailing star -- and whose arguments are
# validated HERE, in root, where the check is opposable.
#
# --- WHY THE DOOR IS THIS FILE AND NOT A NEW ONE ---
#
# The bridge naming scheme, the tag prefix and the shape of every rule are the
# contract this script already holds (and publishes with
# `print-privileged-commands'). A separate door would have to repeat all three,
# and two copies of a contract are one contract too many.
#
# The price is a discipline, and it is not negotiable: `priv' is handled HERE,
# before anything else in this file runs -- before bashbricks is sourced, before
# the shell options and the traps, before a single state file is looked at. A
# door runs as root, and WHAT IT READS AT RUN TIME IS PART OF WHAT IT GRANTS: it
# therefore sources nothing, reads no environment variable, accepts no path from
# its caller, and resolves the binaries it runs from its own list of absolute
# candidates. Everything below this block belongs to the unprivileged half of the
# script and is never reached in `priv' mode.
#
# --- WHAT IT GRANTS, SAID PLAINLY ---
#
# The right to make, address, raise and destroy a bridge NAMED LIKE OURS; to add
# and remove the three NAT/forwarding rules OF THAT BRIDGE, on either family,
# every one of them carrying OUR comment; to turn IPv4 forwarding on and off; and
# to read the firewall (`save4'/`save6'). Nothing else: no interface of the host
# can be named here, and no rule that is not tagged can be touched.
#
# It is NARROWER than the rules it replaces, in one way worth naming: the tag was
# an ARGUMENT of the old rules (`--comment marionnet-natbridge:mnbr*'), so a
# caller could write anything the glob accepted after the prefix. Here the tag is
# not an argument at all -- it is computed from the bridge name, which is itself
# validated. Two constants of the sudoers file (the bridge pattern, the tag
# prefix) thus become two constants of a root-owned script, which
# marionnet-sudoers.sh verifies is untouchable before granting anything
# (root_owned_all_the_way): a NOPASSWD rule naming a script its caller can
# replace is a root shell for that caller.
#
# --- THE CONTRACT WITH THE UNPRIVILEGED HALF ---
#
#   link-add|link-del|link-up|link-down <BR>
#   addr-add|addr-del                   <BR> <NET>      NET = a /24 prefix, `a.b.c'
#   forward-on|forward-off                              net.ipv4.ip_forward
#   nat-add|nat-del                     <BR> <NET>
#   fwd-out-add|fwd-out-del             <BR>
#   fwd-in-add|fwd-in-del               <BR>
#   save4                                               iptables-save (read only)
#   addr6-add|addr6-del                 <BR> <A6>       A6  = <prefix>::1/64
#   nat6-add|nat6-del                   <BR> <P6>       P6  = <prefix>::
#   fwd6-out-add|fwd6-out-del           <BR>
#   fwd6-in-add|fwd6-in-del             <BR>
#   save6                                               ip6tables-save (read only)
#
#   exit status  that of the command actually run; ITS OWN WORDS on stderr,
#                copied verbatim. Episode 48: a cause is recognised by the words
#                of the tool, so the tool must always speak the same language --
#                hence the frozen locale below.
# ---------------------------------------------------------------------------

if [[ ${1:-} = priv ]]; then

 set -euo pipefail
 export LC_ALL=C
 export LANGUAGE=

 function door_die { echo "$TOOL: $*" 1>&2; exit 2; }

 function door_require_root {
  [[ $(id -u) = 0 ]] || door_die "this door must be run as root (through sudo)"
 }

 # The same probing discipline as resolve_binaries below, written again because
 # that one belongs to the unprivileged half and lives after bashbricks.
 function door_binary {
  local candidate
  for candidate in "$@"; do
    if [[ -x $candidate ]]; then echo "$candidate"; return 0; fi
  done
  door_die "none of $* is executable (missing package?)"
 }

 # A bridge of OURS, and nothing else: the pid, the optional instance, and the
 # length an interface name may not exceed (IFNAMSIZ-1 = 15).
 function door_validate_bridge {
  [[ $1 =~ ^${BRIDGE_PREFIX}[0-9]+(-[0-9]+)?$ ]] \
    || door_die "not a Marionnet NAT bridge name: '$1'"
  (( ${#1} <= 15 )) || door_die "interface name too long: '$1'"
 }

 # A /24 prefix, `a.b.c', every byte in range. The host side (.1) and the network
 # (.0/24) are built HERE, so no address outside that /24 can be named.
 function door_validate_subnet {
  local octet
  [[ $1 =~ ^[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}$ ]] \
    || door_die "not a /24 prefix: '$1'"
  for octet in ${1//./ }; do
    (( octet <= 255 )) || door_die "not a /24 prefix: '$1'"
  done
 }

 # <prefix>::1/64 -- the only IPv6 address this script ever puts on a bridge.
 function door_validate_address6 {
  [[ $1 =~ ^([0-9a-fA-F]{1,4}:){1,6}:1/64$ ]] \
    || door_die "not a Marionnet bridge IPv6 address (<prefix>::1/64): '$1'"
 }

 # <prefix>:: -- the network of that address, `/64' appended here.
 function door_validate_prefix6 {
  [[ $1 =~ ^([0-9a-fA-F]{1,4}:){1,7}:$ ]] \
    || door_die "not a Marionnet bridge IPv6 prefix (<prefix>::): '$1'"
 }

 function door_usage {
  cat 1>&2 <<EOF
Usage: $TOOL priv VERB [ARG...]   # the privileged half, run as root through sudo
Verbs: link-add|link-del|link-up|link-down BR
       addr-add|addr-del BR NET      nat-add|nat-del BR NET
       fwd-out-add|fwd-out-del BR    fwd-in-add|fwd-in-del BR
       forward-on|forward-off        save4 | save6
       addr6-add|addr6-del BR A6     nat6-add|nat6-del BR P6
       fwd6-out-add|fwd6-out-del BR  fwd6-in-add|fwd6-in-del BR
EOF
  exit 2
 }

 door_verb=${2:-}
 shift 2 2>/dev/null || door_usage
 [[ -n $door_verb ]] || door_usage
 door_require_root

 # Arity is checked before anything is resolved or run: a verb of this door takes
 # EXACTLY the arguments listed above, never "at least".
 case $door_verb in
   link-add|link-del|link-up|link-down|\
   fwd-out-add|fwd-out-del|fwd-in-add|fwd-in-del|\
   fwd6-out-add|fwd6-out-del|fwd6-in-add|fwd6-in-del)
     (( $# == 1 )) || door_die "$door_verb takes exactly one argument"
     door_validate_bridge "$1" ;;
   addr-add|addr-del|nat-add|nat-del)
     (( $# == 2 )) || door_die "$door_verb takes exactly two arguments"
     door_validate_bridge "$1"; door_validate_subnet "$2" ;;
   addr6-add|addr6-del)
     (( $# == 2 )) || door_die "$door_verb takes exactly two arguments"
     door_validate_bridge "$1"; door_validate_address6 "$2" ;;
   nat6-add|nat6-del)
     (( $# == 2 )) || door_die "$door_verb takes exactly two arguments"
     door_validate_bridge "$1"; door_validate_prefix6 "$2" ;;
   forward-on|forward-off|save4|save6)
     (( $# == 0 )) || door_die "$door_verb takes no argument" ;;
   *) door_die "unknown privileged verb '$door_verb'" ;;
 esac

 # The tag is NOT an argument: it is derived from a bridge name that has just
 # been validated. This is the tightest of the guards -- no rule that Marionnet
 # did not create can be named through this door, in either direction.
 door_tag="$TAG_PREFIX:${1:-}"

 # `-A' or `-D': every verb that appends has a twin that deletes, and they differ
 # by that flag only -- so the flag is read from the verb, once.
 door_op=-A
 case $door_verb in *-del) door_op=-D ;; esac

 # The binary, resolved BEFORE the command is built: a failure here must be the
 # exit of this script (with the missing package named on stderr), not an `exec'
 # of the empty string.
 case $door_verb in
   link-*|addr-add|addr-del|addr6-*)
     door_bin=$(door_binary /usr/sbin/ip /sbin/ip /usr/bin/ip /bin/ip) ;;
   forward-on|forward-off)
     door_bin=$(door_binary /usr/sbin/sysctl /sbin/sysctl /usr/bin/sysctl /bin/sysctl) ;;
   nat-add|nat-del|fwd-out-*|fwd-in-*)
     door_bin=$(door_binary /usr/sbin/iptables /sbin/iptables /usr/bin/iptables) ;;
   save4)
     door_bin=$(door_binary /usr/sbin/iptables-save /sbin/iptables-save /usr/bin/iptables-save) ;;
   nat6-add|nat6-del|fwd6-out-*|fwd6-in-*)
     door_bin=$(door_binary /usr/sbin/ip6tables /sbin/ip6tables /usr/bin/ip6tables) ;;
   save6)
     door_bin=$(door_binary /usr/sbin/ip6tables-save /sbin/ip6tables-save /usr/bin/ip6tables-save) ;;
 esac

 # `exec': the exit status and the words on stderr are those of the command
 # itself, verbatim -- which is what the caller reads (episode 48).
 case $door_verb in
   link-add)    exec "$door_bin" link add "$1" type bridge ;;
   link-del)    exec "$door_bin" link del "$1" ;;
   link-up)     exec "$door_bin" link set "$1" up ;;
   link-down)   exec "$door_bin" link set "$1" down ;;
   addr-add)    exec "$door_bin" addr add "$2.1/24" dev "$1" ;;
   addr-del)    exec "$door_bin" addr del "$2.1/24" dev "$1" ;;
   addr6-add)
     # Before the address, and before dnsmasq exists to advertise anything: a
     # bridge must NOT autoconfigure itself from the advertisements it serves.
     # `marionnet-ipv6.sh enable' raises accept_ra to 2 on `default' -- an IPv6
     # router ignores RAs otherwise, and the host would lose its own route
     # (episode 11 of modernisation-world-bridge) -- so a bridge created after
     # the gate inherits 2 and answers our own advertisements. `if', not `&&':
     # this door runs under `set -e' (see the header on the unprivileged half).
     door_accept_ra=/proc/sys/net/ipv6/conf/$1/accept_ra
     if [[ -w $door_accept_ra ]]; then printf 0 > "$door_accept_ra"; fi
     exec "$door_bin" -6 addr add "$2" dev "$1" nodad ;;
   addr6-del)   exec "$door_bin" -6 addr del "$2" dev "$1" ;;
   forward-on)  exec "$door_bin" -q -w net.ipv4.ip_forward=1 ;;
   forward-off) exec "$door_bin" -q -w net.ipv4.ip_forward=0 ;;
   save4|save6) exec "$door_bin" ;;
   nat-add|nat-del)
     exec "$door_bin" -t nat "$door_op" POSTROUTING -s "$2.0/24" ! -o "$1" \
          -m comment --comment "$door_tag" -j MASQUERADE ;;
   nat6-add|nat6-del)
     exec "$door_bin" -t nat "$door_op" POSTROUTING -s "$2/64" ! -o "$1" \
          -m comment --comment "$door_tag" -j MASQUERADE ;;
   fwd-out-add|fwd-out-del|fwd6-out-add|fwd6-out-del)
     exec "$door_bin" "$door_op" FORWARD -i "$1" ! -o "$1" \
          -m comment --comment "$door_tag" -j ACCEPT ;;
   fwd-in-add|fwd-in-del|fwd6-in-add|fwd6-in-del)
     exec "$door_bin" "$door_op" FORWARD -o "$1" -m conntrack --ctstate RELATED,ESTABLISHED \
          -m comment --comment "$door_tag" -j ACCEPT ;;
 esac
 door_die "internal: verb '$door_verb' accepted but not dispatched"
fi

# --- bashbricks: sourced FIRST, with nounset off (see the header), then the
# --- shell options. The library is installed next to this script
# --- ($PREFIX/share/marionnet/scripts/, and mirrored into $PREFIX/bin/ by the
# --- Makefile) -- hence the very short probe list.

SCRIPT_DIR=$(dirname "$(readlink -f "$0")")

# The door is this very file, and the sudoers rule names it by its REAL path --
# bin/scripts/ installs `.sh' files and links that point at them (see
# docs/move-and-rename-useful-scripts-to-bin-scripts.md), and sudo matches on the
# path it is given. So the privileged half is always reached through the resolved
# name, never through $0.
SELF=$(readlink -f "$0")

function source_bashbricks {
 local candidate
 for candidate in \
   ${MARIONNET_BASHBRICKS:+"$MARIONNET_BASHBRICKS"} \
   "$SCRIPT_DIR/bashbricks.sh" \
   "$SCRIPT_DIR/../../bashbricks/bashbricks.sh"
 do
   if [[ -r $candidate ]]; then
     # shellcheck disable=SC1090
     source "$candidate" && return 0
   fi
 done
 # No bashbricks means no Json_*, hence no report: this one message is the only
 # thing this script may ever write to stdout that is not built by the library.
 printf '{"ok":false,"action":"init","error":"E_INTERNAL","message":"%s"}\n' \
   "$TOOL: cannot find bashbricks.sh (tried \$MARIONNET_BASHBRICKS, $SCRIPT_DIR/bashbricks.sh, $SCRIPT_DIR/../../bashbricks/bashbricks.sh)"
 echo "$TOOL: cannot find bashbricks.sh -- is Marionnet correctly installed?" 1>&2
 exit 3
}

source_bashbricks >/dev/null || exit 3

# -E so that the ERR trap is inherited by functions; no -u, see the header.
set -eEo pipefail

# --- Constants. BRIDGE_PREFIX and TAG_PREFIX are defined ABOVE, with the door
# --- that is made of them.

# Where marionnet-dnsmasq.sh, running as root, puts the pid file and the lease
# file of the DHCP server of a bridge. Part of the contract with that script
# (same constants there): do not change one of them alone. It is under /run and
# not under STATE_DIR because the first of the two is written by root, and
# because a reboot must take everything away. One sub-directory per user, owned
# by that user: root holds the parent, so no one may squat a name there, and we
# can still delete our own files when the server is stopped.
DHCP_RUN_DIR=/run/marionnet-natbridge
DHCP_USER_RUN_DIR=$DHCP_RUN_DIR/$(id -u)
DHCP_HELPER=$SCRIPT_DIR/marionnet-dnsmasq.sh

# The IPv6 gate (episode 11). A second privileged door, and for the same reason
# as the first: turning the host into an IPv6 router is three sysctl writes whose
# PREVIOUS values must be remembered somewhere root can write and everyone can
# read. Its state file sits beside the DHCP ones, under the root-owned parent.
IPV6_HELPER=$SCRIPT_DIR/marionnet-ipv6.sh
IPV6_STATE_FILE=$DHCP_RUN_DIR/ipv6.state

# Where we remember the one thing the system cannot tell us afterwards: whether
# WE turned ip_forward on (so that `down' only restores what `up' changed).
STATE_DIR=${MARIONNET_NATBRIDGE_STATE_DIR:-${XDG_RUNTIME_DIR:-/tmp}/marionnet-natbridge}

# Candidate /24 networks, tried in order. 172.23.0.0/16 is excluded on purpose:
# it belongs to the ghost network (GHOST_NETWORK_PREFIX in tap_provider.ml).
Array_make CANDIDATE_NETS \
  192.168.101 192.168.102 192.168.103 192.168.104 192.168.105 \
  192.168.106 192.168.107 192.168.108 192.168.109 192.168.110

# --- Mutable state of the current invocation

ACTION=""             # up | down | status | gc | selftest | ...
OWNER_PID=""          # the pid the artefacts are named after
INSTANCE=""           # --instance: which bridge OF THAT PID (empty = the only one)
BR=""                 # bridge name, mnbr<OWNER_PID>[-<INSTANCE>]
NET=""                # the /24 prefix, e.g. 192.168.101
TAG=""                # the iptables comment, TAG_PREFIX:BR
FORCED_SUBNET=""      # --subnet
WANT_DHCP=0           # --dhcp: also run a DHCP/DNS server on the bridge
FORCED_ADDRESS6=""    # --ipv6 <prefix>::1/64: the IPv6 address of the bridge
WANT_RADVD=0          # --radvd: advertise the /64 (SLAAC) on the bridge
ADDR6=""              # the address actually used, empty when IPv6 is off
PREFIX6=""            # <prefix>:: derived from ADDR6, empty when IPv6 is off
DNSMASQ_ARGV=()       # the helper sub-command and its arguments, see set_dnsmasq_argv
ASSUME_IPV6_UPLINK=0  # --assume-ipv6-uplink: TEST ONLY, see parse_options
DRY_RUN=0             # --dry-run
FAIL_AFTER=""         # --fail-after LABEL (test only, see A8.4 of the plan)
SUDO_INTERACTIVE=0    # --sudo-interactive
LAST_ERROR=""         # diagnostic of the step that just failed
LAST_ERROR_CODE=""    # and the symbolic code that failure deserves

Map_make REPORT              # typed fields (booleans, numbers, JSON fragments)
Map_make REPORT_TEXT         # free text ONLY (see emit_report)
Array_make CREATED           # labels of the steps that succeeded
Array_make UNDO              # the same, as an undo stack
Array_make UNDONE            # labels successfully undone
Array_make LEFTOVERS         # labels we FAILED to undo -- the honest part
Array_make WARNINGS
REPORT_EMITTED=0

# --- The report
#
# Two maps, one call each, merged by jq. The split is not cosmetic: Map_to_json
# parses scalars by default (that is what turns ok=false into a JSON boolean,
# owner_pid into a number, and keeps an Array_to_json fragment an array), and
# that same parsing would turn an iptables message that merely LOOKS like JSON
# ("[1,2] not found") into a JSON array. Free text therefore goes through
# `Map_to_json -s' (stringify), which keeps it a string.
# Do NOT pre-escape with Json_escape_string: Map_to_json escapes internally, and
# doing both doubles the escaping (measured: `"' comes out as `\\"').

function emit_report {
 [[ $REPORT_EMITTED = 1 ]] && return 0
 REPORT_EMITTED=1
 REPORT[action]=$ACTION
 REPORT[created]=$(Array_to_json CREATED)
 REPORT[undone]=$(Array_to_json UNDONE)
 REPORT[leftovers]=$(Array_to_json LEFTOVERS)
 REPORT[warnings]=$(Array_to_json WARNINGS)
 printf '%s\n%s\n' "$(Map_to_json REPORT)" "$(Map_to_json -s REPORT_TEXT)" \
   | jq -c -s '.[0] * .[1]'
}

# finish RC: the single exit door. Every path out of this script goes through it.
function finish {
 local rc=${1:-0}
 emit_report
 exit "$rc"
}

# fail CODE MESSAGE...: report the cause, unwind whatever we built, exit 1.
function fail {
 local code=$1; shift
 REPORT[ok]=false
 REPORT[error]=$code
 REPORT_TEXT[message]="$*"
 echo "$TOOL: $code: $*" 1>&2
 rollback
 finish 1
}

# succeed: the mirror image of `fail'.
function succeed {
 REPORT[ok]=true
 finish 0
}

# The safety net: an unexpected non-zero (set -e) or a signal must not leave the
# host half-configured, and must still honour the output contract.
function on_error {
 local rc=$1
 trap - ERR INT TERM
 [[ $REPORT_EMITTED = 1 ]] && exit "$rc"
 fail E_INTERNAL "${LAST_ERROR:-unexpected failure (status $rc)}"
}
trap 'on_error $?' ERR
trap 'on_error 130' INT TERM

# --- Validators.
#
# THE guard of this script (see the header on `set -u'). A value that has not
# passed through here never reaches a command that destroys something. Anchored
# regexps, not `-n' tests: a non-empty but generic value is just as destructive
# as an empty one.

function require_pid {
 # Regexp_is_natural is `^(0|[1-9][0-9]*)$': it rejects the empty string, a
 # leading zero and any surrounding space. It accepts 0, which is not a pid.
 { Regexp_is_natural "${1:-}" && (( ${1:-0} >= 1 )); } \
   || fail E_BAD_PID "'${1:-}' is not a pid"
}

# No Regexp_is_* fits the two shapes below, and an anchored [[ =~ ]] is more
# direct than composing String_scanf: this is the "small native primitive" case.

function require_subnet {   # a /24 prefix: three decimal bytes, no trailing dot
 [[ ${1:-} =~ ^([0-9]{1,3}\.){2}[0-9]{1,3}$ ]] \
   || fail E_BAD_SUBNET "'${1:-}' is not a /24 prefix such as 192.168.101"
}

function require_instance {
 { Regexp_is_natural "${1:-}" && (( ${1:-0} >= 1 )); } \
   || fail E_BAD_INSTANCE "'${1:-}' is not an instance number (a positive integer)"
}

# The shape is `mnbr<pid>' or `mnbr<pid>-<instance>'. The length test is not
# decoration: the kernel truncates nothing, it refuses -- `ip link add' would
# fail with "Error: argument \"mnbrXXXXXXX-999\" is wrong: \"name\" too long",
# and it is far better to say so before touching anything.
IFNAMSIZ_MAX=15

function require_bridge {
 [[ ${1:-} =~ ^${BRIDGE_PREFIX}[1-9][0-9]*(-[1-9][0-9]*)?$ ]] \
   || fail E_INTERNAL "'${1:-}' is not one of our bridge names"
 (( ${#1} <= IFNAMSIZ_MAX )) \
   || fail E_BAD_INSTANCE "'$1' is ${#1} characters long, more than the $IFNAMSIZ_MAX a network interface name may have"
}

# --- Absolute binary paths: sudoers matches on the absolute path, and root's
# PATH is not the user's. Same probing discipline as bin/scripts/marionnet-sudoers.sh.
# Resolved lazily, so that a missing package is reported as JSON like anything else.

IP=""; IPTABLES=""; IPTABLES_SAVE=""; SYSCTL=""; IP6TABLES=""; IP6TABLES_SAVE=""

function binary_among {   # binary_among CODE CANDIDATE...
 local code=$1 candidate; shift
 for candidate in "$@"; do
   if [[ -x $candidate ]]; then echo "$candidate"; return 0; fi
 done
 fail "$code" "none of $* is executable (missing package?)"
}

function resolve_binaries {
 [[ -n $IP ]] && return 0
 IP=$(binary_among E_NO_IPROUTE2 /usr/sbin/ip /sbin/ip /usr/bin/ip /bin/ip)
 IPTABLES=$(binary_among E_NO_IPTABLES /usr/sbin/iptables /sbin/iptables /usr/bin/iptables)
 IPTABLES_SAVE=$(binary_among E_NO_IPTABLES /usr/sbin/iptables-save /sbin/iptables-save /usr/bin/iptables-save)
 # Absolute too: sudoers matches on the path, so `sysctl' bare would never match
 # the rule that marionnet-sudoers.sh installs.
 SYSCTL=$(binary_among E_NO_SYSCTL /usr/sbin/sysctl /sbin/sysctl /usr/bin/sysctl /bin/sysctl)
}

# The IPv6 firewall binaries are resolved SEPARATELY and only when IPv6 is
# actually wanted (episode 11): a host without ip6tables must keep working for
# everything else, so its absence is not allowed to break a plain IPv4 `up'.
function resolve_binaries6 {
 [[ -n $IP6TABLES ]] && return 0
 IP6TABLES=$(binary_among E_NO_IP6TABLES /usr/sbin/ip6tables /sbin/ip6tables /usr/bin/ip6tables)
 IP6TABLES_SAVE=$(binary_among E_NO_IP6TABLES /usr/sbin/ip6tables-save /sbin/ip6tables-save /usr/bin/ip6tables-save)
}

# --- Privileged execution
#
# `sudo -n' by default: this is a machine interface, and the scoped rule of
# bin/scripts/marionnet-sudoers.sh is what makes it work without a password.
# A human wanting the prompt passes --sudo-interactive.

function sudo_run {
 if [[ $SUDO_INTERACTIVE = 1 ]]; then sudo -- "$@"; else sudo -n -- "$@"; fi
}

# The `selftest' harness -- the veth pair and the network namespace that play the
# guest -- is NOT part of what Marionnet needs, and is deliberately absent from
# the sudoers rule (see print-privileged-commands). So `sudo -n' is refused for
# it, and it uses an interactive sudo instead: a human running `selftest' can be
# asked for a password. The product path being proven (the `up' and `down'
# sub-invocations) keeps `sudo -n' -- demonstrating that it needs no password is
# the whole point of the exercise.
function sudo_test_run { sudo -- "$@"; }

# step LABEL COMMAND ARG...: run a privileged command and, on success, record
# LABEL both as "created" and on the undo stack. Returns 1 on failure, leaving
# the diagnostic in LAST_ERROR -- it never exits by itself, because the caller
# decides which error code the failure deserves.
function step {
 local label=$1; shift
 printf '  + sudo %s\n' "$*" 1>&2
 if [[ $FAIL_AFTER = "$label" ]]; then
   LAST_ERROR="injected failure at step '$label' (--fail-after)"
   LAST_ERROR_CODE=E_INTERNAL
   return 1
 fi
 if [[ $DRY_RUN = 1 ]]; then
   Array_push CREATED "$label"; Array_push UNDO "$label"; return 0
 fi
 local output rc=0
 output=$(sudo_run "$@" 2>&1) || rc=$?
 if [[ $rc = 0 ]]; then
   Array_push CREATED "$label"; Array_push UNDO "$label"; return 0
 fi
 LAST_ERROR="\`sudo $*' failed: $output"
 LAST_ERROR_CODE=E_SUDO_DENIED
 return 1
}

# fail_step: report the failure of the step that just ran, with the code IT
# decided. Guessing E_SUDO_DENIED at every call site would have made an injected
# test failure look like a sudo refusal.
function fail_step { fail "${LAST_ERROR_CODE:-E_INTERNAL}" "$LAST_ERROR"; }

# undo_step LABEL: the exact inverse of the step of that name. It must NEVER
# call `fail' (it runs from inside the rollback) and never abort the script.
function undo_step {
 local label=$1
 [[ $DRY_RUN = 1 ]] && return 0
 case $label in
   # The only step whose inverse needs NO privilege: dnsmasq runs as us.
   dhcp)        dhcp_stop "$BR" ;;
   forward6_in)      sudo_run "$SELF" priv fwd6-in-del "$BR" ;;
   forward6_out)     sudo_run "$SELF" priv fwd6-out-del "$BR" ;;
   nat6_masquerade)  sudo_run "$SELF" priv nat6-del "$BR" "$PREFIX6" ;;
   # Not `sudo_run ... disable': the gate is shared, and its release is refused
   # while another bridge still carries an IPv6 address.
   ipv6_gate)   ipv6_gate_release ;;
   addr6)            sudo_run "$SELF" priv addr6-del "$BR" "$ADDR6" ;;
   nat_masquerade)   sudo_run "$SELF" priv nat-del "$BR" "$NET" ;;
   forward_out)      sudo_run "$SELF" priv fwd-out-del "$BR" ;;
   forward_in)       sudo_run "$SELF" priv fwd-in-del "$BR" ;;
   ip_forward)       sudo_run "$SELF" priv forward-off ;;
   link_up)          sudo_run "$SELF" priv link-down "$BR" ;;
   addr)             sudo_run "$SELF" priv addr-del "$BR" "$NET" ;;
   link)             sudo_run "$SELF" priv link-del "$BR" ;;
   *)           return 1 ;;
 esac
}

# rollback: unwind the undo stack, LIFO. `link' being last is not an accident --
# deleting the link takes its address and its state with it, so undoing `addr'
# afterwards would fail and be reported as a leftover for nothing.
function rollback {
 local index label
 (( ${#UNDO[@]} == 0 )) && return 0
 trap - ERR   # inside the rollback a failing command is data, not an abort

 # The validators are inlined here rather than called: require_* calls `fail',
 # and `fail' calls this function -- the recursion would be unbounded. A name
 # we cannot validate is a name we refuse to build a destructive command from,
 # so everything left on the stack is declared a leftover, loudly.
 if [[ ! $BR =~ ^${BRIDGE_PREFIX}[1-9][0-9]*(-[1-9][0-9]*)?$ ]] \
    || { [[ -n $NET ]] && [[ ! $NET =~ ^([0-9]{1,3}\.){2}[0-9]{1,3}$ ]]; } \
    || { [[ -n $ADDR6 ]] && [[ ! $ADDR6 =~ ^[0-9a-f]{1,4}(:[0-9a-f]{1,4}){0,3}::1/64$ ]]; }; then
   echo "$TOOL: REFUSING to roll back: bridge '$BR' / subnet '$NET' / address '$ADDR6' did not validate." 1>&2
   for label in "${UNDO[@]}"; do Array_push LEFTOVERS "$label"; done
   Array_make UNDO
   REPORT[rolled_back]=false
   Array_push WARNINGS E_ROLLBACK_INCOMPLETE
   trap 'on_error $?' ERR
   return 0
 fi

 echo "$TOOL: rolling back ${#UNDO[@]} step(s)." 1>&2
 for (( index=${#UNDO[@]} - 1; index >= 0; index-- )); do
   label=${UNDO[index]}
   if undo_step "$label" >/dev/null 2>&1; then
     Array_push UNDONE "$label"
   else
     Array_push LEFTOVERS "$label"
     echo "$TOOL: COULD NOT UNDO '$label' -- it survives on this host." 1>&2
   fi
 done
 Array_make UNDO
 trap 'on_error $?' ERR
 if (( ${#LEFTOVERS[@]} > 0 )); then
   REPORT[rolled_back]=false
   # The root cause stays in `error' (that is what the caller must act on);
   # the incomplete cleanup is reported by `leftovers' and this warning.
   Array_push WARNINGS E_ROLLBACK_INCOMPLETE
 else
   REPORT[rolled_back]=true
 fi
}

# --- Names and identities

# bridge_name PID [INSTANCE]: an empty (or absent) instance gives the unsuffixed
# historical name, which is what a single-bridge process still gets.
function bridge_name  { echo "${BRIDGE_PREFIX}$1${2:+-$2}"; }
function tag_of       { echo "${TAG_PREFIX}:$1"; }
function state_file   { echo "$STATE_DIR/$1"; }
function link_exists  { "$IP" link show "$1" &>/dev/null; }
function pid_is_alive { [[ -d /proc/$1 ]]; }

# The two inverses of bridge_name, for the sweeps (status, gc) which start from
# what the system shows rather than from what was asked.
function pid_of_bridge      { local rest=${1#"$BRIDGE_PREFIX"}; echo "${rest%%-*}"; }
function instance_of_bridge {
 local rest=${1#"$BRIDGE_PREFIX"}
 # An `if' rather than `[[ ... ]] && echo': an unsuffixed bridge is a normal
 # case, and must not make this function return 1 under `set -e'.
 if [[ $rest = *-* ]]; then echo "${rest#*-}"; fi
}

# Whether iptables still holds rules carrying EXACTLY this tag. The trailing
# guard is what distinguishes `...:mnbr123' from `...:mnbr123-1': a plain
# substring match would make `down' of the unsuffixed bridge believe that the
# rules of instance 1 are its own, and try to delete them with the wrong subnet.
function tagged_rules_exist {
 sudo_run "$SELF" priv save4 2>/dev/null | grep -qE -- "$1([^0-9-]|\$)"
}

# subnet_of BRIDGE: the /24 we gave it, read back from the system (so that
# `down' and `gc' work even if the state file is gone).
function subnet_of {
 "$IP" -4 -oneline addr show dev "$1" 2>/dev/null \
   | awk '{for(i=1;i<=NF;i++) if($i=="inet") {split($(i+1),a,"."); print a[1]"."a[2]"."a[3]; exit}}'
}

# subnet_is_taken NET: whether this /24 already appears among the host's routes
# or addresses. Skipping this check is how a NAT bridge silently steals the
# host's own LAN prefix and leaves the guests without Internet.
function subnet_is_taken {
 local taken
 taken=$("$IP" -4 route show; "$IP" -4 -oneline addr show)
 grep -qF "$1." <<<"$taken"
}

# free_subnet: the first candidate this host is not already using.
function free_subnet {
 local net
 for net in "${CANDIDATE_NETS[@]}"; do
   if ! subnet_is_taken "$net"; then echo "$net"; return 0; fi
 done
 fail E_NO_FREE_SUBNET "all candidate networks (${CANDIDATE_NETS[*]}) are already in use here"
}

# --- The DHCP server (episode 10c)
#
# Starting is privileged and lives in marionnet-dnsmasq.sh; everything below is
# the UNPRIVILEGED half -- finding the server, and stopping it. That asymmetry
# is the design: dnsmasq drops to us, so we own the process afterwards.

function dhcp_pid_file   { echo "$DHCP_USER_RUN_DIR/$1.pid"; }
function dhcp_lease_file { echo "$DHCP_USER_RUN_DIR/$1.leases"; }

# dhcp_running_pid BRIDGE: the pid of OUR dnsmasq for that bridge, if it is
# alive. Identity is verified on the spot -- a pid file may name a pid the
# kernel has since recycled for something else entirely, and killing THAT is
# exactly the accident this project has already paid for once.
function dhcp_running_pid {
 local bridge=$1 file pid cmdline
 file=$(dhcp_pid_file "$bridge")
 [[ -r $file ]] || return 1
 read -r pid < "$file" || return 1
 [[ $pid =~ ^[1-9][0-9]*$ ]] || return 1
 [[ -d /proc/$pid ]] || return 1
 cmdline=$(tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null) || return 1
 [[ $cmdline == *"--interface=$bridge "* ]] || return 1
 echo "$pid"
}

# dhcp_stop BRIDGE: TERM, then KILL only if it survives, and only ever the pid
# that dhcp_running_pid has just vouched for. No pattern, no pkill, no sudo.
# Returns 0 when nothing of ours is left running.
function dhcp_stop {
 local bridge=$1 pid attempt
 pid=$(dhcp_running_pid "$bridge") || return 0
 echo "  + kill -TERM $pid (dnsmasq of $bridge)" 1>&2
 kill -TERM "$pid" 2>/dev/null || true
 for attempt in 1 2 3 4 5 6 7 8 9 10; do
   [[ -d /proc/$pid ]] || break
   sleep 0.2
 done
 if [[ -d /proc/$pid ]]; then
   echo "  + kill -KILL $pid (it did not stop on TERM)" 1>&2
   kill -KILL "$pid" 2>/dev/null || true
   sleep 0.2
 fi
 # The pid file was written by root, but it lies in OUR directory (the helper
 # gives every user their own), so it goes away with the server -- and so does
 # the lease file, whose leases name a network that no longer exists. Should the
 # unlink fail all the same, a stale file is harmless: dhcp_running_pid checks
 # the process, not the file.
 rm -f "$(dhcp_pid_file "$bridge")" "$(dhcp_lease_file "$bridge")" 2>/dev/null || true
 if dhcp_running_pid "$bridge" >/dev/null; then return 1; fi
 return 0
}

# Called before anything is built, so that a missing dnsmasq is a clean refusal
# rather than a half-built bridge rolled back for nothing.
function require_dnsmasq_support {
 [[ -x $DHCP_HELPER ]] \
   || fail E_INTERNAL "--dhcp and --radvd need $DHCP_HELPER, which is missing or not executable (is Marionnet correctly installed?)"
 binary_among E_NO_DNSMASQ /usr/sbin/dnsmasq /sbin/dnsmasq /usr/bin/dnsmasq >/dev/null
}

# set_dnsmasq_argv: which sub-command of the helper matches what was asked. One
# name per shape rather than optional arguments -- the fixed arity of each is the
# guard that makes the wide sudoers glob harmless (header of marionnet-dnsmasq.sh).
function set_dnsmasq_argv {
 if [[ -n $ADDR6 ]] && [[ $WANT_RADVD = 1 ]]; then
   if [[ $WANT_DHCP = 1 ]]; then
     DNSMASQ_ARGV=(start-both "$BR" "$NET" "$ADDR6")
   else
     DNSMASQ_ARGV=(start-ra "$BR" "$NET" "$ADDR6")
   fi
 else
   DNSMASQ_ARGV=(start "$BR" "$NET")
 fi
}

# dnsmasq_wanted: is there anything for the server to do at all? RA alone is
# reason enough to start it, which is why this is not `$WANT_DHCP = 1'.
function dnsmasq_wanted {
 if [[ $WANT_DHCP = 1 ]]; then return 0; fi
 if [[ -n $ADDR6 ]] && [[ $WANT_RADVD = 1 ]]; then return 0; fi
 return 1
}

# --- IPv6 (episode 11)
#
# Everything here hangs on ONE predicate: does this host have IPv6 at all? With
# no global address and no default route, handing the guests a /64 and a default
# router would be a lie -- so the entire IPv6 support is skipped, and said out
# loud (E_NO_IPV6_UPLINK), exactly as the dialog greys its three fields out. The
# predicate lives HERE and nowhere else: bin/nat_bridge.ml asks for it through
# `check-ipv6' instead of reading /proc a second time in OCaml.

function ipv6_global_address { "$IP" -6 -oneline addr show scope global 2>/dev/null | awk '{print $4; exit}'; }
function ipv6_default_route  { "$IP" -6 route show default 2>/dev/null | head -1; }

function ipv6_uplink_present {
 if [[ $ASSUME_IPV6_UPLINK = 1 ]]; then return 0; fi
 local address route
 address=$(ipv6_global_address)
 route=$(ipv6_default_route)
 [[ -n $address ]] && [[ -n $route ]]
}

# The shape is imposed, not merely checked: <prefix>::1/64, lower case. The
# bridge takes ::1 of its /64 exactly as it takes .1 of its /24, and the prefix
# to advertise is then obtained by removing a fixed suffix rather than by parsing
# an address. A /64 is not a matter of taste -- SLAAC works on nothing else.
function require_address6 {
 local a=${1:-}
 [[ $a =~ ^[0-9a-f]{1,4}(:[0-9a-f]{1,4}){0,3}::1/64$ ]] \
   || fail E_BAD_ADDRESS6 "'$a' is not of the expected shape <prefix>::1/64 in lower case (e.g. fd00:192:168:101::1/64)"
 # `f[ef]' covers fe80::/10 (link-local), the deprecated site-local range and
 # ff00::/8 (multicast), and leaves fc00::/7 -- the ULA range Marionnet derives --
 # untouched. Same rule in marionnet-dnsmasq.sh and in Tool.is_valid_ipv6_address.
 if [[ $a =~ ^f[ef] ]]; then
   fail E_BAD_ADDRESS6 "'$a' is link-local, site-local or multicast: not a network one advertises"
 fi
 return 0
}

function prefix6_of_address6 { echo "${1%1/64}"; }

# address6_is_taken A6: does that /64 already appear among the host's IPv6
# addresses or routes? Same reason as subnet_is_taken for IPv4: silently
# stealing a prefix the host already uses is a network outage in the user's name.
function address6_is_taken {
 local prefix taken
 prefix=$(prefix6_of_address6 "$1")
 taken=$("$IP" -6 route show; "$IP" -6 -oneline addr show)
 grep -qF "$prefix" <<<"$taken"
}

# address6_of BRIDGE: the global IPv6 address we gave it, read back from the
# system -- so that `down' and `gc' work even when the state file is gone.
#
# "The one WE gave it", not "the first global one": a bridge carries others. It
# hears the advertisements it serves itself (accept_ra is 2 on `default' once
# the IPv6 gate is open, and a bridge born after that inherits it), and grows
# two SLAAC addresses that `ip' happens to list BEFORE ours. Reading the first
# one made `down' hand the rollback validator an address of the wrong shape:
# the rollback was refused wholesale and twelve artefacts stayed on the host
# (episode 55). The shape below is the one require_address6 imposes on the way
# in, so this reads back exactly what `up' wrote.
function address6_of {
 "$IP" -6 -oneline addr show dev "$1" scope global 2>/dev/null \
   | awk '{print $4}' \
   | grep -m1 -E '^[0-9a-f]{1,4}(:[0-9a-f]{1,4}){0,3}::1/64$'
}

# The IPv6 twin of tagged_rules_exist, on the other table.
function tagged6_rules_exist {
 sudo_run "$SELF" priv save6 2>/dev/null | grep -qE -- "$1([^0-9-]|\$)"
}

# --- The IPv6 gate
#
# IPv6 forwarding cannot be turned on for one interface only: it makes the whole
# host a ROUTER -- and a router IGNORES the Router Advertisements it receives, so
# the host would lose its own default route within the lifetime of the last one
# it heard. The gate therefore also raises accept_ra to 2 ("accept even when
# forwarding is on"), for the interfaces that exist and for those that will
# appear. It is a SCRIPT and not three sudoers lines for two reasons: the
# previous values must be remembered in state root can write, and a rule on
# `sysctl -q -w net.ipv6.conf.*' would let any key at all through -- the very
# injection measured at episode 10c.

function ipv6_gate_posted { [[ -r $IPV6_STATE_FILE ]]; }

function require_ipv6_gate_support {
 [[ -x $IPV6_HELPER ]] \
   || fail E_INTERNAL "--ipv6 needs $IPV6_HELPER, which is missing or not executable (is Marionnet correctly installed?)"
}

# Any OTHER bridge of ours still carrying a global IPv6 address: while one
# remains, the gate stays posted. Counted from the SYSTEM and not from a counter
# file, which is what makes it survive a crash.
function other_ipv6_bridges_exist {
 local bridge
 for bridge in $(all_bridges); do
   if [[ $bridge = "$BR" ]]; then continue; fi
   if [[ -n $(address6_of "$bridge") ]]; then return 0; fi
 done
 return 1
}

# The inverse of the `ipv6_gate' step, and deliberately a no-op while someone
# else still needs the gate. Never called outside a rollback or a `down'.
function ipv6_gate_release {
 if other_ipv6_bridges_exist; then
   echo "$TOOL: keeping the IPv6 gate: another bridge still carries an IPv6 address." 1>&2
   return 0
 fi
 sudo_run "$IPV6_HELPER" disable
}

# resolve_ipv6: decide ONCE whether this invocation has an IPv6 half, and set
# ADDR6/PREFIX6 accordingly (empty = no IPv6 at all). Never fails because the
# host lacks IPv6: it warns and returns, which is what "ignore the IPv6 support"
# means on a host that cannot route it.
function resolve_ipv6 {
 ADDR6=""; PREFIX6=""
 if [[ -z $FORCED_ADDRESS6 ]] && [[ $WANT_RADVD = 0 ]]; then return 0; fi
 if ! ipv6_uplink_present; then
   Array_push WARNINGS E_NO_IPV6_UPLINK
   echo "$TOOL: SKIPPING the IPv6 support: this host has no global IPv6 address, or no IPv6 default route." 1>&2
   return 0
 fi
 [[ -n $FORCED_ADDRESS6 ]] || fail E_USAGE "--radvd needs --ipv6 <prefix>::1/64"
 require_address6 "$FORCED_ADDRESS6"
 ADDR6=$FORCED_ADDRESS6
 PREFIX6=$(prefix6_of_address6 "$ADDR6")
 resolve_binaries6
 require_ipv6_gate_support
}

# build_ipv6_legs: the IPv6 half of `up', as steps that each record their
# inverse. Called from BOTH branches of do_up -- the fresh bridge and the one
# that already exists, since a component may be restarted with IPv6 after having
# run without it. Returns 1 without exiting, like `step'.
function build_ipv6_legs {
 if [[ -z $ADDR6 ]]; then return 0; fi
 if [[ -z $(address6_of "$BR") ]]; then
   if address6_is_taken "$ADDR6"; then
     fail E_ADDRESS6_IN_USE "the network ${PREFIX6}/64 is already routed or addressed on this host"
   fi
   # nodad: the bridge is ours and brand new, nobody else is on it, and a
   # TENTATIVE address is one dnsmasq cannot bind -- duplicate address detection
   # here buys a race condition and nothing else.
   step addr6 "$SELF" priv addr6-add "$BR" "$ADDR6" || return 1
 fi
 if ! ipv6_gate_posted; then
   step ipv6_gate "$IPV6_HELPER" enable || return 1
 fi
 # --dry-run must not reach for sudo just to LOOK at the rules: nothing is being
 # built, so the steps are recorded unconditionally.
 if [[ $DRY_RUN = 1 ]] || ! tagged6_rules_exist "$TAG"; then
   step nat6_masquerade "$SELF" priv nat6-add "$BR" "$PREFIX6"  || return 1
   step forward6_out    "$SELF" priv fwd6-out-add "$BR"         || return 1
   step forward6_in     "$SELF" priv fwd6-in-add "$BR"          || return 1
 fi
 return 0
}

# --- up

function do_up {
 local ip_forward_was
 require_pid "$OWNER_PID"
 resolve_binaries
 BR=$(bridge_name "$OWNER_PID" "$INSTANCE"); require_bridge "$BR"
 TAG=$(tag_of "$BR")
 REPORT[bridge]=$BR
 REPORT[owner_pid]=$OWNER_PID
 # `if', not `[[ ... ]] && ...': under `set -e' a false test as the last command
 # of a list makes the whole line return 1, which fires the ERR trap.
 if [[ -n $INSTANCE ]]; then REPORT[instance]=$INSTANCE; fi

 # Before anything else: the IPv6 half may turn out not to exist at all (no
 # uplink on this host), and everything below reads ADDR6, not the raw options.
 resolve_ipv6
 if dnsmasq_wanted; then require_dnsmasq_support; fi

 if link_exists "$BR"; then
   # Idempotent: an existing bridge of ours is a success, not an error, and the
   # caller still gets the addressing it needs.
   NET=$(subnet_of "$BR")
   require_subnet "$NET"
   # ... but a bridge that exists WITHOUT the service that was asked for is not
   # "nothing to do": a component may be restarted with DHCP, or with IPv6,
   # after having run without them. A server ALREADY running is left alone,
   # though: changing the shape of its service goes through `down', exactly as
   # for --subnet and --dhcp (see bin/nat_bridge_host.mli).
   build_ipv6_legs || fail_step
   if dnsmasq_wanted && ! dhcp_running_pid "$BR" >/dev/null; then
     set_dnsmasq_argv
     step dhcp "$DHCP_HELPER" "${DNSMASQ_ARGV[@]}" || fail_step
   fi
   describe_network
   describe_dhcp
   REPORT_TEXT[message]="$BR already exists, nothing to do"
   echo "$TOOL: $BR already exists (subnet $NET.0/24) -- nothing to do." 1>&2
   succeed
 fi

 # A forced subnet gets the same check as a chosen one, and this is not a detail:
 # the caller may now be a user typing an address in a dialog (work-stream
 # modernisation-world-bridge, episode 10a). Posing a /24 the host already routes
 # would break the host's own connectivity, silently, in its name.
 if [[ -n $FORCED_SUBNET ]]; then
   NET=$FORCED_SUBNET
   if subnet_is_taken "$NET"; then
     fail E_SUBNET_IN_USE "the network $NET.0/24 is already routed or addressed on this host"
   fi
 else
   NET=$(free_subnet)
 fi
 require_subnet "$NET"
 ip_forward_was=$(cat /proc/sys/net/ipv4/ip_forward)
 REPORT[ip_forward_was]=$ip_forward_was
 describe_network

 # The bridge first, then forwarding, then NAT. Each step records its inverse.
 step link    "$SELF" priv link-add "$BR"                  || fail_step
 step addr    "$SELF" priv addr-add "$BR" "$NET"          || fail_step
 step link_up "$SELF" priv link-up "$BR"                  || fail_step
 if [[ $ip_forward_was != 1 ]]; then
   step ip_forward "$SELF" priv forward-on                   || fail_step
 fi
 # These two FORWARD rules are NOT redundant with the masquerade: on a host
 # running Docker the FORWARD policy is DROP, and a NAT rule alone would
 # translate packets that are then dropped.
 step nat_masquerade "$SELF" priv nat-add "$BR" "$NET"     || fail_step
 step forward_out    "$SELF" priv fwd-out-add "$BR"       || fail_step
 step forward_in     "$SELF" priv fwd-in-add "$BR"        || fail_step

 # The IPv6 half, after the IPv4 one and before the server: dnsmasq must find
 # BOTH addresses already on the bridge (it refuses to serve a network the bridge
 # does not own), and the LIFO rollback must undo the address after the rules.
 build_ipv6_legs                                          || fail_step

 # LAST, and not by taste: dnsmasq binds <NET>.1 on a bridge that must therefore
 # already exist, be addressed and be up. Being last also makes it the FIRST
 # thing the LIFO rollback undoes, which is what we want -- a server left behind
 # on a bridge that is being destroyed would be the worst leftover of all.
 if dnsmasq_wanted; then
   set_dnsmasq_argv
   step dhcp "$DHCP_HELPER" "${DNSMASQ_ARGV[@]}"          || fail_step
 fi

 if [[ $DRY_RUN != 1 ]]; then
   mkdir -p "$STATE_DIR"
   printf 'SUBNET=%s\nIP_FORWARD_WAS=%s\nOWNER_PID=%s\nADDRESS6=%s\n' \
     "$NET" "$ip_forward_was" "$OWNER_PID" "$ADDR6" > "$(state_file "$BR")"
 fi

 describe_dhcp
 cat 1>&2 <<EOF
$TOOL: $BR is up on $NET.0/24 (host side $NET.1), NAT to the outside enabled.
       Guests: address in $NET.0/24, default route $NET.1.
       Note: a bridge with no port yet stays NO-CARRIER; it comes up when the
       first tap is attached to it.
EOF
 if [[ ${REPORT[dhcp]} = true ]]; then
   echo "       DHCP and DNS served on $NET.1 for $NET.100-$NET.200 (dnsmasq, pid ${REPORT[dhcp_pid]})." 1>&2
 fi
 if [[ -n $ADDR6 ]]; then
   echo "       IPv6: $ADDR6 on the bridge, NAT66 to the outside enabled." 1>&2
   if [[ ${REPORT[radvd]} = true ]]; then
     echo "       Guests autoconfigure from ${PREFIX6}/64 (SLAAC), default route and DNS ${PREFIX6}1." 1>&2
   fi
 fi
 succeed
}

# The addressing the caller needs in order to configure its guests.
function describe_network {
 REPORT[subnet]=$NET
 REPORT[prefix_length]=24
 REPORT[host_address]="$NET.1"
 REPORT[gateway]="$NET.1"
 REPORT[guest_range]="$NET.2-$NET.254"
 # `ipv6' is a boolean and always present, so that a caller never has to tell
 # "no IPv6 here" from "an older version of this script"; the address comes as a
 # separate field, present only when there is one -- same discipline as
 # `instance' in the report of `up'.
 if [[ -n $ADDR6 ]]; then
   REPORT[ipv6]=true
   REPORT[ipv6_address]="$ADDR6"
   REPORT[ipv6_prefix]="${PREFIX6}/64"
 else
   REPORT[ipv6]=false
 fi
}

# Whether a guest may simply ask for its address instead of being given one --
# read from the SYSTEM (is a server of ours running?), never from the flag we
# were passed: the two differ precisely in the cases that matter.
function describe_dhcp {
 local pid cmdline
 REPORT[radvd]=false
 if pid=$(dhcp_running_pid "$BR"); then
   REPORT[dhcp_pid]=$pid
   # One process serves both halves, and either half may be off: what it is
   # actually doing is read from ITS OWN command line, not from our flags.
   cmdline=$(tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null || true)
   if [[ $cmdline == *"--dhcp-range=$NET.100,"* ]]; then
     REPORT[dhcp]=true
     REPORT[dhcp_range]="$NET.100-$NET.200"
   else
     REPORT[dhcp]=false
   fi
   if [[ $cmdline == *"--enable-ra"* ]]; then REPORT[radvd]=true; fi
 else
   REPORT[dhcp]=false
 fi
}

# --- down
#
# `down' is `rollback' applied to what the SYSTEM says exists, rather than to
# what this invocation built: after a crash there is no undo stack to unwind,
# and the tagged rules plus the bridge name are enough to find everything.

function do_down {
 require_pid "$OWNER_PID"
 resolve_binaries
 BR=$(bridge_name "$OWNER_PID" "$INSTANCE"); require_bridge "$BR"
 TAG=$(tag_of "$BR")
 REPORT[bridge]=$BR
 REPORT[owner_pid]=$OWNER_PID
 if [[ -n $INSTANCE ]]; then REPORT[instance]=$INSTANCE; fi

 NET=$(subnet_of "$BR" || true)
 # The system first, the state file only as a fallback: `down' must work after a
 # crash, and it knows nothing of the flags the matching `up' was given.
 ADDR6=$(address6_of "$BR" || true)
 local state; state=$(state_file "$BR")
 local ip_forward_was=1
 if [[ -r $state ]]; then
   # shellcheck disable=SC1090
   source "$state"
   [[ -n $NET ]] || NET=${SUBNET:-}
   [[ -n $ADDR6 ]] || ADDR6=${ADDRESS6:-}
   ip_forward_was=${IP_FORWARD_WAS:-1}
 fi
 if [[ -n $ADDR6 ]]; then
   PREFIX6=$(prefix6_of_address6 "$ADDR6")
   resolve_binaries6
 fi

 local rules_remain=0
 if tagged_rules_exist "$TAG"; then rules_remain=1; fi

 if [[ -z $NET ]] && ! link_exists "$BR"; then
   if [[ $rules_remain = 1 ]]; then
     sudo_run "$SELF" priv save4 | grep -E -- "$TAG([^0-9-]|\$)" 1>&2 || true
     fail E_INTERNAL "$BR is gone but rules tagged $TAG remain, and no subnet is known to rebuild the delete commands (they are listed on stderr)"
   fi
   # A DHCP server may outlive a bridge someone destroyed behind our back; it
   # costs nothing to check, and leaving one running would be a leftover we
   # could not name afterwards.
   if [[ $DRY_RUN != 1 ]] && ! dhcp_stop "$BR"; then
     Array_push LEFTOVERS "dnsmasq of $BR"
     fail E_ROLLBACK_INCOMPLETE "$BR is gone but its DHCP server could not be stopped"
   fi
   REPORT_TEXT[message]="nothing to remove for pid $OWNER_PID"
   echo "$TOOL: nothing to remove for pid $OWNER_PID." 1>&2
   succeed
 fi

 # Rebuild the undo stack in the order `up' would have built it, so that the
 # LIFO unwinding is the same, then let `rollback' do the work.
 if link_exists "$BR"; then
   Array_push UNDO link
   [[ -n $NET ]] && Array_push UNDO addr
   Array_push UNDO link_up
 fi
 [[ $ip_forward_was = 0 ]] && Array_push UNDO ip_forward
 if [[ $rules_remain = 1 && -n $NET ]]; then
   Array_push UNDO nat_masquerade
   Array_push UNDO forward_out
   Array_push UNDO forward_in
 fi
 # The IPv6 half, pushed exactly where `up' put it. The gate is shared, so its
 # release is a request, not an order: ipv6_gate_release refuses while another
 # bridge still carries an IPv6 address -- and our own address is still there
 # when the label is processed, which is why that check skips $BR.
 if [[ -n $ADDR6 ]]; then
   Array_push UNDO addr6
   if ipv6_gate_posted; then Array_push UNDO ipv6_gate; fi
   if tagged6_rules_exist "$TAG"; then
     Array_push UNDO nat6_masquerade
     Array_push UNDO forward6_out
     Array_push UNDO forward6_in
   fi
 fi
 # Pushed last, exactly where `up' put it, so the LIFO unwinding stops the
 # server before the bridge it is bound to disappears. Read from the system:
 # `down' knows nothing of the flags the matching `up' was given.
 if dhcp_running_pid "$BR" >/dev/null; then Array_push UNDO dhcp; fi

 rollback
 [[ $DRY_RUN = 1 ]] || rm -f "$state"

 if (( ${#LEFTOVERS[@]} > 0 )); then
   fail E_ROLLBACK_INCOMPLETE "$BR: ${#LEFTOVERS[@]} artefact(s) could not be removed"
 fi
 echo "$TOOL: $BR removed." 1>&2
 succeed
}

# --- status / gc

function all_bridges {
 "$IP" -oneline link show type bridge 2>/dev/null \
   | awk -F': ' -v p="^${BRIDGE_PREFIX}[0-9]+(-[0-9]+)?$" '$2 ~ p {print $2}'
}

# Every bridge belonging to one pid, suffixed or not -- what `status --owner-pid'
# and `gc' need now that a process may own several.
function bridges_of_pid {
 local bridge
 for bridge in $(all_bridges); do
   if [[ $(pid_of_bridge "$bridge") = "$1" ]]; then echo "$bridge"; fi
 done
}

function do_status {
 resolve_binaries
 local bridge pid list instance address6
 Array_make entries
 if [[ -n $OWNER_PID ]]; then
   require_pid "$OWNER_PID"
   list=$(bridges_of_pid "$OWNER_PID")
 else
   list=$(all_bridges)
 fi
 REPORT[ip_forward]=$(cat /proc/sys/net/ipv4/ip_forward)
 REPORT[ipv6_forwarding]=$(cat /proc/sys/net/ipv6/conf/all/forwarding 2>/dev/null || echo 0)
 REPORT[ipv6_gate]=$(ipv6_gate_posted && echo true || echo false)
 for bridge in $list; do
   link_exists "$bridge" || continue
   pid=$(pid_of_bridge "$bridge")
   address6=$(address6_of "$bridge" || true)
   Map_make entry \
     bridge     "$bridge" \
     owner_pid  "$pid" \
     subnet     "$(subnet_of "$bridge")" \
     owner_alive "$(pid_is_alive "$pid" && echo true || echo false)" \
     ports      "$(ports_of_json "$bridge")" \
     dhcp       "$(dhcp_running_pid "$bridge" >/dev/null && echo true || echo false)" \
     ipv6       "$([[ -n $address6 ]] && echo true || echo false)"
   # Present only when there is one, exactly as in the report of `up': a caller
   # reads `instance' as a number or not at all, never as an empty string.
   instance=$(instance_of_bridge "$bridge")
   if [[ -n $instance ]]; then entry[instance]=$instance; fi
   if [[ -n $address6 ]]; then entry[ipv6_address]=$address6; fi
   Array_push entries "$(Map_to_json entry)"
 done
 REPORT[bridges]=$(Array_to_json entries)
 REPORT[ok]=true
 finish 0
}

# check-ipv6: the ONE answer to "may this host do IPv6 at all?", for the dialog
# of bin/nat_bridge.ml as much as for `up'. Unprivileged on purpose -- reading an
# address and a route asks nothing of sudo -- and cheap enough to be called every
# time the dialog opens, which is what keeps its three greyed fields honest when
# the host gains or loses IPv6 mid-session.
function do_check_ipv6 {
 resolve_binaries
 local address route
 address=$(ipv6_global_address)
 route=$(ipv6_default_route)
 REPORT[uplink]=$([[ -n $address ]] && [[ -n $route ]] && echo true || echo false)
 REPORT[has_address]=$([[ -n $address ]] && echo true || echo false)
 REPORT[has_default_route]=$([[ -n $route ]] && echo true || echo false)
 if [[ -n $address ]]; then REPORT[address]=$address; fi
 # Free text: a route line contains spaces and words that must never be parsed
 # as JSON (see the two-map split above).
 if [[ -n $route ]]; then REPORT_TEXT[default_route]=$route; fi
 REPORT[forwarding]=$(cat /proc/sys/net/ipv6/conf/all/forwarding 2>/dev/null || echo 0)
 REPORT[gate]=$(ipv6_gate_posted && echo true || echo false)
 REPORT[ok]=true
 finish 0
}

# --- check-privileges: can we run our privileged commands WITHOUT a password?
#
# The OCaml side (bin/nat_bridge_host.ml) needs that answer BEFORE it offers to
# ask the user for a password, and `status' -- which was used for it until the
# bug of 2026-09-02 -- cannot give it: do_status asks the host nothing
# privileged at all (measured: `bash -x ... status' contains not one `sudo'; it
# reads /proc and lists bridges with an unprivileged `ip'). It therefore
# answered "usable" on every machine, block (b) installed or not, so the refusal
# surfaced much later, at `up', when nobody was left to offer the password. A
# probe must exercise what it guards.
#
# The probe follows the discipline of do_check_privileges in
# bin/scripts/marionnet-lanbridge.sh (itself following bin/tap_provider.ml): a
# REAL command of our own list, covered by the rule, with no effect on anything.
# Here it is `link-del mnbr999999999': the shape the door and our own
# require_bridge accept, and one no run can ever produce -- Linux caps pid_max at
# 2^22, so no bridge of ours is ever named after a nine-digit pid.
#
# It goes THROUGH THE DOOR since episode 50, and that is not cosmetic: asking
# `sudo -n ip link del ...' directly would now measure a grant that no longer
# exists, and report every machine as refused (exactly the trap block (a) had to
# avoid at episode 49).
#
# Deleting a device that does not exist FAILS (rc 1), so the verdict cannot be
# read from the exit status: what tells "sudo let it through" from "sudo refused"
# is WHICH of the two wrote the message. Hence the frozen locale -- sudo's
# diagnostics are translated, iproute2's are not -- and a verdict read from
# iproute2's wording. LANGUAGE as well as LC_ALL: for gettext the first overrides
# the second, which is how a French sudo went unrecognised at episode 48.
#
# `sudo -n -l <command>' is NOT an alternative: on an ordinary desktop
# (%sudo ALL=(ALL:ALL) ALL) it answers "allowed" with no rule of ours installed
# at all, and the `sudo -n' that follows then asks for a password (measured; see
# the same comment in tap_provider.ml and in marionnet-lanbridge.sh).
function do_check_privileges {
 resolve_binaries
 local probe="${BRIDGE_PREFIX}999999999" out rc=0
 require_bridge "$probe"
 REPORT[probe]=$probe
 # A device of that name would be somebody else's: we must not delete it, and we
 # have no other harmless command to ask the question with.
 if link_exists "$probe"; then
   REPORT[privileged]=false
   REPORT_TEXT[message]="$probe exists on this host: refusing to use it as a probe"
   REPORT[ok]=true
   finish 0
 fi
 out=$(env LC_ALL=C LANGUAGE= sudo -n -- "$SELF" priv link-del "$probe" 2>&1) || rc=$?
 if [[ $rc = 0 || $out == *"Cannot find device"* ]]; then
   REPORT[privileged]=true
   REPORT_TEXT[message]="the privileged commands of the NAT bridge run without a password"
 else
   REPORT[privileged]=false
   REPORT_TEXT[message]="$out"
 fi
 REPORT[ok]=true
 finish 0
}

function ports_of_json {
 Array_make ports
 local port
 for port in $("$IP" -oneline link show master "$1" 2>/dev/null | awk -F': ' '{print $2}'); do
   Array_push ports "$port"
 done
 Array_to_json ports
}

function do_gc {
 resolve_binaries
 local bridge pid instance
 Array_make collected
 Array_make kept
 for bridge in $(all_bridges); do
   pid=$(pid_of_bridge "$bridge")
   instance=$(instance_of_bridge "$bridge")
   if pid_is_alive "$pid"; then
     Array_push kept "$bridge"
     echo "$TOOL: keeping $bridge (pid $pid is alive)." 1>&2
   else
     echo "$TOOL: collecting $bridge (pid $pid is gone)." 1>&2
     # A sub-invocation, so that one unremovable artefact does not abort the
     # sweep and does not pollute this report's undo bookkeeping. One call per
     # bridge, instance included: a dead owner may have left several.
     # NOT ${DRY_RUN:+...}: DRY_RUN is 0 or 1, and "0" is non-empty.
     local dry_run_flag=(); [[ $DRY_RUN = 1 ]] && dry_run_flag=(--dry-run)
     if "$0" down --owner-pid "$pid" ${instance:+--instance "$instance"} "${dry_run_flag[@]}" >/dev/null 2>&1; then
       Array_push collected "$bridge"
     else
       Array_push LEFTOVERS "$bridge"
     fi
   fi
 done
 # A DHCP server may survive its own bridge (a link destroyed by hand, a crash
 # between the two): its pid file is then the only trace left, so the sweep
 # looks there as well. Bridges still standing were handled by the loop above,
 # whose `down' stops their server.
 local file base owner
 for file in "$DHCP_USER_RUN_DIR"/*.pid; do
   if [[ ! -e $file ]]; then continue; fi
   base=$(basename "$file" .pid)
   if [[ ! $base =~ ^${BRIDGE_PREFIX}[1-9][0-9]*(-[1-9][0-9]*)?$ ]]; then continue; fi
   if link_exists "$base"; then continue; fi
   if ! dhcp_running_pid "$base" >/dev/null; then continue; fi
   owner=$(pid_of_bridge "$base")
   if pid_is_alive "$owner"; then
     Array_push kept "dnsmasq of $base"
     echo "$TOOL: keeping the DHCP server of $base (pid $owner is alive)." 1>&2
     continue
   fi
   echo "$TOOL: collecting the DHCP server of $base (pid $owner is gone)." 1>&2
   if [[ $DRY_RUN = 1 ]] || dhcp_stop "$base"; then
     Array_push collected "dnsmasq of $base"
   else
     Array_push LEFTOVERS "dnsmasq of $base"
   fi
 done

 REPORT[collected]=$(Array_to_json collected)
 REPORT[kept]=$(Array_to_json kept)
 if (( ${#LEFTOVERS[@]} > 0 )); then
   fail E_ROLLBACK_INCOMPLETE "${#LEFTOVERS[@]} dead artefact(s) could not be collected"
 fi
 REPORT[ok]=true
 finish 0
}

# --- selftest: a network namespace plays the guest

# guest_up NS VETH PEER BRIDGE NET: a network namespace playing a virtual machine
# behind BRIDGE, addressed <NET>.2 with <NET>.1 as its default route. Returns 1
# without exiting -- the caller counts failures, it does not abort.
function guest_up {
 local ns=$1 veth=$2 peer=$3 br=$4 net=$5
 sudo_test_run "$IP" link add "$veth" type veth peer name "$peer" &&
 sudo_test_run "$IP" link set "$veth" master "$br" &&
 sudo_test_run "$IP" link set "$veth" up &&
 sudo_test_run "$IP" netns add "$ns" &&
 sudo_test_run "$IP" link set "$peer" netns "$ns" &&
 sudo_test_run "$IP" -netns "$ns" addr add "$net.2/24" dev "$peer" &&
 sudo_test_run "$IP" -netns "$ns" link set lo up &&
 sudo_test_run "$IP" -netns "$ns" link set "$peer" up &&
 sudo_test_run "$IP" -netns "$ns" route add default via "$net.1"
}

function guest_down {
 local ns=$1 veth=$2
 sudo_test_run "$IP" netns del "$ns" >/dev/null 2>&1 || true
 if link_exists "$veth"; then sudo_test_run "$IP" link del "$veth" >/dev/null 2>&1 || true; fi
}

# The selftest proves TWO things at once since episode 7: that a guest behind the
# bridge reaches the Internet without the host being touched, and that ONE
# process may hold SEVERAL such bridges -- two components, two private /24, one
# taken down without disturbing the other.
# ipv6_privilege_available: may WE post the IPv6 gate without a password here?
# The gate takes no argument, so there is no harmless call to probe with (unlike
# dnsmasq's `start' on an unknown bridge): we ask sudo itself, which answers
# without running anything. A `sudo -l' that needs authentication answers no
# under `-n', so this may say no where the rule would in fact have said yes --
# a skipped leg, reported as skipped, never a false success.
function ipv6_privilege_available {
 if [[ $SUDO_INTERACTIVE = 1 ]]; then return 0; fi
 sudo -n -l -- "$IPV6_HELPER" enable >/dev/null 2>&1
}

# dhcp_privilege_available: may WE start the DHCP server without a password
# here? Probed the way marionnet-lanbridge.sh probes block (c) -- by running a
# real command of the list which does nothing (an unknown bridge), and reading
# WHO answers: a message from the helper means sudo let it through, a message
# from sudo means the rule does not cover this path. It usually does not in a
# source tree: the sudoers rule names the INSTALLED script.
function dhcp_privilege_available {
 # --sudo-interactive means a human is here and may type a password: the DHCP
 # legs then run even from a source tree, where the rule (which names the
 # INSTALLED script) cannot apply.
 if [[ $SUDO_INTERACTIVE = 1 ]]; then return 0; fi
 local output
 output=$(LC_ALL=C sudo -n "$DHCP_HELPER" start "${BRIDGE_PREFIX}999999" 192.168.101 2>&1) || true
 [[ $output == *"marionnet-dnsmasq.sh:"* ]]
}

function do_selftest {
 resolve_binaries
 local failures=0 index up_json br net ns veth peer
 local dhcp_flag=() dhcp_tested=false
 local ipv6_flag=() ipv6_tested=false ipv6_forwarding_was
 # A prefix chosen for the test alone, unlikely to be routed anywhere: the point
 # is to prove the advertisement machinery, not to reach the IPv6 Internet.
 local selftest_address6=fd00:192:168:254::1/64
 ipv6_forwarding_was=$(cat /proc/sys/net/ipv6/conf/all/forwarding 2>/dev/null || echo 0)
 OWNER_PID=$$
 Array_make __st_bridges
 Array_make __st_nets
 Array_make __st_tags

 echo "== 1. bringing TWO NAT bridges up, for the same pid" 1>&2
 # Only the FIRST one gets a DHCP server: two components must be two independent
 # networks, and the second bridge staying without a server is part of that.
 if [[ ! -x $DHCP_HELPER ]]; then
   Array_push WARNINGS "$DHCP_HELPER is missing, the DHCP legs were skipped"
   echo "$TOOL: SKIPPING the DHCP legs: $DHCP_HELPER is missing." 1>&2
 elif ! dhcp_privilege_available; then
   Array_push WARNINGS "sudo does not cover $DHCP_HELPER here, the DHCP legs were skipped"
   echo "$TOOL: SKIPPING the DHCP legs: sudo -n does not cover $DHCP_HELPER (the rule names the INSTALLED path)." 1>&2
 else
   dhcp_tested=true
 fi
 # The IPv6 legs need the gate -- whose sudoers lines name the INSTALLED script --
 # and the advertisement server, which is the same dnsmasq as above. They also
 # need an uplink this host may simply not have: `--assume-ipv6-uplink' supplies
 # THAT, and only that. Everything else below is the real thing (a real address on
 # the bridge, the real gate, real advertisements).
 if [[ ! -x $IPV6_HELPER ]]; then
   Array_push WARNINGS "$IPV6_HELPER is missing, the IPv6 legs were skipped"
   echo "$TOOL: SKIPPING the IPv6 legs: $IPV6_HELPER is missing." 1>&2
 elif ! $dhcp_tested; then
   Array_push WARNINGS "the IPv6 legs need the dnsmasq legs, which were skipped"
   echo "$TOOL: SKIPPING the IPv6 legs: nothing could advertise the prefix." 1>&2
 elif ! ipv6_privilege_available; then
   Array_push WARNINGS "sudo does not cover $IPV6_HELPER here, the IPv6 legs were skipped"
   echo "$TOOL: SKIPPING the IPv6 legs: sudo -n does not cover $IPV6_HELPER (the rule names the INSTALLED path)." 1>&2
 else
   ipv6_tested=true
   resolve_binaries6
 fi
 local forced=()
 if [[ -n $FORCED_SUBNET ]]; then forced=(--subnet "$FORCED_SUBNET"); fi
 # By DEFAULT the sub-invocations keep `sudo -n': that the product path needs no
 # password is precisely what this test proves. --sudo-interactive is propagated
 # only when a human asked for it (typically to exercise the DHCP legs from a
 # source tree, where the sudoers rule cannot name this script).
 local sudo_flag=()
 if [[ $SUDO_INTERACTIVE = 1 ]]; then sudo_flag=(--sudo-interactive); fi
 for index in 1 2; do
   dhcp_flag=()
   if [[ $index = 1 ]] && $dhcp_tested; then dhcp_flag=(--dhcp); fi
   ipv6_flag=()
   if [[ $index = 1 ]] && $ipv6_tested; then
     ipv6_flag=(--ipv6 "$selftest_address6" --radvd --assume-ipv6-uplink)
   fi
   # A sub-invocation: `up' owns its own transaction and its own report. Only
   # the first instance honours --subnet; the second must find its own, which is
   # precisely the property being tested.
   if ! up_json=$("$0" up --owner-pid $$ --instance "$index" "${forced[@]}" "${dhcp_flag[@]}" "${ipv6_flag[@]}" "${sudo_flag[@]}"); then
     # Whatever came up before must not be left behind by a failing selftest.
     "$0" down --owner-pid $$ --instance 1 "${sudo_flag[@]}" >/dev/null 2>&1 || true
     fail E_INTERNAL "the 'up' leg of instance $index failed: $up_json"
   fi
   forced=()
   br=$(jq -r '.bridge' <<<"$up_json")
   net=$(jq -r '.subnet' <<<"$up_json")
   require_bridge "$br"; require_subnet "$net"
   Array_push __st_bridges "$br"
   Array_push __st_nets "$net"
   Array_push __st_tags "$(tag_of "$br")"
   echo "$TOOL: instance $index is $br on $net.0/24" 1>&2
 done
 if [[ ${__st_nets[0]} = "${__st_nets[1]}" ]]; then
   echo "$TOOL: the two instances got the SAME subnet ${__st_nets[0]}." 1>&2
   failures=$((failures + 1))
 fi
 # What `up' reports must be what the system shows, and BR/NET must be set for
 # the final assertions even if a leg below fails early.
 BR=${__st_bridges[0]}; NET=${__st_nets[0]}; TAG=${__st_tags[0]}

 echo "== 2. attaching one netns guest to each bridge" 1>&2
 for index in 0 1; do
   ns="mnbrns$$x$((index + 1))"; veth="vnbr$$a$((index + 1))"; peer="vnbr$$b$((index + 1))"
   guest_up "$ns" "$veth" "$peer" "${__st_bridges[index]}" "${__st_nets[index]}" \
     || { echo "$TOOL: could not build the test guest $ns." 1>&2; failures=$((failures + 1)); }
 done

 if (( failures == 0 )); then
   echo "== 3. from each guest: ICMP to the outside" 1>&2
   for index in 1 2; do
     sudo_test_run "$IP" netns exec "mnbrns$$x$index" ping -c1 -W3 9.9.9.9 1>&2 \
       || failures=$((failures + 1))
   done
   if $ipv6_tested; then
     echo "== 3 bis. the first guest AUTOCONFIGURES in IPv6, from our advertisements" 1>&2
     local ns6="mnbrns$$x1" peer6="vnbr$$b1" prefix6="${selftest_address6%1/64}" got6="" attempt
     # What a SLAAC address of ours looks like textually: the four groups of the
     # prefix, then a colon. NOT `$prefix6*': that ends in `::', which appears
     # nowhere in `fd00:192:168:254:1829:cdff:fef5:b5ce' -- the guest was
     # correctly configured and the leg called it a failure (episode 55).
     local groups6="${selftest_address6%%::*}:"
     # A network namespace is a host: it accepts advertisements unless told
     # otherwise, and nothing here tells it otherwise. This polls instead of
     # sleeping a fixed time -- the advertisement answers the guest's own
     # solicitation, so it normally arrives at once and only DAD takes a second.
     for attempt in 1 2 3 4 5 6 7 8 9 10; do
       # `|| got6=""': a pipeline whose status nobody consumes is an abort site
       # under `set -e' + `pipefail' -- that is exactly how step 4 bis used to
       # end the whole selftest (episode 55).
       got6=$(sudo_test_run "$IP" -netns "$ns6" -6 -oneline addr show dev "$peer6" scope global 2>/dev/null \
              | awk '{print $4; exit}') || got6=""
       if [[ -n $got6 ]]; then break; fi
       sleep 1
     done
     if [[ $got6 == "$groups6"* ]]; then
       echo "$TOOL: the guest configured itself as $got6 out of ${prefix6}/64." 1>&2
     else
       echo "$TOOL: no address from ${prefix6}/64 on the guest (got '${got6:-nothing}')." 1>&2
       failures=$((failures + 1))
     fi
     if ! sudo_test_run "$IP" netns exec "$ns6" ping -6 -c1 -W3 "${prefix6}1" 1>&2; then
       echo "$TOOL: the guest cannot reach the bridge at ${prefix6}1." 1>&2
       failures=$((failures + 1))
     fi
     if ! sudo_test_run "$IP" -netns "$ns6" -6 route show default | grep -q .; then
       echo "$TOOL: the guest learnt no IPv6 default route from the advertisements." 1>&2
       failures=$((failures + 1))
     fi
     # And the instance that asked for nothing must advertise nothing: two
     # components, two independent networks, in IPv6 as in IPv4.
     if sudo_test_run "$IP" -netns "mnbrns$$x2" -6 -oneline addr show dev "vnbr$$b2" scope global 2>/dev/null \
        | grep -q inet6; then
       echo "$TOOL: the guest of instance 2 got a global IPv6 address nobody advertised." 1>&2
       failures=$((failures + 1))
     fi
   fi

   echo "== 4. from the first guest: UDP/53 to the outside" 1>&2
   if command -v dig >/dev/null; then
     sudo_test_run "$IP" netns exec "mnbrns$$x1" dig +short +time=3 +tries=1 @9.9.9.9 example.org 1>&2 \
       || failures=$((failures + 1))
   else
     Array_push WARNINGS "dig is not installed, the DNS leg was skipped (install dnsutils)"
     echo "$TOOL: dig not installed, skipping the DNS leg." 1>&2
   fi

   if $dhcp_tested; then
     echo "== 4 bis. the first guest ASKS for its address, instead of being given one" 1>&2
     if command -v dhcpcd >/dev/null; then
       local ns1="mnbrns$$x1" peer1="vnbr$$b1" net1=${__st_nets[0]} leased="" attempt
       sudo_test_run "$IP" -netns "$ns1" addr flush dev "$peer1" || true
       # -C resolv.conf: the namespace shares the host's filesystem, and a DHCP
       # client rewriting /etc/resolv.conf of this machine would be a fine way
       # to break the developer's own network from inside a test.
       #
       # No `-1': measured on dhcpcd 10.0.6, oneshot means "leave as soon as a
       # lease is OFFERED", and it leaves in the middle of the ARP probe --
       # returning 0 with the lease written on the server side and NO address on
       # the interface. The leg then read nothing and blamed a server that had
       # done its job. Without it dhcpcd configures the interface and forks; the
       # `dhcpcd -k' below is what stops it.
       if sudo_test_run "$IP" netns exec "$ns1" dhcpcd -q -t 15 -C resolv.conf "$peer1" 1>&2; then
         # Polled, and the status of the pipeline consumed: a bare `x=$(a | b)'
         # whose grep matches nothing returns 1 under `pipefail', and the ERR
         # trap turned that into `E_INTERNAL: unexpected failure (status 1)' --
         # the whole selftest gone, at the one place where a missing address is
         # precisely the thing being measured (episode 55).
         for attempt in 1 2 3 4 5 6 7 8 9 10; do
           leased=$(sudo_test_run "$IP" -netns "$ns1" -4 -oneline addr show dev "$peer1" \
                    | awk '{print $4; exit}') || leased=""
           leased=${leased%/*}
           if [[ -n $leased ]]; then break; fi
           sleep 1
         done
       fi
       if [[ $leased =~ ^${net1//./\.}\.(1[0-9][0-9]|200)$ ]]; then
         echo "$TOOL: the guest was handed $leased by our dnsmasq." 1>&2
       else
         echo "$TOOL: no lease inside $net1.100-$net1.200 (got '${leased:-nothing}')." 1>&2
         failures=$((failures + 1))
       fi
       # The following legs expect the static addressing of guest_up.
       sudo_test_run "$IP" netns exec "$ns1" dhcpcd -k "$peer1" >/dev/null 2>&1 || true
       sudo_test_run "$IP" -netns "$ns1" addr flush dev "$peer1" || true
       sudo_test_run "$IP" -netns "$ns1" addr add "$net1.2/24" dev "$peer1" || true
       sudo_test_run "$IP" -netns "$ns1" route add default via "$net1.1" || true
       # And the bridge that did NOT ask for a server must not have one: two
       # components, two independent networks.
       if dhcp_running_pid "${__st_bridges[1]}" >/dev/null; then
         echo "$TOOL: instance 2 has a DHCP server nobody asked for." 1>&2
         failures=$((failures + 1))
       fi
     else
       Array_push WARNINGS "dhcpcd is not installed, the DHCP lease leg was skipped"
       echo "$TOOL: dhcpcd not installed, skipping the lease leg." 1>&2
     fi
   fi

   echo "== 5. taking instance 1 down: instance 2 must survive it" 1>&2
   guest_down "mnbrns$$x1" "vnbr$$a1"
   "$0" down --owner-pid $$ --instance 1 "${sudo_flag[@]}" >/dev/null || failures=$((failures + 1))
   if link_exists "${__st_bridges[0]}"; then
     echo "$TOOL: ${__st_bridges[0]} survived its own down." 1>&2
     failures=$((failures + 1))
   fi
   if ! link_exists "${__st_bridges[1]}"; then
     echo "$TOOL: ${__st_bridges[1]} disappeared with the OTHER instance." 1>&2
     failures=$((failures + 1))
   elif ! sudo_test_run "$IP" netns exec "mnbrns$$x2" ping -c1 -W3 9.9.9.9 1>&2; then
     echo "$TOOL: the surviving guest lost the outside after the other down." 1>&2
     failures=$((failures + 1))
   fi
 fi

 echo "== 6. tearing everything down" 1>&2
 guest_down "mnbrns$$x1" "vnbr$$a1"
 guest_down "mnbrns$$x2" "vnbr$$a2"
 for index in 1 2; do
   # Idempotent: instance 1 is normally already down at step 5.
   "$0" down --owner-pid $$ --instance "$index" "${sudo_flag[@]}" >/dev/null || failures=$((failures + 1))
 done

 echo "== 7. asserting that nothing survives" 1>&2
 for index in 0 1; do
   if link_exists "${__st_bridges[index]}"; then
     Array_push LEFTOVERS "bridge ${__st_bridges[index]}"; failures=$((failures + 1))
   fi
   if tagged_rules_exist "${__st_tags[index]}"; then
     Array_push LEFTOVERS "iptables rules tagged ${__st_tags[index]}"; failures=$((failures + 1))
   fi
   if dhcp_running_pid "${__st_bridges[index]}" >/dev/null; then
     Array_push LEFTOVERS "dnsmasq of ${__st_bridges[index]}"; failures=$((failures + 1))
   fi
   if $ipv6_tested && tagged6_rules_exist "${__st_tags[index]}"; then
     Array_push LEFTOVERS "ip6tables rules tagged ${__st_tags[index]}"; failures=$((failures + 1))
   fi
 done
 # The gate is the one artefact that is NOT per bridge: it must be gone, and the
 # host's own forwarding must be exactly what it was before the test.
 if $ipv6_tested; then
   if ipv6_gate_posted; then
     Array_push LEFTOVERS "the IPv6 gate ($IPV6_STATE_FILE)"; failures=$((failures + 1))
   fi
   local forwarding_now; forwarding_now=$(cat /proc/sys/net/ipv6/conf/all/forwarding 2>/dev/null || echo 0)
   if [[ $forwarding_now != "$ipv6_forwarding_was" ]]; then
     Array_push LEFTOVERS "net.ipv6.conf.all.forwarding left at $forwarding_now (was $ipv6_forwarding_was)"
     failures=$((failures + 1))
   fi
 fi
 for index in 1 2; do
   if "$IP" netns list 2>/dev/null | grep -qw "mnbrns$$x$index"; then
     Array_push LEFTOVERS "netns mnbrns$$x$index"; failures=$((failures + 1))
   fi
 done

 REPORT[bridges]=$(Array_to_json __st_bridges)
 REPORT[subnets]=$(Array_to_json __st_nets)
 REPORT[dhcp_tested]=$dhcp_tested
 REPORT[ipv6_tested]=$ipv6_tested
 REPORT[ip_forward]=$(cat /proc/sys/net/ipv4/ip_forward)
 REPORT[ipv6_forwarding]=$(cat /proc/sys/net/ipv6/conf/all/forwarding 2>/dev/null || echo 0)
 if (( failures == 0 )); then
   echo "$TOOL: SELFTEST PASSED (two independent private networks, both guests reached the Internet, host untouched)." 1>&2
   REPORT[ok]=true
   finish 0
 fi
 echo "$TOOL: SELFTEST FAILED." 1>&2
 REPORT[ok]=false
 REPORT[error]=E_INTERNAL
 REPORT_TEXT[message]="$failures leg(s) of the selftest failed"
 finish 1
}

# --- The sudoers material
#
# THE source of the privileged command list: bin/scripts/marionnet-sudoers.sh
# derives its rule from this, it does not maintain a second copy.

function do_print_privileged_commands {
 resolve_binaries
 # ip6tables ships in the same package as iptables, so this resolves wherever the
 # IPv4 half does; a host missing it could not be granted the IPv6 lines anyway.
 resolve_binaries6
 # Since episode 50 what sudo is asked for is NOT the list of `ip'/`iptables'
 # commands below: it is the list of DOOR VERBS that run them. The commands
 # themselves are kept in the text, because they are what the door does and an
 # administrator is entitled to read it -- but no sudoers rule names them any more.
 Array_make commands \
   "$SELF priv link-add <BR>" \
   "$SELF priv link-del <BR>" \
   "$SELF priv link-up <BR>" \
   "$SELF priv link-down <BR>" \
   "$SELF priv addr-add <BR> <NET>" \
   "$SELF priv addr-del <BR> <NET>" \
   "$SELF priv forward-on" \
   "$SELF priv forward-off" \
   "$SELF priv nat-add <BR> <NET>" \
   "$SELF priv nat-del <BR> <NET>" \
   "$SELF priv fwd-out-add <BR>" \
   "$SELF priv fwd-out-del <BR>" \
   "$SELF priv fwd-in-add <BR>" \
   "$SELF priv fwd-in-del <BR>" \
   "$SELF priv save4" \
   "$SELF priv addr6-add <BR> <A6>" \
   "$SELF priv addr6-del <BR> <A6>" \
   "$SELF priv nat6-add <BR> <PREFIX6>" \
   "$SELF priv nat6-del <BR> <PREFIX6>" \
   "$SELF priv fwd6-out-add <BR>" \
   "$SELF priv fwd6-out-del <BR>" \
   "$SELF priv fwd6-in-add <BR>" \
   "$SELF priv fwd6-in-del <BR>" \
   "$SELF priv save6" \
   "$DHCP_HELPER start <BR> <NET>" \
   "$DHCP_HELPER start-both <BR> <NET> <A6>" \
   "$DHCP_HELPER start-ra <BR> <NET> <A6>" \
   "$IPV6_HELPER enable" \
   "$IPV6_HELPER disable"
 REPORT[commands]=$(Array_to_json commands)
 REPORT[bridge_pattern]="${BRIDGE_PREFIX}*"
 REPORT[tag_prefix]=$TAG_PREFIX
 REPORT[ok]=true
 cat 1>&2 <<EOF
# Privileged commands used by the automatic private NAT bridge (option A).
# <BR> is ${BRIDGE_PREFIX}<pid> or ${BRIDGE_PREFIX}<pid>-<instance> (one bridge per NAT bridge
# component), <NET> the chosen /24 prefix, <A6> the address <prefix>::1/64 and
# <PREFIX6> the network <prefix>:: it belongs to.
#
# EVERY LINE BELOW IS A DOOR, AND THAT IS THE POINT (episode 50). Not one of them
# carries a wildcard inside an argument, so every one of them can be granted on
# sudo-rs -- the \`sudo' of Ubuntu 26.04 -- which refuses a \`*' anywhere but as the
# LAST argument of a command, and rejects the whole file when it finds one. Until
# episode 50 this block scoped \`$IP addr add *.1/24 dev ${BRIDGE_PREFIX}*' and a
# dozen of the same shape, and there was no way to write them otherwise: a bridge
# is named after a pid and its /24 is chosen at run time.
#
# The tap attachment needs nothing here either: it goes through the door of the
# socle since episode 49 (marionnet-tap.sh create-bridged <TAP> <BR>).
$(printf '%s\n' "${commands[@]}")
#
# What each verb of \`priv' actually runs, in root, once it has checked its
# arguments against anchored regexps and BUILT the comment tag itself
# (${TAG_PREFIX}:<BR>, never an argument):
#   $IP link add <BR> type bridge          $IP link del <BR>
#   $IP link set <BR> up|down              $IP addr add|del <NET>.1/24 dev <BR>
#   $SYSCTL -q -w net.ipv4.ip_forward=1|0
#   $IPTABLES -t nat -{A,D} POSTROUTING -s <NET>.0/24 ! -o <BR> -m comment --comment <TAG> -j MASQUERADE
#   $IPTABLES -{A,D} FORWARD -i <BR> ! -o <BR> -m comment --comment <TAG> -j ACCEPT
#   $IPTABLES -{A,D} FORWARD -o <BR> -m conntrack --ctstate RELATED,ESTABLISHED -m comment --comment <TAG> -j ACCEPT
#   $IPTABLES_SAVE                         (save4, read only)
#   $IP -6 addr add <A6> dev <BR> nodad    $IP -6 addr del <A6> dev <BR>
#   $IP6TABLES -t nat -{A,D} POSTROUTING -s <PREFIX6>/64 ! -o <BR> -m comment --comment <TAG> -j MASQUERADE
#   $IP6TABLES -{A,D} FORWARD -i <BR> ! -o <BR> -m comment --comment <TAG> -j ACCEPT
#   $IP6TABLES -{A,D} FORWARD -o <BR> -m conntrack --ctstate RELATED,ESTABLISHED -m comment --comment <TAG> -j ACCEPT
#   $IP6TABLES_SAVE                        (save6, read only)
#
# The three ${DHCP_HELPER##*/} lines are the DHCP/DNS service (episode 10c), and they
# were already a door for the very same reason -- a sudoers rule whose arguments
# contain a wildcard lets extra words through (measured: with
# \`$IP link add ${BRIDGE_PREFIX}* type bridge' installed, \`ip link add ${BRIDGE_PREFIX}1 --INJECT type
# bridge' is accepted), so a \`dnsmasq ... --pid-file=* ...' rule would also accept
# \`--dhcp-script=/tmp/evil', arbitrary code as root. Nothing grants the right to
# STOP the server: it drops to the user, who owns it.
#
# The last two lines are the IPv6 gate (episode 11), and they take NO argument at
# all. Turning the host into an IPv6 router is three sysctl writes whose keys must
# be exact, and the gate also remembers the values it overwrote, which no sudoers
# rule could do.
#
# Test harness only (selftest), NOT part of what Marionnet needs -- and never
# granted without a password: it asks for an interactive sudo instead.
#   $IP link add/del <VETH> type veth peer name <PEER>
#   $IP netns add/del/exec <NS> ...
EOF
 finish 0
}

# --- Usage and argument parsing

function usage {
 cat 1>&2 <<EOF
Usage: $TOOL up     [OPTION]...        # create the NAT bridge (idempotent)
       $TOOL down   [OPTION]...        # remove it and its rules (idempotent)
       $TOOL status [OPTION]...        # what exists, for one pid or for all
       $TOOL check-ipv6                # may this host do IPv6? (no privilege needed)
       $TOOL check-privileges          # is the sudoers rule of block (b) enough?
       $TOOL gc                        # remove the artefacts of DEAD owners only
       $TOOL selftest                  # up + a netns guest + ping/DNS + down + assert clean
                                       #   (MAY ASK FOR A PASSWORD: its veth/netns guest is
                                       #   test-only and not in the sudoers rule, on purpose)
       $TOOL print-privileged-commands # the sudo commands used, for the sudoers rule

Options:
  --owner-pid PID     name the artefacts after PID (default: the caller, \$PPID).
                      Marionnet passes its own pid, so that the bridge lives and
                      dies with it.
  --instance N        which bridge OF THAT PID: \`${BRIDGE_PREFIX}<pid>-N' instead of
                      \`${BRIDGE_PREFIX}<pid>'. One Marionnet may hold several NAT bridge
                      components, each with its own /24. Omitted, the name is
                      the unsuffixed one -- and \`status'/\`gc' see both shapes.
  --dhcp              also serve DHCP and DNS on the bridge (dnsmasq bound to it
                      alone, guests get <NET>.100-<NET>.200, gateway and DNS
                      <NET>.1). Started as root by marionnet-dnsmasq.sh, which
                      immediately drops it to the calling user -- so \`down' and
                      \`gc' stop it WITHOUT any privilege. Omitted, nothing runs
                      and guests are configured by hand, as before.
  --ipv6 A6           also address the bridge in IPv6 and NAT66 its /64 to the
                      outside. A6 is <prefix>::1/64 in lower case, e.g.
                      fd00:192:168:101::1/64 -- the bridge takes ::1 of its /64
                      as it takes .1 of its /24. IGNORED, with the warning
                      E_NO_IPV6_UPLINK, on a host with no global IPv6 address or
                      no IPv6 default route: announcing a router that cannot
                      route would be a lie. Turning IPv6 forwarding on makes the
                      whole host a router, so accept_ra is raised to 2 at the
                      same time (marionnet-ipv6.sh, the shared IPv6 gate), and
                      both are restored when the last such bridge goes down.
  --radvd             advertise the /64 on the bridge (dnsmasq --enable-ra,
                      ra-only: stateless autoconfiguration, no DHCPv6), with the
                      bridge as default router and DNS server. Needs --ipv6.
  --subnet PREFIX     force the /24, e.g. --subnet 192.168.101 (default: the
                      first candidate free of the host's routes and addresses).
                      A forced prefix the host already uses is refused
                      (E_SUBNET_IN_USE), not stolen.
  --candidates A,B,C  replace the default candidate list
  --state-dir DIR     where to remember whether WE turned ip_forward on
                      (default: \$MARIONNET_NATBRIDGE_STATE_DIR or $STATE_DIR)
  --dry-run           print the report and the commands, change nothing
  --sudo-interactive  use \`sudo' instead of \`sudo -n' (allows a password prompt)

Output: stdout is ALWAYS exactly one JSON object, on one line, success or
failure; stderr is the human trace; the exit status is 0 on success. The JSON
carries a symbolic error code among: E_USAGE, E_BAD_PID, E_BAD_INSTANCE,
E_BAD_SUBNET, E_NO_IPROUTE2, E_NO_IPTABLES, E_NO_SYSCTL, E_NO_DNSMASQ,
E_SUDO_DENIED, E_NO_FREE_SUBNET, E_SUBNET_IN_USE, E_ROLLBACK_INCOMPLETE,
E_INTERNAL, E_BAD_ADDRESS6, E_ADDRESS6_IN_USE, E_NO_IP6TABLES. One code appears
only among the WARNINGS, never as an error: E_NO_IPV6_UPLINK, the host that
cannot do IPv6 at all.

The host interface, its address and its routes are NEVER touched: that is the
whole point. Everything created here is undone by \`down' (and by \`gc' after a
crash).
EOF
}

function parse_options {
 while (( $# > 0 )); do
   case $1 in
     --owner-pid)   OWNER_PID=${2:-}; require_pid "$OWNER_PID"; shift 2 ;;
     --instance)    INSTANCE=${2:-}; require_instance "$INSTANCE"; shift 2 ;;
     --subnet)      FORCED_SUBNET=${2:-}; require_subnet "$FORCED_SUBNET"; shift 2 ;;
     --candidates)  String_split "${2:-}" "," CANDIDATE_NETS
                    (( ${#CANDIDATE_NETS[@]} > 0 )) || fail E_USAGE "--candidates: empty list"
                    local net; for net in "${CANDIDATE_NETS[@]}"; do require_subnet "$net"; done
                    shift 2 ;;
     --state-dir)   STATE_DIR=${2:-}
                    [[ -n $STATE_DIR ]] || fail E_USAGE "--state-dir: empty path"
                    shift 2 ;;
     --dhcp)             WANT_DHCP=1; shift ;;
     --ipv6)        FORCED_ADDRESS6=${2:-}; require_address6 "$FORCED_ADDRESS6"; shift 2 ;;
     --radvd)            WANT_RADVD=1; shift ;;
     --dry-run)          DRY_RUN=1; shift ;;
     --sudo-interactive) SUDO_INTERACTIVE=1; shift ;;
     --fail-after)  FAIL_AFTER=${2:-}; shift 2 ;;   # test only, see the plan § A8.4
     # Test only, and never passed by Marionnet: pretend this host has an IPv6
     # uplink. Without it the IPv6 half cannot be exercised at all on a host that
     # has no IPv6 -- the legs would be skipped, which is precisely the product
     # behaviour and precisely what makes them unprovable here.
     --assume-ipv6-uplink) ASSUME_IPV6_UPLINK=1; shift ;;
     *)             usage; fail E_USAGE "unexpected argument '$1'" ;;
   esac
 done
}

ACTION=${1:-}
shift || true
case $ACTION in
  up|down)   parse_options "$@"; [[ -n $OWNER_PID ]] || OWNER_PID=$PPID
             if [[ $ACTION = up ]]; then do_up; else do_down; fi ;;
  status)    parse_options "$@"; do_status ;;
  check-ipv6) parse_options "$@"; do_check_ipv6 ;;
  check-privileges) parse_options "$@"; do_check_privileges ;;
  gc)        parse_options "$@"; do_gc ;;
  selftest)  parse_options "$@"; do_selftest ;;
  print-privileged-commands) parse_options "$@"; do_print_privileged_commands ;;
  -h|--help) ACTION=help; usage; REPORT[ok]=true; finish 0 ;;
  *)         ACTION=${ACTION:-none}; usage; fail E_USAGE "unknown subcommand '$ACTION'" ;;
esac
