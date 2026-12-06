## Install

**Ubuntu 24.04+, Debian 13, Linux Mint 22** — download `marionnet-rs_amd64.deb` below and open
it (the software center installs it with what it needs), or in a terminal:

```bash
sudo apt install ./marionnet-rs_amd64.deb
```

**Arch Linux, Omarchy** — enable `[multilib]` in `/etc/pacman.conf`, then download
`aur-marionnet-rs-bin.tar.gz` below and:

```bash
sudo pacman -Syu --needed base-devel lib32-glibc
tar xzf aur-marionnet-rs-bin.tar.gz && cd marionnet-rs-bin && makepkg -si
```

**Then, once per computer, the guest images** (about 1 GB), and a check of the host:

```bash
marionnet images fetch
marionnet doctor
```

Your own images (a course's): see the README, "Guest images". Requirements, the build from
the sources and everything else: https://github.com/Mattex125/marionnet-rust#readme

`SHA256SUMS` lists the digests of the files below.
