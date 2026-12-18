## What's new in 0.2

**Kathará labs.** marionnet-rs now opens the labs of [Kathará](https://www.kathara.org) as
well as Marionnet projects: a lab's folder, or the `.zip` the official labs come in, becomes an
ordinary project, with no Docker. *File → Import Kathará Lab…* in the window, or in a terminal:

```bash
marionnet import-kathara kathara-lab_ospf.zip -o ospf.mar
```

- Each device becomes a machine (Quagga labs on the routers' system, Debian ones on trixie),
  each collision domain a cable or a hub; MACs, memory, sysctls, the device's files,
  `shared/`, the `.startup` and `.shutdown` scripts are carried over and run as Kathará runs
  them (`systemctl start quagga` included).
- A report lists what was translated, approximated or left out; nothing is dropped silently.
- How close it comes is measured against Kathará itself: every official lab read by both
  parsers alike, and 28 labs started in Kathará and in marionnet-rs, their devices compared
  (addresses, routes, files, daemons, a ping from every device to every address).
- Known limits, named in the report: the guests' kernels have no IP-in-IP/GRE tunnels, VXLAN,
  multipath routes or `ip rule`; SDN/P4 labs are refused. Details in
  [COMPATIBILITY.md](https://github.com/Mattex125/marionnet-rust/blob/main/COMPATIBILITY.md).

**The one-line installer works again on Ubuntu, Debian and Mint.** 0.1.0's `install.sh`
stopped with `curl: (3) URL rejected` on every Debian-family system (it read the
distribution's version in place of its own). It is fixed, and the CI now downloads through
the same URLs on every change. It also tells you that marionnet-rs is the `marionnet`
command from now on, and if another `marionnet` would still answer in a terminal (an
original Marionnet in `/usr/local/bin`, a launcher in `~/.local/bin`, an alias in
`~/.bashrc`) it names it and offers to rename it to `marionnet-original`; it never deletes
it. A release whose GTK is too old (Ubuntu 22.04) is refused in plain words.

**Safer projects.** A project that names files outside its own folder is refused at opening
(it could read, write or delete other files of the computer), and exporting a disk state as a
variant no longer goes through the shell.

**Compatibility, checked continuously.** The CI now runs the real original Marionnet and
Kathará against marionnet-rs every night, and before every release: this one was published
only once that whole suite passed on its commit. The references are
fixed (the original at its commit; Kathará 3.9.0, its Docker images and network plugin by
digest), so a result changes only when marionnet-rs does
([COMPATIBILITY.md](https://github.com/Mattex125/marionnet-rust/blob/main/COMPATIBILITY.md)).

**Packages.** `unzip` (for the labs' `.zip`) is a dependency; `libc6-i386` is now required
rather than recommended on Debian and Ubuntu (Ubuntu 26.04 skipped it). The `.deb` and the
Arch package say, when installed, that they take the place of the original's `marionnet`
command, and how to rename an original found in `/usr/local`; `marionnet doctor` gives the
same command.

## Install

Ubuntu 24.04+, Debian 13, Linux Mint 22, Arch, Omarchy — in a terminal:

```bash
curl -fsSL https://github.com/Mattex125/marionnet-rust/releases/latest/download/install.sh | bash
```

It installs the package, offers to download the guest images (about 1 GB, once per
computer) and checks the computer. By hand: open `marionnet-rs_amd64.deb` below (Ubuntu,
Debian, Mint), or `makepkg -si` in `aur-marionnet-rs-bin.tar.gz` (Arch); then
`marionnet images fetch`.

Your own images (a course's), the build from the sources and everything else:
https://github.com/Mattex125/marionnet-rust#readme — `SHA256SUMS` lists the files' digests.
