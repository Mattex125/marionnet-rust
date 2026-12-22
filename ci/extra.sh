#!/bin/bash
# extra.sh LABS — on the trial branch only: why a new file in a container is 664 with umask 0022
apt-get -qq install -y acl >/dev/null 2>&1
for d in / /home /home/mrn /home/mrn/.local /home/mrn/.local/share/containers/storage/overlay /tmp /opt; do echo "-- $d"; getfacl -p "$d" 2>&1 | grep -v '^#'; done
o=$(ls -d /home/mrn/.local/share/containers/storage/overlay/*/diff/root 2>/dev/null | head -1); echo "-- $o"; getfacl -p "$o" | grep -v '^#'
