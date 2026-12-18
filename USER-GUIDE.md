# Marionnet — user guide

Marionnet is a virtual network laboratory: you draw a network of Linux machines, routers,
switches, hubs and links to the outside world, then run it. Every machine is a real Linux
system (User-Mode Linux), every cable a real link with the defects you give it. This is the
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

`marionnet doctor` checks the host: the images, VDE, xterm, telnet, Graphviz, the 32-bit C
library of the routers' kernel, `/dev/net/tun`, the privileged helpers and their sudoers
rule, the working directory; each problem comes with the command that fixes it. The same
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
save them.

Projects saved by older Marionnet versions (1.x) open too, with a warning: saving writes the
current format, which those versions cannot read, so save under another name to keep the
original. Projects from Marionnet 0.90 must first be saved once by the original Marionnet.

## Drawing the network

- **Add** a component from the dock on the left: click (it appears in view) or drag it onto the
  canvas. It gets the name Marionnet would give it (`m1`, `R1`, `S1`…).
- **Cables**: choose **Cable** in the dock (or `Ctrl+K`), then drag from a component to another.
  When a component has several free ports you are asked which ones. Straight or crossover is
  chosen for you, from what the two ends are, so the cable always works.
- **Select** with a click (`Ctrl` adds or removes), or draw a rectangle on the background.
  **Move** by dragging; components align on each other and on a grid (hold `Alt` to move
  freely); the arrow keys move the selection too.
- **Rename** with `F2`, **delete** with `Delete` (a component takes its cables with it). The
  secondary click — or the `Menu` key, or `Shift+F10` — opens the menu of what is under the
  pointer or selected.
- **View**: the mouse wheel moves, `Ctrl`+wheel or a pinch zooms, `Ctrl+0` shows everything,
  `Ctrl+1` is 100 %. The toolbar at the top right also **arranges** everything automatically
  (with the direction and spacing of Marionnet's classic drawing), shows **port names** and
  **IPv4 addresses** on the cables, and **exports** the drawing as PNG, SVG or the Graphviz
  source.

Positions are saved in the project (`netmodel/layout.json`). A project made by the original
Marionnet has none: its components are placed automatically the first time.

## Running it

- **Start All** (`F5`), **Stop All** (`Shift+F5`), **Power Off All** are in the bar at the
  bottom; **Suspend All** and **Resume All** in its menu. A component's own menu offers what
  can be done to it now.
- Each cable has a **light at each end**: green when the link works, amber when it has
  defects, red when it is down after having run, dark when nothing ran there yet. The lights
  flash when traffic passes.
- **Double-click** a running machine (or select it and press `Enter`) to open its console again;
  on a router it opens a Quagga terminal, on a switch its VDE terminal.

## The inspector

Selecting one component or one cable opens the panel on the right:

- **Properties**: everything that can be set for this kind — memory, distribution, variant,
  kernel, number of ports, consoles, the switch's spanning tree and auto-MDI/X, the gateways'
  and bridges' networks and services, the routers' Quagga services — and the **startup
  scripts**, edited with highlighting and a menu of ready-made snippets (enable forwarding,
  routes, addresses, NAT, services, RIP and OSPF lines…).
- **Interfaces**: the MAC address, MTU, IPv4 and IPv6 addresses and gateways of each port.
- **Link Quality**: loss, duplication, flipped bits and delays, per port and direction (per
  direction for a cable).
- **Journals** of a machine or router (boot, startup script, console, commands…), and
  **Actions**.

A value the network refuses is shown in red on its field, with the reason.

## The tables

The views at the top (`Alt+1` to `Alt+5`) show the whole project at once: **Interfaces**,
**Defects**, **Snapshots** and **Documents**, editable in place, with a filter by component.
**Snapshots** are the saved disk states of the machines and routers; their menu starts a
component in a state, exports a state as a variant, or deletes states (each component always
keeps its first one). **Documents** are files kept in the project: import, open, remove.

## Templates

**Save as Template…** (in a component's menu) keeps its settings, scripts and interface
settings outside the project; templates appear in the dock and make new components like it,
in any project. They live in `~/.local/share/marionnet/templates`.

## Exam mode

With `--exam`, powering off and removing components that have run are disabled (a banner
says so), and consoles and terminals are recorded into the project's documents.

## Preferences and shortcuts

**Preferences** (`Ctrl+,`) holds the style (light, dark, or as the system), the debug mode,
whether to keep every snapshot when saving, the exam lock on deletion, and where projects are
unpacked while open. **Keyboard Shortcuts** (`Ctrl+?`) lists every key.
