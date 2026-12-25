#!/bin/bash
# ci/monkey.sh SECONDS SEED… — (branch for trials) in a container where the package has just been installed
set -uo pipefail
lasts=$1; shift
if command -v pacman >/dev/null; then pacman -S --noconfirm --needed xdotool cantarell-fonts ttf-dejavu >/dev/null 2>&1; pacman -Q gtk4 libadwaita
else apt-get install -y -q --no-install-recommends xdotool fonts-cantarell fonts-dejavu-core >/dev/null; dpkg-query -W libgtk-4-1 libadwaita-1-0; fi
id mrn >/dev/null 2>&1 || useradd -m -s /bin/bash mrn
marionnet-sudoers.sh install --enable-natbridge mrn >/dev/null
chmod 0666 /dev/net/tun; mkdir -p -m 1777 /tmp/.X11-unix
/src/crates/oracle-harness/fixtures/images-skeleton/make-skeleton.sh /images >/dev/null; chmod -R a+rX /images
rc=0
for s in "$@"; do runuser -u mrn -- env HOME=/home/mrn python3 /src/ci/monkey.py "$s" "$lasts" /images/share/marionnet > /tmp/m.$s 2>&1 & done
for j in $(jobs -p); do wait "$j" || rc=1; done
for s in "$@"; do
  kind=notice; grep -q " 0 wrong" /tmp/m.$s || kind=warning
  echo "::$kind title=monkey $s::$(tail -n 5 /tmp/m.$s | sed 's/%/%25/g' | tr '\n' ' ' | cut -c1-3500)"
  [ $kind = notice ] || { echo "::warning title=monkey $s, the last actions::$(tail -n 60 /tmp/monkey-$s.log | sed 's/%/%25/g' | awk '{ x = x $0 "%0A" } END { print substr(x, 1, 3800) }')"; }
done
exit $rc
