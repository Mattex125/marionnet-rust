## What's new in 0.3

**ARM computers.** marionnet-rs now runs on Linux laptops with an ARM processor and, in a Linux
virtual machine, on Macs with Apple Silicon
([how](https://github.com/Mattex125/marionnet-rust#on-a-mac)). The original's machines are
User-Mode Linux kernels, which exist for Intel and AMD only; on ARM every machine is a container
instead, run by [Podman](https://podman.io) without any privilege, with
[Kathará's official images](https://hub.docker.com/u/kathara) (Debian 12, FRRouting, Quagga).
Switches, cables and their defects, consoles, startup scripts, snapshots and the control socket
are the same, and a project opens on both kinds of computer. The same command installs it.

**Kathará labs on their own images.** On ARM always, and on a PC after `marionnet images fetch
--containers`, each device of an imported lab runs the image it runs in Kathará. What the
User-Mode Linux kernels lack is there: IP-in-IP and GRE tunnels, VXLAN, multipath routes, `ip
rule`, and the P4 and SDN labs (`marionnet images fetch kathara/bmv2`, or the image the import
names). Any container image with `bash` can be a machine. On a PC nothing changes for who does
not ask for it: the original's guests stay the default.

**The NAT bridge and the LAN bridge work without the original Marionnet.** They did not: the
packages of 0.1.0 and 0.2.0 lacked a library of the original's that their two helpers read, so
the bridges worked only where the original was installed too. Upgrading is enough (on Arch,
install `jq`, `iptables` and `dnsmasq` as well: `marionnet doctor` says so).

**Closing a project loses no work.** In 0.1.0 and 0.2.0, who stopped the machines and at once
closed the project with *Save* saved it while they were still shutting down: what they wrote
last could be missing from their disks. The project now waits for them, as in the original
Marionnet. Until you upgrade, wait until every machine is off before closing.

**What failed in silence is said.** A project that could not be written (a full disk) was called
"saved", and its file was lost: now the file stays what it was, and the window says why. A
machine that could not start (without Podman, or with a kernel that this computer refuses) stayed
"on" for ever: now it goes off, and the notice says why. A notice showed its title only: a *Details*
button opens the whole text, and what a project loses when it is opened, because an image is not
installed, is said in a dialog, before you save it.

**IPv6 everywhere.** Between machines, across routers (static routes, RIPng, OSPFv3), out to the
Internet through a NAT bridge, and in Kathará's own IPv6 lab, with both kinds of machines. A Debian
machine of the original's that had only an IPv6 address was cut off, in the original too: now it
works. The drawing shows the IPv6 addresses beside the others. An address written by halves
(`2001:db8:1:10/64`, a `::` forgotten) is told to you, not left for you to find out. And where your
computer has no IPv6, so that a bridge or a container cannot have it, Marionnet says so.

**Nothing goes on running behind your back.** When Marionnet was killed, or you left your desktop
session with it open, pieces of its machines stayed, in the original too, and each could keep a
processor busy until the next restart of the computer. On a busy computer it happened after an
ordinary shutdown of a machine as well. Now all of a machine ends with it.

**Repaired too.** *Restart Now*, after a change to a running machine's address, restarts it. A
project is not copied elsewhere while it runs, nor a running machine's disk exported, as in the
original: the copy would have been half written. Where an old Marionnet was installed, a new
machine gets the newest kernel it can run on, no longer an old one that does not boot; and the
kernels, images and variants you keep in `~/.marionnet` are seen. A loss written `5%`, with the
sign, is a loss: it counted for nothing.

**The projects of others.** A `.mar` file made on purpose could lead Marionnet to other files of
the computer (by a link in it, or by the name of a document): it is not opened now. Nor does
Marionnet follow the links that a running machine leaves in the folder that it shares. One thing
has not changed, because User-Mode Linux is made so, in the original too: root in one of its
guests can reach your files through that folder. Start a stranger's machines as you would run a
stranger's program; the machines that are containers see that folder only.

**Tested as before, on both processors.** The suite that compares marionnet-rs with the original
Marionnet and with Kathará now also runs on ARM computers, with the package installed: the same
networks, the same verdicts, and 30 labs started in Kathará and in marionnet-rs with no
difference to declare
([COMPATIBILITY.md](https://github.com/Mattex125/marionnet-rust/blob/main/COMPATIBILITY.md)).
It was tried in a whole ARM virtual machine too, but not on a real Mac: if you try it there, an
issue with the outcome, good or bad, helps.

## Install

Ubuntu 24.04+, Debian 13, Linux Mint 22, Arch, Omarchy — in a terminal:

```bash
curl -fsSL https://github.com/Mattex125/marionnet-rust/releases/latest/download/install.sh | bash
```

It installs the package for your processor, offers to download the guest images (about 1 GB; on
ARM 600 MB) and checks the computer. By hand: open `marionnet-rs_amd64.deb` below (Ubuntu,
Debian, Mint; `marionnet-rs_arm64.deb` on an ARM computer), or `makepkg -si` in
`aur-marionnet-rs-bin.tar.gz` (Arch); then `marionnet images fetch`.

Your own images (a course's), the build from the sources and everything else:
https://github.com/Mattex125/marionnet-rust#readme — `SHA256SUMS` lists the files' digests.
