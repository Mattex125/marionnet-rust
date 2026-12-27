<p align="center"><img src="assets/icon-128.png" width="112" alt=""></p>

# Marionnet

**A universal network laboratory: one simulator for the labs of Marionnet and of Kathará.**
Draw a network of Linux machines, routers, switches, hubs and cables, or open a lab someone
already wrote for either tool, press *Start All*, and it runs: every machine is a real Linux
system with its own console, every cable a link whose loss, delay and errors you can set. It is
made for learning networking: addressing, routing, VLANs, NAT, services, failures. It runs on
Linux, on PCs and on ARM computers; on a Mac, [in a virtual machine](#on-a-mac).

It reads both formats:

- **[Marionnet](https://www.marionnet.org) projects** (`.mar`), natively. This is a Rust port of
  Marionnet, easy to install on a modern Linux, with a new GTK 4 interface. Projects open in
  both, including the ones saved by older Marionnet versions (1.x), and the original's guest
  images, scripts and control protocol are used unchanged.
- **[Kathará](https://www.kathara.org) labs** (a folder with its `lab.conf`, or the `.zip` the
  official labs come in), imported into a project: each device becomes a machine, each
  collision domain a cable or a hub, and the lab's files and startup scripts run at boot as
  Kathará runs them. No Docker needed. See [Kathará labs](#kathará-labs).

Both are held to their original: the CI checks this program against the real Marionnet and
against Kathará itself, on their own labs ([COMPATIBILITY.md](COMPATIBILITY.md)).

![A small lab running: two subnets, a router and a way out to the Internet](assets/screenshots/running.png)

**Install** (Ubuntu 24.04+, Debian 13, Linux Mint 22, Arch, Omarchy; Intel, AMD or ARM), in a
terminal:

```bash
curl -fsSL https://github.com/Mattex125/marionnet-rust/releases/latest/download/install.sh | bash
```

## Contents

- [What it does](#what-it-does)
- [Requirements](#requirements)
- [Install](#install)
- [On a Mac](#on-a-mac)
- [Guest images: what the machines boot](#guest-images-what-the-machines-boot)
- [How it is used](#how-it-is-used)
- [Kathará labs](#kathará-labs)
- [When something does not work](#when-something-does-not-work)
- [How it is tested](#how-it-is-tested)
- [Repository layout](#repository-layout)
- [Roadmap](#roadmap)
- [Licence and credits](#licence-and-credits)

## What it does

- **Components**: machines and routers (real Linux guests: Debian machines, Quagga routers),
  switches, hubs, clouds, a world gateway (the guests' way to the Internet, no privilege
  needed), NAT and LAN bridges to the host.
- **Drawing**: drag components and cables on a canvas, or press [a key for
  each](USER-GUIDE.md#drawing-the-network); each end of a cable says which card or port it is
  plugged into, and the addresses can be shown too; one click arranges everything.
- **Running**: start, stop, suspend, power off; LEDs show each link's state and flash with the
  traffic; every machine has its console, every switch and router its terminal; Wireshark and the
  other graphical programs of the Debian machines
  [open on your screen](USER-GUIDE.md#graphical-programs-of-the-machines).
- **Losing nothing**: what you had not saved when Marionnet, or your session, ended abruptly is
  offered back [the next time](USER-GUIDE.md#if-marionnet-stops-halfway).
- **Configuring**: memory, distribution, cards, IPv4/IPv6 addresses and gateways, startup
  scripts with ready-made snippets (forwarding, routes, NAT, services, VLANs, routing daemons),
  templates of components to reuse across projects.
- **Breaking on purpose**: loss, duplication, flipped bits and delay on any card or cable.
- **Snapshots**: every machine's disk keeps its states; start again from any of them.
- **Kathará labs**: imported from their folder or `.zip`, with a report of what was translated,
  approximated or left out.
- **Exam mode**, a scriptable control socket (the original's protocol, so existing lab
  scripts keep working), and light or dark style as your desktop is.

## Requirements

- **A 64-bit computer.** What the machines of a network are depends on its processor:

  | Processor | The machines are |
  |---|---|
  | Intel, AMD (x86-64) | the original Marionnet's: User-Mode Linux kernels, with its Debian and Quagga systems |
  | ARM (aarch64), from version 1.0.0: ARM laptops, Macs with Apple Silicon ([how](#on-a-mac)) | [containers](#machines-that-are-containers), run by Podman without any privilege, with Kathará's systems (Debian, FRRouting, Quagga) |

- **Linux, from 2024 on:**

  | Works | Does not (its GTK is too old) |
  |---|---|
  | Ubuntu 24.04, 26.04 and their derivatives (Linux Mint 22, Pop!_OS 24.04, Zorin OS 18, elementary OS 8) | Ubuntu 22.04, Linux Mint 21, Zorin OS 17 |
  | Debian 13 | Debian 12 |
  | Arch Linux, Omarchy, EndeavourOS, Manjaro | |

- **About 6 GB of disk** for the guest images (a 1 GB download), and 4 GB of RAM or more
  (each virtual machine uses 128 to 192 MB). On ARM, 600 MB of disk, and about 10 MB of RAM for
  each machine.
- Administrator rights to install it. Using it needs none.

## Install

### From a release (recommended)

```bash
curl -fsSL https://github.com/Mattex125/marionnet-rust/releases/latest/download/install.sh | bash
```

It installs the package of your distribution, for your processor (Ubuntu, Debian, Mint: the
`.deb`; Arch, Omarchy, EndeavourOS, Manjaro: a package built with `makepkg`, on a PC with the
32-bit C library of the routers), asks for your password when it needs it, offers to download the guest images,
and checks the computer with `marionnet doctor`. marionnet-rs becomes the `marionnet`
command: if an original Marionnet is there, the script says what happens to it (below) and
asks before touching it. No `curl`? `sudo apt install curl`, or use
`wget -qO- <the same URL> | bash`. Options go after `bash -s --`: `--yes` asks
nothing, `--no-images` skips the images, `--system` installs them for every account. The
script is [`packaging/install-release.sh`](packaging/install-release.sh); read it first if you
prefer.

By hand: the [release page](https://github.com/Mattex125/marionnet-rust/releases/latest) has
the `.deb` (open it, or `sudo apt install ./marionnet-rs_amd64.deb`; for an ARM computer,
`marionnet-rs_arm64.deb`) and the Arch recipe
(`aur-marionnet-rs-bin.tar.gz`: `makepkg -si` in it).

Once installed, Marionnet is in the applications menu (search "Marionnet"), the command is
`marionnet` (`marionnet lab.mar` opens a project), and a double click opens `.mar` files.

To remove it: `sudo apt remove marionnet-rs` or `sudo pacman -R marionnet-rs-bin` (the guest
images stay in `~/.local/share/marionnet`; delete that folder too if you want the space back).

### If you already have the original Marionnet

marionnet-rs is the `marionnet` command: once it is installed, typing `marionnet` should
start it. What happens to an original Marionnet depends on how it was installed.

- **Installed as a package** (the `marionnet` package, with apt or pacman): the two are
  the same `marionnet` command, so marionnet-rs takes its place. `install.sh` asks first, and
  does nothing if you say no. The original's image packages, your guest images and your
  projects stay and work with this one. The privileged helpers are marionnet-rs's from then
  on: grant them again (`marionnet doctor` gives the command). To go back, swap the two in
  one step, which keeps the image packages: `sudo apt install marionnet marionnet-rs-`
  (Arch: build the original's AUR package again; pacman offers to remove marionnet-rs-bin), then grant
  the original's helpers again.
- **Built from its sources, in `/usr/local`** (or a launcher of yours in `~/.local/bin` or
  `~/bin`): it stays. Those folders come before `/usr/bin` in the `PATH`, so typed in a
  terminal `marionnet` would still start the original. `install.sh` names it and offers to
  rename it to `marionnet-original` (never to delete it): then `marionnet` starts
  marionnet-rs, and `marionnet-original` the original. Installed by hand (the `.deb`, the Arch
  package), the package prints the same advice, and `marionnet doctor` gives the command:
  `sudo mv /usr/local/bin/marionnet /usr/local/bin/marionnet-original`. The applications menu
  and `/usr/bin/marionnet` always start marionnet-rs. The guest images in
  `/usr/local/share/marionnet` serve both. The sudoers rule (`/etc/sudoers.d/marionnet*`)
  serves one of the two at a time, the one whose `marionnet-sudoers.sh` wrote it last;
  removing marionnet-rs never takes away the original's.
- **An alias or a function** named `marionnet` in `~/.bashrc` (or `~/.bash_aliases`,
  `~/.profile`, `~/.zshrc`) wins over every command: `install.sh` names the file and the line.
- **A terminal that was open during the installation** may remember where `marionnet` was:
  open a new one, or run `hash -r` in it.
- **Projects**: marionnet-rs opens the original's projects, old formats included, and saves
  them in the current format (v3). An original from August 2026 on reads that format; an
  older one, as in many labs, does not. Keep a copy of a project you will take back to an
  older Marionnet before saving it here.

### From the sources

You need [Rust](https://rustup.rs) 1.97 or newer, and the GTK 4 development files.

On Ubuntu or Debian:

```bash
sudo apt install build-essential pkg-config git libgtk-4-dev libadwaita-1-dev libgtksourceview-5-dev vde2 xterm graphviz telnet libc6-i386
```

On Arch:

```bash
sudo pacman -S --needed base-devel git gtk4 libadwaita gtksourceview5 vde2 xterm graphviz inetutils lib32-glibc
```

On an ARM computer, in place of the last package (the 32-bit C library), what runs the
containers: `podman uidmap crun catatonit dbus-user-session` on Ubuntu and Debian, `podman` on
Arch. Other distributions with a recent GTK 4 (Fedora, say) can build it too, with the same
programs from their own packages; they are not tested.

Then:

```bash
git clone https://github.com/Mattex125/marionnet-rust.git && cd marionnet-rust
```

```bash
cargo build --release
```

```bash
sudo scripts/install.sh /usr/local
```

On Arch, a source build has no `slirpvde` (the world gateway): `packaging/vde2/build-slirpvde.sh`
builds it (see the script's header), or use the `marionnet-rs` PKGBUILD in `packaging/arch/`,
which does everything.

## On a Mac

Marionnet needs Linux: on a Mac it runs in a Linux virtual machine. On Apple Silicon (M1 and
later) that is an ARM Linux on an ARM processor, so at full speed; the machines of a network are
containers in it, and nothing needs "nested virtualization".

1. Install [UTM](https://getutm.app), which is free. In **UTM → Settings… → Display**, set
   **Renderer Backend** to **ANGLE (OpenGL)**: with the default of UTM 5 the programs of a Linux
   desktop, Marionnet among them, can lose their icons ([a defect of
   UTM](https://github.com/utmapp/UTM/issues/7691)).
2. Download Ubuntu for ARM: the *desktop image for 64-bit ARM* of
   [this page](https://cdimage.ubuntu.com/ubuntu/releases/resolute/release).
3. In UTM: **+**, **Virtualize**, **Linux**, choose the downloaded image; 4 GB of memory or
   more, 30 GB of disk. Start it, and install Ubuntu as on any computer. When it asks to restart,
   take the image out of UTM's CD/DVD menu first.
4. In the virtual machine, open a terminal and run the [install command](#install).

Marionnet is tested on ARM computers with Ubuntu 24.04 and 26.04 and Debian 13, and was tried in
a whole virtual machine with Ubuntu Server 26.04 for ARM; nobody has told us yet how it goes on a
real Mac. If something is wrong there, please
[open an issue](https://github.com/Mattex125/marionnet-rust/issues). On an older Mac with an
Intel processor the same steps work with the ordinary Ubuntu for PCs, and the machines are then
the original Marionnet's.

## Guest images: what the machines boot

Every machine and router boots a **kernel** and a **filesystem** (its disk). They are not in
the package: you install them once per computer, and every project uses them. The changes a
machine makes are kept in the project, in a small file on top of the image, so the image
itself never changes.

### The default images

```bash
marionnet images fetch
```

It downloads the kernels and the images of the original Marionnet (Debian trixie for the
machines, a Quagga router; about 1 GB, checked against their published checksums) into
`~/.local/share/marionnet`. `marionnet images list` shows what is published and what is
installed; `--all` adds an older Debian wheezy image.

### Your own images (a course's, an older Marionnet's)

An image is two files with fixed names, put in one of the folders Marionnet looks in
(`~/.local/share/marionnet` for you, `/usr/local/share/marionnet` or `/usr/share/marionnet` for
every account; what is in `~/.marionnet`, where the original looks for yours, is seen too):

| File | Is |
|---|---|
| `kernels/linux-<name>` | a User-Mode Linux kernel (an executable) |
| `filesystems/machine-<name>` | the disk of a machine (a raw image) |
| `filesystems/router-<name>` | the disk of a router |
| `filesystems/machine-<name>.conf`, `router-<name>.conf` | optional: the kernels it runs on (`SUPPORTED_KERNELS`: any number of `[name]` and `/expression/`), the memory it suggests... Without the file, every kernel; with a file that names none of the installed ones, the image is not offered |

`<name>` is what the projects call it: a project made with the distribution `mylab` and the
kernel `mylab` needs `filesystems/machine-mylab` and `kernels/linux-mylab`. For example, from
a folder holding those files:

```bash
mkdir -p ~/.local/share/marionnet/kernels ~/.local/share/marionnet/filesystems
```

```bash
cp --preserve=timestamps --sparse=always linux-mylab ~/.local/share/marionnet/kernels/
```

```bash
cp --preserve=timestamps --sparse=always machine-mylab ~/.local/share/marionnet/filesystems/
```

Keep the files' dates (`--preserve=timestamps`): the projects that already ran on an image
remember its date, and a copied image with a new date does not start them. `--sparse=always`
keeps a 10 GB disk that is mostly empty from taking 10 GB.

A folder published as the original's images are (a `SHA256SUMS` catalogue of
`kernels_linux-<name>.tar.xz` and `filesystems_machine-<name>.tar.xz` archives), on the web or
on a disk, is installed with:

```bash
marionnet images fetch --from https://example.org/my-images/
```

Then `marionnet doctor` lists what it finds, and the distribution and kernel choices of a
machine offer the new image. New machines get the image called `default`, if there is one, else the
first in alphabetical order (a [container](#machines-that-are-containers) only where there is
nothing else, Kathará's before yours). To choose another, write a line in
`~/.marionnet/marionnet.conf` (for every account, `/etc/marionnet/marionnet.conf`):
`MARIONNET_MACHINE_FILESYSTEM=mylab`, and `MARIONNET_ROUTER_FILESYSTEM` for the routers.

### Machines that are containers

User-Mode Linux exists for Intel and AMD processors only. On ARM a machine is a container,
which [Podman](https://podman.io) runs as you: Docker is not needed, nor any administrator
right, and what is root in a machine is an ordinary user on the computer. The switches, the
cables and their defects are the same. There `marionnet images fetch` downloads
[Kathará's official images](https://hub.docker.com/u/kathara) (about 600 MB on the disk):

| Distribution | Is |
|---|---|
| `kathara-base` | a machine: Debian 12 with the network tools, web, DNS and DHCP servers |
| `kathara-frr` | the same, with the FRRouting daemons |
| `kathara-quagga` | the same, with Quagga; also the image of the routers |

On a PC the original's guests stay the default. The containers are there for who wants them
(they start in half a second, take less memory, and have what the User-Mode Linux kernels lack:
IP-in-IP and GRE tunnels, VXLAN, `ip rule`, multipath routes):

```bash
marionnet images fetch --containers
```

Then choose one of these distributions for a machine; the two kinds can be in the same network.
Any container image that has `bash` can be a machine:

```bash
marionnet images fetch kathara/bind debian:13
```

A project moves freely between a PC and an ARM computer: a distribution that is not installed is
replaced by the default one, with a notice. Only the saved disks stay behind: the other kind of
machine cannot read them. (The original Marionnet drops the machines whose disks it cannot read:
keep a copy of a project that you will take back to it.) The [user
guide](USER-GUIDE.md#machines-that-are-containers) has the other differences, how to use an
image of your own, and a classroom without Internet access.

### For a computer lab

Install the package on the lab's machines, then put the images where every account finds
them, and, if the NAT or LAN bridges are used, grant the helpers to the students' group:

```bash
sudo marionnet images fetch --system
```

```bash
sudo marionnet-sudoers.sh install --enable-natbridge %students
```

The students need nothing else. Keep each session's working files on a local disk: when the
temporary directory is on a network file system, `marionnet doctor` says so, and
`MARIONNET_TMPDIR=/tmp` fixes it. A classroom without Internet access installs the images from
a local copy with `--from /path/to/copy`. (Containers are each account's own, and are carried
[another way](USER-GUIDE.md#machines-that-are-containers).)

### Optional: the guests' way to the host, and the bridges

Machines, routers, switches, hubs, cables and the *world gateway* need no privilege. The
guests' access to the host (`eth42`, which the containers do not have) and what goes through it,
the machines' graphical programs on your screen and the routers' Quagga terminals, the *NAT
bridge* and the *LAN bridge* use small privileged helpers of the original Marionnet, which an
administrator grants once (the bridges also need `jq`, `iptables` and `dnsmasq`: on Ubuntu and
Debian they come with the package, on Arch `marionnet doctor` asks for them):

```bash
sudo marionnet-sudoers.sh install --enable-natbridge "$USER"
```

## How it is used

Start Marionnet from the applications menu, or with `marionnet` (`marionnet lab.mar` opens a
project).

**1. Draw the network.** Pick components in the left column and click or drag them onto
the canvas; draw a cable from one component to another (the right kind of cable is chosen
for you). Or do it with the keyboard: `Ctrl+H` adds a host, `Ctrl+W` a switch, `Ctrl+R` a router,
and `Ctrl+C` makes a cable from the component that is selected to the next one you click, or
between the two that are selected.

![A network drawn with the keyboard: a switch, three machines and their cables](assets/screenshots/keyboard.gif)

Each end of a cable says which card or port it is plugged into (`eth0`, `port1`...), and the
addresses can be shown too; Graphviz arranges everything in one click.

![Designing: two subnets joined by a router](assets/screenshots/design.png)

**2. Configure it.** Select a component to edit it on the right: memory, distribution,
network cards, addresses, a startup script with ready-made snippets (IPv4 forwarding, routes,
NAT, services...).

![The inspector of a machine](assets/screenshots/inspector.png)

**3. Run it.** *Start All* boots every machine; each LED turns green when its link is up, and
the cables flash with the traffic. Every machine has its console:

![The console of a machine](assets/screenshots/console.png)

**4. Break it on purpose.** Give a cable or a card loss, duplication, flipped bits or delay,
and watch what TCP, ping or a routing protocol make of it (amber LEDs mark them).

![The defects of a network card](assets/screenshots/defects.png)

**5. Look at it as tables**: every interface with its addresses, the defects, the snapshots
of each machine's disk (start again from any of them), and the project's documents.

![Every interface of the lab](assets/screenshots/interfaces.png)

Light or dark, as your desktop is; the terminals opened in the dark style are dark too:

![The same lab, dark](assets/screenshots/dark.png)

Projects saved by Marionnet 1.x open with a warning: saving writes the current format, which
those versions cannot read, so save under another name to keep the original.

**A project of somebody you do not know** can be opened: one made to reach other files of your
computer is refused. Starting its machines is another matter, as running any program is. What is
root in a User-Mode Linux guest (the default on a PC) can reach, through the folder that the
guest shares with the computer, every file that you can, and use your screen as your own programs
do: so it is in the original Marionnet too. A machine that is a
[container](#machines-that-are-containers) sees that folder only.

The [user guide](USER-GUIDE.md) tells the rest: projects, snapshots, templates, exam mode,
keyboard shortcuts, scripting the lab through its control socket.

## Kathará labs

A [Kathará](https://www.kathara.org) lab (a folder with a `lab.conf`, its devices' folders and
`.startup` scripts) becomes an ordinary Marionnet project. In the window: **Project →
Import Kathará Lab…**, then the folder or the `.zip`, then where to save the project. In a terminal:

```bash
marionnet import-kathara kathara-lab_ospf.zip -o ospf.mar
```

The official labs ([Kathara-Labs](https://github.com/KatharaFramework/Kathara-Labs)) import as
they are distributed, `.zip` included. What happens:

| In the Kathará lab | In the project |
|---|---|
| a device | a machine with as many cards, on the lab's own image where it is installed as a [container](#machines-that-are-containers), as on ARM; else `kathara/quagga` on guignol, the routers' system (Quagga is there), `kathara/base`, `core`, `frr`, `bind`, `apache` on Debian trixie (FRR, Bind, Apache are there) |
| a collision domain | a cable between two devices, a hub for more (chained past 14) |
| `CD/MAC`, `mem`, `sysctl`, `env`, `exec`, `ipv6` | the card's MAC, the memory, and the startup script |
| the device's folder, `shared/`, `.startup`, `.shutdown` | carried in the machine's startup script and run at boot in Kathará's order, with its logs and its `/tmp/EOS`; the `.shutdown` scripts run on *Stop* |
| `systemctl start quagga` on an image without systemd | answered as Debian does: the daemons marked in `/etc/quagga/daemons` |
| `bridged=true` | a world gateway (the way out to the Internet, DHCP) |
| `LAB_DESCRIPTION`, `LAB_AUTHOR`... | the project's document, with the import's report |

The **report**, printed and kept in the project, lists everything as *translated*,
*approximated* or *not supported*: nothing is dropped silently. The import refuses, with the
reason, a lab Kathará itself refuses, a device with more than 8 interfaces, and images no guest
can stand for: P4 switches, SDN controllers. It names, device by device, what the User-Mode
Linux kernels lack: tunnels (IP-in-IP, GRE), VXLAN, multipath routes, `ip rule`. On the lab's
own images nothing is missing, P4 and SDN included: `marionnet images fetch --containers`
downloads the usual three, `marionnet images fetch kathara/bmv2` the one a lab asks for (the
import says which). A device's other images can be pointed at an installed distribution in
`~/.config/marionnet/kathara-images.conf`, one `image = distribution` per line (for example
`kathara/mytools = debian-trixie-16341`).

A device takes up to 1 MB of files, compressed (its folder and `shared/`): beyond, its network
captures are left out, and if that is not enough the import says which files are too big. The
project is a normal `.mar`: it opens in the original Marionnet too, unless its machines have run
as containers, which the original does not have. Scripts can import through the control socket
(`import-kathara <lab> <project.mar>`).

How close it comes is measured, not promised: the CI reads every official lab with Kathará's
own parser and ours (identical on all of them and on thousands of generated ones), then starts
29 labs (28 official ones and one of ours) in Kathará and in Marionnet and compares every
device: addresses, routes, the files that landed, the daemons running, and a ping from every
device to every address. The few differences that remain come from the guests' routing
daemons and kernels, and are listed in [COMPATIBILITY.md](COMPATIBILITY.md). On ARM, where each
device runs the image it runs in Kathará, 30 labs are compared, and there is none.

## When something does not work

```bash
marionnet doctor
```

checks everything the networks need (the images, VDE, xterm, Graphviz, the 32-bit C library of
the routers or, for the containers, Podman and what it needs, `/dev/net/tun`, the privileged
helpers, the working directory, the display) and, for each problem, prints the command that
fixes it on your distribution. The same report is in the window: main menu, **System Check**.

- **Machines do not start, routers do**: on a recent Xeon (with AMX) only the 32-bit kernel
  runs guests; `marionnet images fetch --all` adds the Debian wheezy image, which uses it, and
  `marionnet images fetch --containers` the machines that are containers, which run there too.
- **Routers do not start, machines do**: the routers' kernel is a 32-bit program, and needs the
  32-bit C library: `lib32-glibc` on Arch Linux (its `[multilib]` repository, which is off until
  you enable it), `libc6-i386` on Debian and Ubuntu.
- **No console window on Wayland** (Hyprland, Omarchy, GNOME...): the consoles need XWayland,
  also in [another terminal](USER-GUIDE.md#running-it) than xterm.
- **Another Marionnet starts instead of this one**: another `marionnet` (an original in
  `/usr/local`, a launcher in `~/.local/bin`) comes first in the `PATH`;
  `/usr/bin/marionnet doctor` names it and gives the command that renames it. See "If you
  already have the original Marionnet".

## How it is tested

It has to do what Marionnet and Kathará do, so its tests ask them. One suite gives the same
commands to the original Marionnet and to this one, and compares the outcomes; it starts the same
labs in Kathará and here, and compares every device.

| Level | Cases | What is compared |
|---|---|---|
| L1 | 30 | the project files, in both directions, and every answer of the control socket |
| L2 | 56 | the programs that run behind a network and how they are called, also when one of them fails |
| L3 | 27 | networks of real machines: routing, VLANs, STP, NAT, IPv6, defects, snapshots, exams |
| K1, K2 | 7 | the reader of Kathará labs and the import, on every official lab and on thousands of generated ones |
| K3, K4 | 32 | labs started in Kathará and here: addresses, routes, files, daemons, pings |
| C | 13 | the machines that are containers, on their own |

GitHub plays it every night: all of it on PCs, and on ARM computers whatever has machines in it;
L1, L2 and L3 once more in Debian 13, Ubuntu 26.04 and Arch, on what the package installs there. The
window has tests of its own, with the GTK of each of these. A version is published only when all is
green on exactly that version. What this program does differently from the original, and why, is
listed in [COMPATIBILITY.md](COMPATIBILITY.md); how to run the suite yourself is in
[DEVELOPMENT.md](DEVELOPMENT.md#running-the-suite).

## Repository layout

| Path | What is there |
|---|---|
| `crates/marionnet-core/` | the engine, without any GUI: the network model, the `.mar` projects (and the formats of Marionnet 1.x), the Kathará lab reader and import (`kathara/`), the processes of a simulation (UML, VDE), the control socket, `doctor`; also the headless server `marionnet-rs`, and `marionnet-container`, which runs a machine that is a container (`container/`) |
| `crates/marionnet-gui/` | the application `marionnet`: the GTK 4 / libadwaita window, the canvas, the inspector and the tables; its `doctor` and `images` commands; GUI tests under Xvfb |
| `crates/oracle-harness/` | the differential test suite (`mrn-suite`) that compares the port with the original Marionnet and the Kathará import with Kathará: cases, goldens, fixtures |
| `host/` | the original Marionnet's privileged helpers and image installer, unmodified (provenance and digests in `host/README.md`) |
| `scripts/` | `install.sh` (installs a build), `marionnet_telnet.sh` (the routers' terminals), `compat-local.sh` (the suite on your own computer) |
| `packaging/` | the `.deb`, the tarball, the Arch PKGBUILDs, the `slirpvde` build, the installer and the notes of a release, and the install test run in containers |
| `data/` | the desktop entry, the `.mar` file type, the icons, the AppArmor profile of the machines that are containers |
| `assets/` | the README's pictures |
| `oracle/` | how to build the original Marionnet used as the test oracle |
| `ci/` | what the jobs of the CI run: the suite, the tests of the window, the original, the images and Kathará to compare with |
| `.github/workflows/` | CI (lint, tests, the suite's first level, the GUI), compatibility (against the original Marionnet and against Kathará, see [COMPATIBILITY.md](COMPATIBILITY.md)) and packages (build, install checks on four distributions, releases); each on PCs and on ARM computers |

Building, testing and releasing are described in [DEVELOPMENT.md](DEVELOPMENT.md).

## Roadmap

- **TODO: download the guest images from the window.** When no image is installed, the
  window's banner should offer to download the default images (with a progress bar), so that
  a student never needs a terminal.
- A ready virtual machine (Debian 13 with everything installed) for older Linux, Windows and
  Intel Macs, if it is needed.
- The packages in the AUR, and an APT repository if a lab asks for one.
- Perhaps the other way round: a project saved as a Kathará lab.

## Licence and credits

GPL-2.0-or-later (see `LICENSE` and `NOTICE`). Marionnet is by Jean-Vincent Loddo, Luca Saiu
and the Marionnet contributors; this port reuses its privileged helpers, its image installer
and its guest images unchanged. Kathará is by the Kathará team (Roma Tre University); no part of
it is in this repository: the tests fetch it, and its labs, at pinned versions. The icon is an illustration by Mattex125 (CC-BY-SA 4.0, see
`NOTICE`), with Tux after Larry Ewing.
