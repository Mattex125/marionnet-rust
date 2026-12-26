#!/bin/bash
# THE EMULATOR THE UML KERNEL RUNS, so that the helper it runs INSIDE it is
# ours.  Work-stream `marionnet-uml-mconsole', episode 2.
#
# The kernel opens a console by running the first field of `xterm=<emulator>,
# <title switch>,<exec switch>' with an argv it has prepared itself:
#
#   <us> -T "Virtual Console #0 (m1)" -e /usr/lib//uml/port-helper -uml-socket /tmp/xterm-pipeXXX
#
# That path is COMPILED INTO THE KERNEL (measured with `strings' on the
# published kernels linux-6.12.95 and linux-3.2.64-ghost) and the file it names
# belongs to the package uml-utilities -- the one dependency this work-stream is
# removing. The kernel offers no variable for the xterm channel: UML_PORT_HELPER
# is read by the `port:' channel alone (measured twice, see
# marionnet-terminal-record.sh). So the only hook is the emulator itself, and
# what we do with it is one substitution: replace that argument with our own
# binary, then run what was going to be run anyway.
#
# THE ARGUMENT IS REWRITTEN, NOT THE FILE.  Nothing is installed into
# /usr/lib/uml: that directory belongs to a distribution's package, writing
# there needs root at every installation, and a testing profile could not do it
# at all.
#
# TWO VARIABLES, set per UML process by simulation_level.ml:
#
#   MARIONNET_UML_PORT_HELPER  our port-helper (absolute path)
#   MARIONNET_UML_XTERM_NEXT   what to exec: the real terminal emulator, or the
#                              terminal recorder when a session is being recorded
#                              (that script then relaunches the real emulator)
#
# WHY IT SOURCES NO LIBRARY, bashbricks included, AND HAS NO `set -e'.  Same
# reasoning as marionnet-terminal-record.sh, its sibling on this same hook: the
# kernel execs us with a reduced environment and PATH=:/bin:/usr/bin/:/usr/lib//uml,
# from a directory unrelated to the source tree; and a terminal which fails to
# open is a student who cannot work. Every branch below therefore ends in an
# exec, and anything missing degrades to the untouched command line rather than
# aborting.

helper="${MARIONNET_UML_PORT_HELPER:-}"
next="${MARIONNET_UML_XTERM_NEXT:-xterm}"

args=()
if [[ -n "$helper" && -x "$helper" ]]; then
  for a in "$@"; do
    # The kernel writes it with a doubled slash (/usr/lib//uml/port-helper); match
    # on the file name, which is what stays true whatever the kernel wrote.
    case "${a##*/}" in
      port-helper) args+=("$helper") ;;
      *)           args+=("$a") ;;
    esac
  done
  # A terminal that ends without opening (no screen, options that it does not take) leaves the
  # kernel waiting for ever, halfway through the boot of its machine: somebody watches over it,
  # until the kernel has its terminal. $$ is what this script becomes, the last word the socket.
  ( "$helper" -watch $$ "${!#}" < /dev/null > /dev/null 2>&1 & )
else
  args=("$@")
fi

# options before the terminal's own (the colours of the window's dark style)
read -r -a extra <<< "${MARIONNET_UML_XTERM_ARGS:-}"
exec "$next" "${extra[@]}" "${args[@]}"
