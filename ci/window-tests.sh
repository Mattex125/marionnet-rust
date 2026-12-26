#!/bin/bash
# ci/window-tests.sh pack DIR          — the tests of the window as `cargo test --release` built
#                                        them, copied to DIR
# ci/window-tests.sh play IMAGE DIR SHARE — those of DIR in a fresh container of IMAGE (debian:13,
#                                        ubuntu:26.04, archlinux:latest), with the GTK it has.
#                                        SHARE: the guest images, or their skeleton
# Two at a time. Those that fail become annotations of the job, with what they said.
# On a computer behind a proxy: MRN_CONTAINER_PRELUDE and DOCKER_ARGS, as in
# packaging/test/run-in-container.sh.
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
tests=(smoke canvas editing inspector tables presets a11y keyboard)
here=$(cd "$(dirname "$0")/.." && pwd)

case ${1:-} in
  pack)
    dest=${2:?usage: ci/window-tests.sh pack DIR}
    mkdir -p "$dest"
    # (in colours, as GitHub has it, its words are not found)
    built=$(CARGO_TERM_COLOR=never cargo test --release -p marionnet-gui --no-run 2>&1) \
      || { echo "$built" >&2; exit 1; }
    for t in "${tests[@]}"; do
      program=$(sed -n "s|^ *Executable tests/$t\.rs (\(.*\))\$|\1|p" <<<"$built")
      cp "$here/$program" "$dest/$t" 2>/dev/null || cp "$program" "$dest/$t"
    done ;;
  play)
    image=${2:?usage: ci/window-tests.sh play IMAGE DIR SHARE}
    dir=$(cd "${3:?}" && pwd) share=$(cd "${4:?}" && pwd)
    # the sources where they were when the tests were built: some read a file of theirs
    # shellcheck disable=SC2086
    docker run --rm ${DOCKER_ARGS:-} -v "$here:$here:ro" -v "$dir:/tests:ro" -v "$share:/share:ro" \
      -w "$here" "$image" bash -c "${MRN_CONTAINER_PRELUDE:-true} && ci/window-tests.sh inside" ;;
  inside)
    if command -v pacman >/dev/null; then
      RETRY_SECONDS=600 ci/retry.sh 3 pacman -Syu --noconfirm --needed gtk4 libadwaita gtksourceview5 graphviz vde2 \
        xorg-server-xvfb xorg-xauth xdotool cantarell-fonts ttf-dejavu >/dev/null
      pacman -Q gtk4 libadwaita
    else
      ci/apt-install.sh --no-install-recommends libgtk-4-1 libadwaita-1-0 libgtksourceview-5-0 \
        graphviz vde2 xvfb xauth xdotool fonts-cantarell fonts-dejavu-core >/dev/null
      dpkg-query -W libgtk-4-1 libadwaita-1-0
    fi
    export GDK_BACKEND=x11 GSK_RENDERER=cairo NO_AT_BRIDGE=1 GTK_A11Y=none MRN_IMAGES=/share
    mkdir /played
    for t in "${tests[@]}"; do install -m 0755 "/tests/$t" "/played/$t"; done
    cd crates/marionnet-gui
    # a screen for each: two `xvfb-run -a` at once may choose the same
    one() {
      local began=$SECONDS log=/played/$1.log
      if xvfb-run -n "$2" -s "-screen 0 1280x1024x24" timeout 300 "/played/$1" >"$log" 2>&1 \
        && grep -qx "$1: ok" "$log"; then
        echo "ok    $1 ($((SECONDS - began)) s)"
      else
        echo "FAILED $1 ($((SECONDS - began)) s)"
        sed 's/%/%25/g; s/\r/%0D/g' "$log" | tail -n 25 | awk -v t="$1" '
          { text = text $0 "%0A" }
          END { printf "::error title=%s::%s\n", t, substr(text, 1, 3500) }'
        return 1
      fi
    }
    export -f one
    for i in "${!tests[@]}"; do echo "${tests[i]} $((101 + i))"; done \
      | xargs -P 2 -L 1 bash -c 'one "$0" "$1"' ;;
  *)
    sed -n '2,10s/^# //p' "$0" >&2
    exit 2 ;;
esac
