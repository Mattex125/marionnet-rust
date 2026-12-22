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

**The notices say why.** A notice showed its title only; now a *Details* button opens the whole
text (why a machine stopped, say), and what a project loses when it is opened, because an image
is not installed, is said in a dialog, before you save it.

**Tested as before, on both processors.** The suite that compares marionnet-rs with the original
Marionnet and with Kathará now also runs on ARM computers, with the package installed: the same
networks, the same verdicts, and 29 labs started in Kathará and in marionnet-rs with no
difference to declare
([COMPATIBILITY.md](https://github.com/Mattex125/marionnet-rust/blob/main/COMPATIBILITY.md)).
Nobody has told us yet how it goes in a virtual machine on a Mac: if you try it, an issue with
the outcome, good or bad, helps.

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
