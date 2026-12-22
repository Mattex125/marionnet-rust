#!/bin/bash
# extra.sh LABS — on the trial branch only: what the suite does not say. As root on the runner.
labs=$1
as_mrn() {
  systemd-run --quiet --pipe --wait --collect --uid=mrn -p PAMName=login \
    -p WorkingDirectory=/home/mrn -- /usr/bin/env -u XDG_CONFIG_HOME "$@" 2>&1
}
echo "== umask"
as_mrn bash -c 'umask; podman info --format "{{.Store.GraphDriverName}} {{.Store.GraphStatus}}"; podman image inspect --format "{{.Id}} {{.Digest}}" docker.io/kathara/base'
cat > /tmp/in.sh <<'IN'
umask; grep -i umask /proc/1/status
touch /root/r; stat -c "root %a" /root/r
useradd -m caio; stat -c "%n %a %U" /home /home/caio
su caio -c 'umask; id; echo t > /home/caio/f; stat -c "caio %a" /home/caio/f; grep -i umask /proc/self/status'
su - caio -c umask
grep -v "^#" /etc/pam.d/su /etc/pam.d/common-session | grep -v ':$' | grep -i umask
command -v getfacl && getfacl /home /home/caio
IN
chmod 644 /tmp/in.sh
for u in 0022 0002; do
  echo "-- the user's umask $u"
  as_mrn bash -c "umask $u; podman run --rm --network none -v /tmp/in.sh:/in.sh:ro docker.io/kathara/base bash /in.sh"
done
echo "== P4 and SDN"
cp -r "$labs"/main-labs/p4/02-repeater "$labs"/main-labs/sdn-openflow/pox/01-pox-controller /home/mrn/ && chown -R mrn /home/mrn/0*
cat > /tmp/ask.py <<'PY'
import json, socket, sys, time
s = socket.socket(socket.AF_UNIX); s.settimeout(120); s.connect(sys.argv[1]); f = s.makefile("rw")
for l in sys.argv[2:]:
    if l.startswith("sleep "): time.sleep(float(l[6:])); continue
    f.write(l + "\n"); f.flush(); r = json.loads(f.readline())
    print("*", l[:110]); print("   ", str(r.get("output", json.dumps(r)))[:1500].replace("\n", "\n    "), "status", r.get("status"))
PY
cat > /tmp/lab.sh <<'SH'
#!/bin/bash
lab=$1; shift
export MARIONNET_TMPDIR=/tmp; rm -f /tmp/lab.sock ~/$lab.mar
marionnet import-kathara ~/$lab -o ~/$lab.mar
marionnet-rs --control-socket /tmp/lab.sock >/dev/null 2>&1 &
for i in $(seq 100); do [[ -S /tmp/lab.sock ]] && break; sleep 0.1; done
python3 /tmp/ask.py /tmp/lab.sock "open $HOME/$lab.mar" start-all "wait-all --state=on --timeout=60" "$@" poweroff-all "wait-all --state=off --timeout=40" "close --no-save" quit
wait
SH
chmod 755 /tmp/lab.sh /tmp/ask.py
as_mrn marionnet images fetch kathara/bmv2 kathara/sdn kathara/pox | grep -vE '^(Copying|Writing|Trying|Getting|Storing)'
as_mrn /tmp/lab.sh 02-repeater "sleep 25" "exec s1 --timeout=20 -- pgrep -a simple_switch; uname -m" "exec h1 --timeout=20 -- ping -c3 -W2 10.0.0.2"
as_mrn /tmp/lab.sh 01-pox-controller "sleep 5" "exec s1 --timeout=20 -- ovs-vsctl show; ip -br a; uname -m" \
  "exec h1 --timeout=20 -- ping -c3 -W2 10.0.2.2" \
  "exec controller --timeout=20 -- (setsid python3.9 /pox/pox.py forwarding.l2_learning openflow.of_01 -port=6653 >/tmp/pox.log 2>&1 &) ; sleep 8; cat /tmp/pox.log" \
  "exec h1 --timeout=20 -- ping -c3 -W2 10.0.2.2" "exec s1 --timeout=20 -- ovs-ofctl dump-flows s1"
lsmod | grep -E 'openvswitch|^ip_tables|x_tables'
true
