# Marionnet — user guide

Marionnet is a virtual network laboratory: you draw a network of Linux machines, routers,
switches, hubs and links to the outside world, then run it. Every machine is a real Linux
system (User-Mode Linux, or [a container](#machines-that-are-containers)), every cable a real
link with the defects you give it. This is the
guide of the Rust version's graphical interface, `marionnet`. Its projects are the original
Marionnet's `.mar` files: it opens the original's projects, old formats included, and saves
them in the current format (v3), which an original Marionnet from August 2026 on opens (an
older one does not: keep a copy of a project you will take back to it).

## Installing

The [README](README.md#install) gives the commands for each distribution: a package (`.deb`
for Ubuntu and Debian, a PKGBUILD for Arch), then the guest images:

```bash
marionnet images fetch           # for you, in ~/.local/share/marionnet
sudo marionnet images fetch --system   # for every account (a computer lab)
marionnet images list            # what is published, and what is installed
```

A download that stops halfway goes on with the same command, which takes only what is missing.

On an ARM computer the images are Kathará's, and each account has its own
([below](#machines-that-are-containers)).

`marionnet doctor` checks the host: the images, VDE, xterm, telnet, Graphviz, the 32-bit C
library of the routers' kernel, Podman where the machines are containers, `/dev/net/tun`, the
privileged helpers and their sudoers rule, what the NAT bridge needs, the working directory;
each problem comes with the command that fixes it. The same
report is in the window (main menu, **System Check**), and a banner says when no guest image
is installed.

## Starting

```bash
marionnet                    # the window
marionnet lab.mar            # the window, with a project
marionnet --exam lab.mar     # exam mode (see below)
```

`marionnet --control-socket <path>` also lets scripts drive the session you are looking at
(the control protocol of Marionnet); `marionnet --headless --control-socket <path>` runs
without a window.

## Projects

The **Project** menu (top left) creates, opens, saves, saves under another name, copies
(**Copy To** writes a copy and keeps working on the current file) and closes projects. The
title shows a dot while there are unsaved changes; closing or quitting then asks whether to
save them, and names the machines whose work would be lost. A network that is running has to be
stopped before it is saved or copied, because the disks of its machines are part of the project;
closing and quitting stop it by themselves.

Projects saved by older Marionnet versions (1.x) open too, with a warning: saving writes the
current format, which those versions cannot read, so save under another name to keep the
original. Projects from Marionnet 0.90 must first be saved once by the original Marionnet.

### If Marionnet stops halfway

After a crash, a power cut or the end of your desktop session, the work that you had not saved is
still in Marionnet's temporary folder, the disks of the machines included. The next time that it
starts, Marionnet says what it found and offers to make a project of it: a new file beside the old
one, `recovered-NAME.DATE.mar`, which never replaces yours. In a terminal:

```bash
marionnet recover --list      # what there is; without --list, a project of each
```

The temporary folder is `/tmp`, which on many systems does not outlive the computer: on Debian 13,
Arch and Fedora it is in memory, on Ubuntu it is emptied at each start. There a crash of Marionnet
loses nothing, a power cut does. To be safe from that too, keep the open projects in a folder that
stays, with this line in the file `~/.marionnet/marionnet.conf` (make it, if it is not there):

```bash
MARIONNET_TMPDIR=/var/tmp
```

It must be a folder on a disk of this computer, not on a USB stick: the networks need files there
that the format of the sticks does not have. And its path must be short and plain, at most 48
characters with no space, comma or quote among them (nor an `à`, in which the kernel of a machine
sees a space). When the folder will not do Marionnet says why, and uses another. A project itself
can be on a stick, in a folder with any name: opened, saved, started from there.

## Drawing the network

- **Add** a component from the dock on the left: click (it appears in view) or drag it onto the
  canvas. It gets the name Marionnet would give it (`m1`, `R1`, `S1`…). Or press its key, which the
  dock shows:

  | Key | Adds | | Key | Adds |
  |---|---|---|---|---|
  | `Ctrl+H` | a machine (a **h**ost) | | `Ctrl+D` | a clou**d** |
  | `Ctrl+R` | a **r**outer | | `Ctrl+G` | a world **g**ateway |
  | `Ctrl+W` | a s**w**itch | | `Ctrl+T` | a NA**T** bridge |
  | `Ctrl+U` | a h**u**b | | `Ctrl+L` | a **L**AN bridge |

- **Cables**: `Ctrl+C` makes one. If two components are selected, it connects them; if one is, click
  the other; if none is, click the two. The ports are chosen for you, the first free ones. For many
  cables, or to choose the ports yourself, take **Cable** in the dock (or `Ctrl+K`): click a
  component and then the other, or drag from one to the other; you are asked for the ports when
  there is a choice, and `Escape` leaves it. Straight or crossover is always chosen for you, from
  what the two ends are, so the cable works.
- **Select** with a click (`Ctrl` adds or removes), or draw a rectangle on the background.
  **Move** by dragging; components align on each other and on a grid (hold `Alt` to move
  freely); the arrow keys move the selection too.
- **Rename** with `F2`, **delete** with `Delete` (a component takes its cables with it). The
  secondary click — or the `Menu` key, or `Shift+F10` — opens the menu of what is under the
  pointer or selected.
- **View**: the mouse wheel moves, `Ctrl`+wheel or a pinch zooms, `Ctrl+0` shows everything,
  `Ctrl+1` is 100 %. The toolbar at the top right also **arranges** everything automatically
  (`Ctrl+Shift+A` does too; with the direction and spacing of Marionnet's classic drawing), shows
  **port names** and **IP addresses** on the cables, and **exports** the drawing as PNG, SVG or the
  Graphviz source.

Positions are saved in the project (`netmodel/layout.json`). A project made by the original
Marionnet has none, nor has a network that a script builds while you watch
([control socket](#starting)): they are arranged for you, again at each change, until you move or
change something by hand.

## Running it

- **Start All** (`F5`), **Stop All** (`Shift+F5`), **Power Off All** are in the bar at the
  bottom; **Suspend All** and **Resume All** in its menu. A component's own menu offers what
  can be done to it now.
- **Stop** lets a machine shut down by itself, which takes a few seconds; **Power Off** cuts it
  off. If a machine does not want to stop, for example because its startup script never ends, you
  are told after 20 seconds, and it is ended a minute later. **Power Off** ends it at once, also
  while the project is being closed.
- Each cable has a **light at each end**: green when the link works, amber when it has
  defects, red when it is down after having run, dark when nothing ran there yet. The lights
  flash when traffic passes.
- **Disconnect**, in the menu of a cable, unplugs it while the network runs, to see what the
  network does without it; **Reconnect** plugs it in again.
- **Double-click** a running router (or select it and press `Enter`) to open a Quagga terminal, a
  switch its VDE terminal, a machine that is a [container](#machines-that-are-containers) its
  console, if you closed it. The console of the other machines stays open as long as they run.

Each machine opens its console in an xterm. You can have your own terminal instead, with a line in
the file `~/.marionnet/marionnet.conf`, as in the original Marionnet:

```bash
MARIONNET_TERMINAL=gnome-terminal,-t,--
```

It is the name of the program, then its option for the title of the window and the one for what to
run in it. The others that were tried: `konsole,-T,-e`, `xfce4-terminal,-T,-x`, `kitty,-T,-e`,
`alacritty,-T,-e` and `rxvt,-title,-e`. If the program is not installed, an xterm opens, and
Marionnet says so. The terminals of the routers and of the switches are always xterms.

### Graphical programs of the machines

`wireshark`, `xterm`, `geany` and the other graphical programs of a Debian machine open on your
screen: write the name in the machine's console (with `&` after it, to go on using the console).
They come through the hidden card that joins each machine to your computer (`eth42`), so they need:

- the [privileged helper](README.md#optional-the-guests-way-to-the-host-and-the-bridges), once;
  `marionnet doctor` says whether it is there;
- a firewall, if your computer has one, that lets in what comes from the network `172.23.0.0/16`
  (with ufw: `sudo ufw allow from 172.23.0.0/16`);
- on the older Debian wheezy image, `mount /dev/pts` in the machine before `xterm` or `ssh`, as in
  the original Marionnet.

On your screen they are like your own programs, which see each other's windows and keys: start
only the projects of people you trust. No other computer can use your screen this way, nor the
other users of this computer.

The routers and the machines that are [containers](#machines-that-are-containers) have none: look
at the traffic with `tcpdump`.

## The inspector

Selecting one component or one cable opens the panel on the right:

- **Properties**: everything that can be set for this kind — memory, distribution, variant,
  kernel, number of ports, consoles, the switch's spanning tree and auto-MDI/X, the gateways'
  and bridges' networks and services, the routers' Quagga services — and the **startup
  scripts**, edited with highlighting and a menu of ready-made snippets (enable forwarding,
  routes, addresses, NAT, services, RIP and OSPF lines…).
- **Interfaces**: the MAC address, MTU, IPv4 and IPv6 addresses and gateways of each port
  (an address with the length of its network: `192.168.1.10/24`, `2001:db8:1::10/64`). A port
  without an address starts down: in the machine's console, `dhclient eth0` asks for one, where
  there is a DHCP service (the *world gateway* and the *NAT bridge* have their own).
- **Link Quality**: loss, duplication, flipped bits and delays, per port and direction (per
  direction for a cable).
- **Journals** of a machine or router (boot, startup script, console, commands…), and
  **Actions**.

What you write in a field is given when you leave it, with `Enter`, with the check mark beside it
or by going elsewhere; `Escape` puts back what was there. A value the network refuses is shown in
red on its field, with the reason. Another distribution brings the memory that it suggests, if the
machine has less.

## The tables

The views at the top (`Alt+1` to `Alt+5`) show the whole project at once: **Interfaces**,
**Defects**, **Snapshots** and **Documents**, editable in place, the first three with a filter by
component. Click a cell, write, and click the next: what is in a cell is given when you leave it.
`Escape` leaves it as it was.
**Snapshots** are the saved disk states of the machines and routers; their menu starts a
component in a state, exports a state as a variant, or deletes states (each component always
keeps its first one). **Documents** are files kept in the project: import, open, remove.

## IPv6

A port can have an IPv4 address, an IPv6 one, or both; a machine can also give them to itself,
in its console or in its startup script (`ip -6 …`, `radvd`). Routers forward both, and the
Quagga services of a router include RIPng and OSPFv3.

An address is written with the length of its network, `2001:db8:1::10/64`, a gateway without. What
no machine would take (a `::` forgotten, no length, an MTU under 1280) is said over the fields of
its port, and again when the machine starts.

Two things depend on your computer:

- **Out of the virtual network** IPv6 goes through a *NAT bridge*, with **IPv6** turned on in its
  properties: it announces a private network, and a machine numbers itself from it as soon as its
  card is up (`dhclient eth0`, for an IPv4 address too, or `ip link set eth0 up`). It works only
  where your computer has IPv6 itself, with a way to the Internet: elsewhere the fields are
  greyed, and a bridge that asks for it starts with IPv4 only, and says so. The *world gateway* is
  IPv4 only, as in the original Marionnet.
- **In the machines that are containers** IPv6 is that of your computer's kernel. Nearly all have
  it; where it was turned off (`ipv6.disable=1` at boot), Marionnet says so when such a machine
  starts.

## Machines that are containers

On an ARM computer every machine and router is a container, run by Podman as you, without any
privilege. On a PC it is one when its **distribution** is a container image; `marionnet images
fetch --containers` downloads Kathará's. It is used like any other machine: console, startup
scripts, interfaces, the routers' Quagga terminals, suspension, snapshots, `exec` and `report`
from a script. What is different:

- **One kernel for all of them**, your computer's. What needs a module of the kernel works when
  your computer has it, and nearly all do: IPv6, VLANs, tunnels, netfilter, traffic control,
  multipath routes, `ip rule`, VXLAN, Open vSwitch. `iptables-legacy` gives its rules to the newer
  nftables where the kernel no longer has the old tables. Where IPv6 is turned off in the kernel,
  Kathará's P4 switch (`kathara/bmv2`) does not start, in Kathará either.
- **Memory** is not a limit: a machine takes what it needs, about 10 MB when it does nothing.
- **No graphical programs** in the machines, and no `eth42`, the original's hidden card that
  gives your computer access to a guest: to reach one from outside, use a *NAT bridge*.
- **No systemd**: a service starts with `service NAME start` (or `/etc/init.d/NAME start`).
  Nor `reboot`: use *Restart*, or `poweroff` and then *Start*.
- **Disks**: a snapshot holds the files that changed since the image. One made by a container
  cannot start a User-Mode Linux machine, nor the reverse: a project that comes from the other
  kind of computer opens, says so, and its machines start from a clean disk.

**Other images.** Any container image that has `bash` can be a machine:

```bash
marionnet images fetch kathara/bind debian:13      # from Docker Hub, or any registry
podman build -t course . && marionnet images fetch localhost/course     # your own
```

Each becomes a distribution (`kathara-bind`, `debian-13`, `course`). The names of the three that
`--containers` downloads are theirs alone: beside `kathara-frr`, which is `kathara/frr:9`, the image
`kathara/frr` is `kathara-frr-latest`. A distribution is a line of text in
`~/.local/share/marionnet/containers/machine-<name>`: remove that file to take it off the list,
and `podman rmi` the image to free the disk. An image whose name is already another's is not
installed: you are told which file to remove first. A file called `router-<name>` does the same for
a router, whose image must have Quagga.

**A classroom without a network.** On a computer that has the images, then on each account of
the others:

```bash
podman save -m -o images.tar kathara/base kathara/frr:9 kathara/quagga
podman load -i images.tar && marionnet images fetch --containers
```

(The second command complains that it cannot reach the network, then takes what was loaded.)

## Templates

**Save as Template…** (in a component's menu) keeps its settings, scripts and interface
settings outside the project; templates appear in the dock and make new components like it,
in any project. They live in `~/.local/share/marionnet/templates`.

## Exam mode

With `--exam`, powering off and removing components that have run are disabled (a banner
says so), and consoles and terminals are recorded into the project's documents. Leaving the
project, or Marionnet, shuts the machines down and saves, without asking: nothing of the work can
be thrown away by mistake. With `--exam-allow-delete` too, what has run can be removed.

## Preferences and shortcuts

**Preferences** (`Ctrl+,`) holds the style (light, dark, or as the system) and, until you quit, the
debug mode, whether to keep every snapshot when saving, and where the next project is unpacked
while open. **Keyboard Shortcuts** (`Ctrl+?`) lists every key.

Those that [draw the network](#drawing-the-network) act in the **Topology** view only, and not while
you are writing in a field: they act again after `Enter`, or `Escape`. `Ctrl+C` on a selected text
copies it, as everywhere. No shortcut acts while a question is open, and a key held down does its
thing once: it adds one component, not many. (The arrows and the zoom go on.)

The original Marionnet has other letters, which it does not show: there `Ctrl+M` is a machine,
`Ctrl+H` a hub, and `Ctrl+W` closes the project, as `Ctrl+Shift+W` does here.
