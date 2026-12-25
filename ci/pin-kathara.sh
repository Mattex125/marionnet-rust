#!/bin/bash
# ci/pin-kathara.sh — what K3/K4 start in Docker, as pinned in crates/oracle-harness/kathara.lock:
# each image pulled by digest and tagged with the name the labs use, and Kathará's network
# plugin installed from its digest under the name Kathará looks for. Idempotent: what is
# already as pinned is left alone. Needs Docker (as root, or a member of the docker group).
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
lock=$here/crates/oracle-harness/kathara.lock
retry=$here/ci/retry.sh
export RETRY_SECONDS=600

while IFS='=' read -r _ pinned; do
  ref=${pinned%@*}           # kathara/frr:9
  digest=${pinned#*@}        # sha256:…
  repo=${ref%:*}             # kathara/frr
  have=$(docker image inspect --format '{{join .RepoDigests " "}}' "$ref" 2>/dev/null || true)
  if [[ " $have " == *" $repo@$digest "* ]]; then
    continue
  fi
  echo "pin-kathara: $ref -> $digest" >&2
  "$retry" 3 docker pull -q "$repo@$digest" >/dev/null
  docker tag "$repo@$digest" "$ref"
done < <(grep -E '^KATHARA_IMAGE_[A-Z0-9_]+=' "$lock")

# the plugin has an image per processor, each with a name of its own
case $(uname -m) in
  aarch64) pinned=$(sed -n 's/^KATHARA_PLUGIN_ARM64=//p' "$lock") ;;
  *) pinned=$(sed -n 's/^KATHARA_PLUGIN=//p' "$lock") ;;
esac
name=${pinned%@*}            # kathara/katharanp_vde:amd64
digest=${pinned#*@}
repo=${name%:*}
want="docker.io/$repo@$digest"
cur=$(docker plugin inspect --format '{{.PluginReference}}' "$name" 2>/dev/null || true)
if [[ $cur != "$want" ]]; then
  if [[ -n $cur ]]; then
    if [[ -n $(docker network ls -q --filter "driver=$name") ]]; then
      echo "pin-kathara: $name ($cur) is in use by Kathará networks: left as it is" >&2
      exit 0
    fi
    echo "pin-kathara: replacing $name ($cur)" >&2
    docker plugin disable -f "$name" >/dev/null 2>&1 || true
    docker plugin rm -f "$name" >/dev/null
  fi
  echo "pin-kathara: $name -> $digest" >&2
  # disabled: Kathará configures its xtables mount, then enables it. Tried three times; a
  # half-installed plugin is removed before the next try.
  for i in 1 2 3; do
    timeout -k 10 "$RETRY_SECONDS" docker plugin install --grant-all-permissions --disable --alias "$name" \
      "$repo@$digest" >/dev/null && break
    docker plugin rm -f "$name" >/dev/null 2>&1 || true
    ((i < 3)) || { echo "pin-kathara: could not install $name" >&2; exit 1; }
    sleep $((20 * i))
  done
fi
