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
