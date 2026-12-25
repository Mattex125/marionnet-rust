#!/bin/bash
# ci/elsewhere.sh BACKEND LEVELS — (branch for trials) in a container where the package has just
# been installed: the suite, with the programs of that distribution
set -euo pipefail
trap 'echo "::error title=elsewhere.sh::line $LINENO: $BASH_COMMAND"' ERR
if command -v pacman >/dev/null; then
  pacman -S --noconfirm --needed jq dnsmasq xdotool xorg-xwininfo strace psmisc iputils socat ttf-dejavu cantarell-fonts >/dev/null 2>&1
  pacman -Q bash tar vde2 xterm iproute2 iptables dnsmasq jq graphviz 2>&1 | tr '\n' ' ' || true
else
  apt-get install -y -q --no-install-recommends jq dnsmasq-base tzdata xdotool x11-utils strace psmisc iputils-ping socat fonts-dejavu-core fonts-cantarell >/dev/null
  dpkg-query -W -f '${Package} ${Version} ' bash tar vde2 xterm iproute2 iptables dnsmasq-base jq graphviz
fi
echo
id mrn >/dev/null 2>&1 || useradd -m -s /bin/bash mrn
marionnet-sudoers.sh install --enable-natbridge mrn >/dev/null
cp -a /src /checkout && cd /checkout && rm -rf results && mkdir results
rc=0
INSTALLED=yes BIN_DIR=/checkout/bin bash ci/suite.sh "$1" "$2" 1 || rc=$?
bash ci/say-failures.sh
# GitHub shows ten errors of a step: the others as warnings
bash ci/say-failures.sh | tail -n +11 | sed 's/^::error /::warning /'
jq -r '.[-1] | "::notice title='"$(. /etc/os-release; echo "$ID $VERSION_ID") $1 ${2//,/ }"'::"
  + (group_by(.outcome) | map("\(.[0].outcome) \(length)") | join(", ")) + " | failed: " + ([.[] | select(.outcome == "FAIL") | .id] | join(" ")) + " | skipped: "
  + ([.[] | select(.outcome == "SKIP") | "\(.id) \(.detail // "" | gsub("[\r\n]"; " ") | .[0:90])"] | join("; "))' results/*-check.json
exit $rc
