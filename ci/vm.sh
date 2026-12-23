#!/bin/bash
# vm.sh IMAGE_URL [CASES…] — trial branch only: a whole computer in QEMU (its own kernel, systemd, a
# user's session), Marionnet installed in it with the README's command, then the suite's cases
set -euo pipefail
url=$1; shift
step=start
say() { step=$*; echo; echo "=== [$(date +%T)] $*"; }
exec > >(tee vm-all.log) 2>&1
base=$PWD
# where it stopped and its last lines, on the page of the run
the_end() {
  local rc=$?
  trap - EXIT; set +e
  tail -5 "$base/vm/console.log" | cut -c1-200
  if ((rc)); then
    sleep 1
    echo "::error title=stopped with $rc at $(sed 's/%/%25/g; s/:/%3A/g; s/,/%2C/g' <<<"$step")::$(grep -v '^[A-Za-z0-9+/=]\{100,\}$' "$base/vm-all.log" | tail -45 | cut -c1-300 | sed 's/%/%25/g; s/\r//g' | sed ':a;N;$!ba;s/\n/%0A/g')"
  fi
  exit $rc
}
trap the_end EXIT
sudo ci/apt-install.sh --no-install-recommends qemu-system-arm qemu-system-x86 qemu-efi-aarch64 qemu-utils cloud-image-utils ipxe-qemu >/dev/null
mkdir -p vm && cd vm
say "the image $url"
curl -fsSL --retry 3 -o base.img "$url"
qemu-img create -q -f qcow2 -b base.img -F qcow2 disk.qcow2 30G
ssh-keygen -q -t ed25519 -N '' -f key
cat > user-data <<YML
#cloud-config
users:
  - name: mrn
    shell: /bin/bash
    lock_passwd: true
    groups: [adm, sudo]
    sudo: "ALL=(ALL) NOPASSWD:ALL"
    ssh_authorized_keys: ["$(cat key.pub)"]
YML
cloud-localds seed.img user-data
common=(-smp 4 -m 8G -display none -serial file:console.log -daemonize
  -drive if=virtio,file=disk.qcow2,cache=unsafe -drive if=virtio,format=raw,file=seed.img
  -nic user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:2222-:22)
if [[ $(uname -m) == aarch64 ]]; then
  qemu-system-aarch64 -machine virt,gic-version=3 -cpu max,pauth-impdef=on -accel tcg,thread=multi,tb-size=1024 \
    -bios /usr/share/qemu-efi-aarch64/QEMU_EFI.fd "${common[@]}"
else
  sudo chmod 666 /dev/kvm
  # a PC, whatever processor this runner has: the new image's kernel does not run where AMX is
  qemu-system-x86_64 -machine q35 -cpu host,-amx-tile,-amx-int8,-amx-bf16 -accel kvm "${common[@]}"
fi
o=(-i key -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ServerAliveInterval=20)
vm() { ssh "${o[@]}" -p 2222 mrn@127.0.0.1 "$@"; }
t0=$SECONDS
until vm -o ConnectTimeout=10 true 2>/dev/null; do
  ((SECONDS - t0 < 900)) || { echo "no ssh after 15 minutes" >&2; tail -40 console.log; exit 1; }
  sleep 5
done
vm "cloud-init status --wait >/dev/null; uname -a; . /etc/os-release; echo \$PRETTY_NAME; systemd-detect-virt; nproc; free -m | sed -n 2p"
say "this build, as a release"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' ../Cargo.toml | head -1)
(cd .. && git archive --format=tar HEAD) | vm "mkdir -p src && tar -x -C src"
tar -C ../bin -c . | vm "mkdir -p src/bin && tar -x -C src/bin"
vm "mkdir dist && cp src/bin/marionnet-rs_*.deb dist/ && ls -l dist"
say "the README's install command (from this build), images included"
vm "time bash src/packaging/install-release.sh --from ~/dist --yes" 2>&1 | grep -vE '^(Copying|Writing|Trying|Getting|Storing|Selecting|Preparing|Unpacking|Setting up|Get:|\(Reading)'
say "doctor, in the user's own session"
vm "marionnet doctor" || true
vm 'echo "XDG_RUNTIME_DIR=$XDG_RUNTIME_DIR"; podman info --format "{{.Host.CgroupManager}} {{.Host.OCIRuntime.Name}} {{.Store.GraphDriverName}} {{.Version.Version}}"; systemctl --user is-system-running || true; ls -l /dev/net/tun; sysctl kernel.apparmor_restrict_unprivileged_userns 2>/dev/null' || true
if [[ -z ${CASES_ONLY:-} ]]; then
say "a lab of the user's, with the distributions the program chooses"
vm "python3 src/ci/lab.py"
fi
if [[ ${PAGES:-} == 64k ]]; then
  say "a kernel with 64 KB pages (Apple's computers with Linux have 16 KB ones; the others 4 KB)"
  vm 'set -e; export DEBIAN_FRONTEND=noninteractive; getconf PAGESIZE
    # the kernel alone: not half a gigabyte of firmware with it
    k=$(apt-cache depends linux-image-generic-64k | sed -n "s/.*Depends: \(linux-image-[0-9].*\)/\1/p" | tail -1); echo "$k"
    sudo -E apt-get -qq install -y --no-install-recommends "$k" >/dev/null 2>&1
    v=$(ls /boot/vmlinuz-*-64k | sed "s#.*/vmlinuz-##" | tail -1)
    sub=$(sudo grep -o "gnulinux-advanced-[0-9a-f-]*" /boot/grub/grub.cfg | head -1)
    id=$(sudo grep -o "gnulinux-$v-advanced-[0-9a-f-]*" /boot/grub/grub.cfg | head -1)
    echo "GRUB_DEFAULT=\"$sub>$id\"" | sudo tee /etc/default/grub.d/99-64k.cfg
    sudo update-grub 2>&1 | tail -1; sudo systemctl reboot' || true
  sleep 20; t0=$SECONDS
  until vm -o ConnectTimeout=10 '[ "$(getconf PAGESIZE)" = 65536 ]' 2>/dev/null; do
    ((SECONDS - t0 < 900)) || { echo "no 64 KB pages after 15 minutes" >&2; vm uname -r; tail -40 console.log; exit 1; }
    sleep 5
  done
  vm "uname -r; getconf PAGESIZE; marionnet doctor; python3 src/ci/lab.py"
fi
if [[ -z ${CASES_ONLY:-} ]]; then
say "the window, on a small lab"
vm "sudo apt-get -qq install -y xvfb xauth imagemagick >/dev/null 2>&1; cd; (GSK_RENDERER=cairo timeout 60 xvfb-run -a -s '-screen 0 1280x800x24' bash -c 'marionnet lab.mar & sleep 40; import -window root win.png; kill %1'); ls -l win.png"
# the picture, in the log: it is looked at afterwards
echo "PNG-BEGIN"; vm "convert win.png -colors 64 png8:small.png; base64 -w 160 small.png"; echo "PNG-END"
fi
if (($#)); then
  say "the suite's cases: $*"
  filters=(); for c in "$@"; do [[ $c == all ]] || filters+=(--filter "$c"); done
  rc=0
  vm "sudo apt-get -qq install -y git >/dev/null 2>&1; cd src && sudo ci/setup-containers.sh bin/marionnet-rs_*.deb && sudo BIN_DIR=\$PWD/bin INSTALLED=yes bash ci/suite.sh rust L3,C 1 -- --guests container ${filters[*]}" 2>&1 | tee suite.log || rc=$?
  # the outcome, on the page of the run
  vm "cd src && sudo tar -c results" | tar -x -C ..
  echo "::notice title=$(uname -m), cases::$(grep -hE '^(PASS|FAIL|SKIP|DIVERGED) ' suite.log | cut -c1-300 | sed 's/%/%25/g' | paste -sd'|' | sed 's/|/%0A/g')"
  (cd .. && bash ci/say-failures.sh)
  exit $rc
fi
