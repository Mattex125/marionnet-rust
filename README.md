<p align="center"><img src="assets/icon-128.png" width="112" alt=""></p>

# Marionnet

**A virtual network laboratory.** Draw a network of Linux machines, routers, switches, hubs
and cables, press *Start All*, and it runs: every machine is a real Linux system (User-Mode
Linux) with its own console, every cable a link whose loss, delay and errors you can set. It
is made for learning networking: addressing, routing, VLANs, NAT, services, failures.

This is a Rust port of [Marionnet](https://www.marionnet.org), easy to install on a modern
Linux, with a new GTK 4 interface. Projects (`.mar`) open in both, including the ones saved
by older Marionnet versions (1.x), and the original's guest images, scripts and control
protocol are used unchanged.

![A small lab running: two subnets, a router and a way out to the Internet](assets/screenshots/running.png)

## Requirements

- **A PC with an Intel or AMD processor (x86-64).** The virtual machines are x86 Linux
  kernels: ARM laptops and Macs with Apple Silicon cannot run them, not even in a virtual
  machine.
- **Linux, from 2024 on:**

  | Works | Does not (its GTK is too old) |
  |---|---|
  | Ubuntu 24.04, 26.04 and their derivatives (Linux Mint 22, Pop!_OS 24.04, Zorin OS 18, elementary OS 8) | Ubuntu 22.04, Linux Mint 21, Zorin OS 17 |
  | Debian 13 | Debian 12 |
  | Arch Linux, Omarchy, EndeavourOS, Manjaro | |

- **About 6 GB of disk** for the guest images (a 1 GB download), and 4 GB of RAM or more
  (each virtual machine uses 128 to 192 MB).
- Administrator rights to install it. Using it needs none.

## Install

### Ubuntu, Debian, Linux Mint

```bash
wget https://github.com/Mattex125/marionnet-rust/releases/latest/download/marionnet-rs_amd64.deb
```

```bash
sudo apt install ./marionnet-rs_amd64.deb
```

### Arch Linux, Omarchy, EndeavourOS, Manjaro

The routers' images need the 32-bit C library: enable the `[multilib]` repository in
`/etc/pacman.conf` if it is not already, then:

```bash
sudo pacman -Syu --needed base-devel lib32-glibc
```

```bash
curl -LO https://github.com/Mattex125/marionnet-rust/releases/latest/download/aur-marionnet-rs-bin.tar.gz
```

```bash
tar xzf aur-marionnet-rs-bin.tar.gz && cd marionnet-rs-bin && makepkg -si
```

(`makepkg` also builds `slirpvde`, the program of the *world gateway*, which Arch's VDE no
longer has.)

If an original Marionnet is installed in `/usr/local` (from its own installer), remove it
first: its `marionnet` comes first in the `PATH`. `marionnet doctor` says so when it happens.

### Then, on every distribution: the guest images

```bash
marionnet images fetch
```

It downloads the kernels and the Debian images of the original Marionnet (about 1 GB, checked
against their published checksums) into `~/.local/share/marionnet`. Then:

```bash
marionnet doctor
```

checks everything the networks need and, for each missing piece, prints the command that
installs it. Start the program from the applications menu, or with `marionnet` (or
`marionnet lab.mar` to open a project).

### Optional: the way to the host and to the Internet through a bridge

Machines, routers, switches, hubs, cables and the *world gateway* need no privilege. The
guests' access to the host (`eth42`), the *NAT bridge* and the *LAN bridge* go through small
privileged helpers, which an administrator grants once:

```bash
sudo marionnet-sudoers.sh install --enable-natbridge "$USER"
```

### For a computer lab

Install the package on the lab's machines, then put the images where every account finds
them, and grant the helpers to the students' group:

```bash
sudo marionnet images fetch --system
```

```bash
sudo marionnet-sudoers.sh install --enable-natbridge %students
```

The students need nothing else. Keep each session's working files on a local disk: when the
temporary directory is on a network file system, `marionnet doctor` says so, and
`MARIONNET_TMPDIR=/tmp` fixes it. A classroom without Internet access can fetch the images
from a local copy: `marionnet images fetch --system --from /path/to/mirror`.

### From the sources

With [Rust](https://rustup.rs) 1.97 or newer, and on Ubuntu or Debian
`sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev libgtksourceview-5-dev`:

```bash
cargo build --release
```

```bash
sudo scripts/install.sh /usr/local
```

## How it is used

**1. Draw the network.** Pick components in the left column and click or drag them onto
the canvas; draw a cable from one component to another (the right kind of cable is chosen
for you). Each end of a cable says which card or port it is plugged into (`eth0`, `port1`...),
and the addresses can be shown too; Graphviz arranges everything in one click.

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

Light or dark, as your desktop is, and the terminals opened in the dark style are dark too:

![The same lab, dark](assets/screenshots/dark.png)

![A switch's terminal, opened in the dark style](assets/screenshots/console-dark.png)

The [user guide](USER-GUIDE.md) tells the rest: projects, exam mode, templates, keyboard
shortcuts, scripting the lab through its control socket.

## For developers

| Crate | Role |
|---|---|
| `crates/marionnet-core` | headless engine: `.mar` v3 persistence, network model, the `--control-socket` protocol, process orchestration |
| `crates/marionnet-gui` | the end-user executable `marionnet`: the GTK 4 / libadwaita GUI (Phase 4), also `--headless` and the console port helper |
| `crates/oracle-harness` | the differential suite and its runner, `mrn-suite` |

### Compatibility contract

- Projects: the `.mar` v3 format (tar.gz + JSON) only; archives written by either implementation
  open in the other.
- Control channel: the same Unix-socket protocol (`--control-socket PATH`, one text request,
  one JSON reply, 44 verbs), error texts included, so that scripts and labs work unchanged.
- Host side: the same programs with the same arguments (`vde_switch`, `wirefilter`,
  `slirpvde`, UML kernels), the same name formats (MACs, sockets, COW files), and the original
  privileged helper scripts, reused as they are.

### The oracle environment

`oracle/setup-native.sh` (as root) installs everything on Ubuntu 24.04: the apt packages, an
opam switch with OCaml 5.4.1 (versions frozen in `oracle/opam-switch.lock`), a build of the
oracle in `/opt/oracle`, its privileged helpers and the sudoers grants for the unprivileged
user `mrn`. `oracle/Dockerfile` does the same in an image. UML kernels and guest images are
fetched once with the oracle's own installer:

```bash
sudo oracle/setup-native.sh
bash /opt/oracle/src/bin/scripts/marionnet-install.sh --fetch-only --prefix /opt/oracle/images --yes
```

### Status of the port

| Step | Content | Suite |
|---|---|---|
| 3.1 | `.mar` v3 persistence (`marionnet_core::persist`) | L1-19 |
| 3.2 | network model, treeviews, project life cycle, and the `--control-socket` server with the oracle's 44 verbs and error texts (`marionnet-rs`) | **L1 green on both backends** |
| 3.3 | bidirectional `.mar` interoperability: L1-16 both ways, and the L1-20 matrix (15 projects × 2 directions × 3 hops, models and archive contents compared) | L1-16, L1-20 |
| 3.4 | simulation level, VDE part: spawner (`setpriv --pdeathsig KILL`), switches, hubs, clouds, world gateways (`vde_switch`, hublets, `wirefilter`, `slirpvde`), cables, defects, suspend/resume, unexpected deaths, `switch-info` | L2-01..06, L2-16, L2-17, L2-20 |
| 3.5 | UML machines and routers: history state + COW at device creation (sparse copy from the nearest ancestor), ghost tap on eth42, hostfs content (`boot_parameters`, relay, rc files, Quagga configs), kernel argv as the oracle's, Quagga telnet xterms, mconsole (`cad`×5 / `halt`×3 on errors only, 75 s deferred hierarchy kill), poweroff (`sysrq e`, `sysrq i`, `halt`), restart, suspend/resume, `exec` and `report` through the hostfs protocol, `history-start`, save excluding old states | L2-07..13, L2-18, L2-19 (L2: 18/21, the three bridge cases are 3.6) |
| 3.6 | the privileged boundary through the oracle's own gates: NAT bridges (`marionnet-natbridge.sh`: privilege probe, instance numbers, `up`/`down`, the warning that names the cause and its remedy, `marionnet-no-such-bridge` when no bridge could be built), LAN bridges (`marionnet-lanbridge.sh`, or the bridge configured with `MARIONNET_BRIDGE`), bridged taps (`marionnet-tap.sh create-bridged`), and the bridges given back at `quit` | L2-14, L2-15, L2-21 (**L2 21/21**) |
| 3.7 | end to end with real UML guests: the console companion `marionnet_uml_port_helper` (a Rust port of the oracle's, installed beside `marionnet-rs`), the exam locks of the control channel (`quit`, `poweroff`, `poweroff-all`, `--no-save`, `del` of a component which has run), the Quagga files written where the guest expects them | **L3 17/17 + 1 SKIP** (L3-18 needs a host without AMX) |
| 4.0 | core prerequisites of the GUI (Phase 4, `docs/FASE4-PLAN.md`): push events (`events`: one lock choke point, a guard that publishes what changed, unbounded non-blocking channels; traffic from the cables' blinker), the component registry (`registry`) and wiring rules (`wiring`), the GUI's positions (`layout`: `netmodel/layout.json`), the oracle's drawing (`dot`: `tmp/sketch.dot` byte for byte, `dot -Tplain` layout), typed operations without a verb (`api`: documents, copy to, options), the port helper in any executable (`port_helper`) | L1-21, L2-22 (**L1 22/22, L2 22/22**) |
| 4.1 | the application shell: the single executable `marionnet` (GUI by default, `--headless`, port-helper mode), the core in the same process behind `CoreLink` (requests on worker threads, events awaited on the GTK main loop, never the core's lock on it), the window (header bar, Topology / Interfaces / Defects / Snapshots / Documents views, simulation bar), the project's life cycle (new, open, save, save as, copy to, close, quit, with the unsaved-changes question), preferences (the oracle's Options menu), about, toasts from the core's notifications, the exam banner, and `--control-socket` served by the GUI's own session | `--backend gui`: **L1 22/22, L2 22/22** with the same goldens; GUI smoke test under Xvfb |
| 4.2 | the topology canvas: every kind drawn as a vector glyph with its state, cables with their kind, correctness, plugging and end LEDs; zoom (at the pointer, pinch), pan, selection (click, Ctrl, rubber band), moves with alignment guides and grid snapping, keyboard nudges; components without a position placed by Graphviz on the oracle's own DOT (off the main thread, not a change of the project), auto-arrange with the oracle's drawing options (`dotoptions`), positions, view and label toggles (port names, IPv4 addresses) kept in `netmodel/layout.json`, export as PNG, SVG or the Graphviz source | L1-21 extended (the layout written by the GUI's path survives the oracle's open and save; golden recorded from the oracle); canvas test under Xvfb: an oracle-made project placed, moved, saved, reopened, arranged, exported; 200 components without stalling the main loop |
| 4.3 | editing on the canvas: a dock of the registry's kinds by category (click: add in view; drag: add where dropped), the oracle's name suggestions (`m1`, `S1`, `d1`/`c1`…), the cable tool (drag from a component to another; ports asked only when there is a choice; straight or crossover chosen by the endpoints' polarities, so the cable is never incorrect), rename (F2; a cable is destroyed and made again, as in the oracle's GUI), delete (Delete; a component takes its cables), context menus; every edit is a verb, so the core validates it and words its refusals | editing test under Xvfb: the L1-05 network built with the canvas equals the one built with verbs, and a real oracle session reads it identically; all 36 pairs of kinds wired correctly |
| 4.4 | the live simulation on the canvas: per-component actions offered as the core's `can` allows them (start, stop, suspend, resume, restart, power off; exam-aware), Suspend/Resume All, states and LEDs from the core's events (green: link up; amber: defects on the cable or port; red: down after a run; dark: never run), cables flashing with their traffic (the blinker of the wirefilters), double click on a running machine, router or switch for its terminal (a machine's console reattached through mconsole) | live test with real guests (opt-in, as the nightly suite): two machines and a switch wired on the canvas, Start All → every LED green with no request sent while waiting, a ping through with the cables flashing, a defect → amber, Stop All → red |
| 4.5 | the inspector, a side panel for the selected component or cable: Properties built from the registry for every kind (text, numbers, switches, choices of distributions, variants, kernels and terminals from the installed images, scripts), Interfaces (MAC, MTU, IPv4/IPv6 addresses and gateways per port), Link Quality (loss, duplication, flipped bits, delays per port and direction, or per cable direction), a cable's label and kind (made again, as the oracle's dialog does), Journals of the guests, Actions, and an activity strip of the ports; every edit is a verb, a refusal is shown on the field in the core's words | parity checklist test: every field of the 8 kinds reachable, each edit gives the same model as the verb on a twin, invalid input shows the core's refusal; interfaces, port and cable defects, cable kind |
| 4.6 | the tables of the other views: Interfaces, Defects, Snapshots, Documents (the oracle's notebook), with in-cell editing (`ifconfig-set`, `defects-set`, a snapshot's comment), a filter by component, the eight actions of the oracle's snapshots menu (start in this state, export as a variant, delete this state, all but this one, all of the component except the most recent, all of the component, all but the most recent ones, all; each component keeps its root state), and documents imported, opened and removed. Fix (core): `history-del --except` also deleted the component's root state, which the oracle keeps | L2-23 (new, golden from the oracle: `history-del` and `--except`); tables test: cell edits = verbs, each menu action leaves what the oracle's menu leaves, a document imported by the GUI is listed by the oracle; live test: start in a state from the menu |
| 4.7 | startup scripts and presets: a GtkSourceView editor (shell highlighting for the guests' scripts) with a snippet library kept as data files (`resources/snippets/`: forwarding, routes, addresses, masquerade, services, host names, the readiness marker of `wait --ready`, a switch VLAN, zebra/RIP/OSPF lines under the oracle's own Quagga templates), and VM templates: a component's settings, scripts and interfaces saved outside any project (`$XDG_DATA_HOME/marionnet/templates`), offered in the dock, applied to a new component with the same verbs. Fix (core): `wait --ready` never answered ready; it now follows the oracle (the guest's marker, newer than its current boot, on a running component) | L2-24 (new, golden from the oracle: `wait --ready`); presets test: snippets reach the scripts and the oracle reads them identically, a template made in one project gives the same component in another; live test: the IPv4 forwarding preset routes between two subnets |
| 4.9 | polish and release: every action reachable from the keyboard (shortcuts in one table, also shown in a Shortcuts window; the canvas's menu with the Menu key; Enter opens a terminal), every icon-only button named for screen readers, a light/dark/system style preference, the desktop entry, icon and `.mar` MIME type, `scripts/install.sh`, our own `marionnet_telnet.sh`, and the user guide (`USER-GUIDE.md`) | keyboard-access test (57 actions); the whole suite on the three backends |
| 5 | distribution to students and labs (`docs/FASE5-PLAN.md`): the images looked for where packages and users put them; `marionnet doctor` (and System Check in the window); `marionnet images list/fetch` (the original installer, built in); the original privileged gates carried in `host/`; the `.deb` (Ubuntu 24.04/26.04, Debian 13) and the Arch PKGBUILDs (with `slirpvde` built from Debian's vde2 2.3.2, since Arch's vde2 2.3.3 dropped it; `vdeterm` for `unixterm`); the application icon and the refined glyphs; the README's screenshots, taken with real guests by `tests/screenshots.rs`, and the projects of Marionnet 1.x (format v2: OCaml `Marshal` files, read by `persist::marshal`, converted to v3 on save, as the oracle does) | L1-23 (new, golden from the oracle: v2 projects made by the original before its JSON format); `packages` workflow: install and check in fresh ubuntu:24.04, ubuntu:26.04, debian:13 and archlinux containers (real UML kernels, a switch, a world gateway, the window); suite unchanged |

**Phase 4 is complete (steps 4.0–4.7 and 4.9; 4.8, remote attach, is optional and not
done): the graphical `marionnet`** draws, edits and runs networks with the core in the same
process, and passes the same differential suite as the headless server through its own control
socket. Its tests found and fixed three divergences of the core that no golden covered (the
reading of the cables' traffic messages, `history-del --except`, `wait --ready`); the two that
concern the control channel are now pinned by L2-23 and L2-24, recorded from the oracle. At the
close of Phase 4 the whole suite — L1 22, L2 24, L3 18 — passes on the three backends, the
oracle, `marionnet-rs` and the GUI: 63/63 each, plus L3-18 skipped on this AMX host.

**Phase 3 is complete: the headless core passes the whole differential suite** — L1 21/21,
L2 21/21, L3 17/17 (+ L3-18 skipped on this AMX host), two consecutive rounds each, against
the same goldens as the oracle. Every kind of component runs for real (switches, hubs, clouds,
world gateways, cables, UML machines and routers, NAT and LAN bridges), and every verb of the
control channel answers as the oracle does.

The closure of Phase 3 added the exam archive of a graceful stop (report, history, console
and terminal into the project's documents, observed by L3-16), guest starts that no longer
block the control channel, per-layer error types, property tests of the codecs and the CI
(see `docs/FASE3-PLAN.md`, "Closing Phase 3").

The executables are `marionnet` (the window, also `--headless`), `marionnet-rs` (the headless
server, without GTK) and their companion `marionnet_uml_port_helper`, installed side by side
by `scripts/install.sh [PREFIX]` with the desktop integration, the privileged gates of the
original Marionnet (`host/`, unmodified) and the icons. `marionnet --control-socket <path>`
also serves the window's session on that socket, as the oracle's GUI does.

When a golden comparison fails, `MRN_DUMP_DIR=<dir>` makes `mrn-suite check` keep the
mismatching observation as `<dir>/<case>/<name>.json`, for a full `diff` against the golden.

```bash
cargo build --release
./target/release/marionnet-rs --control-socket /tmp/mrn/ctl.sock &
printf 'new /tmp/lab.mar\nadd switch s1\nadd hub h1\nconnect c1 s1:port1 h1:port1\nsave\n' \
  | socat - UNIX-CONNECT:/tmp/mrn/ctl.sock
```

### Running the suite

```bash
cargo build --release
sudo ./target/release/mrn-suite check --repeat 2     # the oracle against the goldens, twice
sudo MARIONNET_RS_BIN=$PWD/target/release/marionnet-rs \
     ./target/release/mrn-suite check --backend rust --repeat 2   # the port, same goldens
sudo MARIONNET_GUI_BIN=$PWD/target/release/marionnet \
     ./target/release/mrn-suite check --backend gui --level L1,L2   # the GUI, its window on Xvfb
sudo ./target/release/mrn-suite --list
```

`mrn-suite` refuses to run L2 or L3 on a host whose `/dev/net/tun` is not `0666` or whose
`net.ipv4.ip_forward` is not `1` (a reboot resets both; the goldens were recorded with them):
it prints the two commands that restore them.

Continuous integration (`.github/workflows/`): `ci.yml` runs on every push and pull request
(formatting, clippy, unit and property tests, L1 on the Rust backend against the goldens with
an image skeleton instead of the images, and the GUI: its smoke test and L1 on the `gui`
backend, under Xvfb); `suite.yml` runs the whole suite on both
backends, on demand, on a self-hosted runner prepared by `oracle/setup-native.sh`.

Three levels: **L1** (`.mar` format and control-channel contract, no process), **L2**
(command spying: every program the backend runs, through PATH shims and a fake UML kernel),
**L3** (real UML guests: reachability, routing, VLANs, STP, NAT, defects, history…). L1 and L2
run in parallel; L3 runs sequentially. Goldens are recorded from the oracle only
(`mrn-suite record`) and stored, normalized, under `crates/oracle-harness/golden/`.

On hosts whose CPU has AMX (Intel Sapphire Rapids and later), the published x86_64 UML kernel
cannot run guests; the i386 guest images cover the L3 topologies, and the one case that needs
the x86_64 image is reported as SKIP with the reason.
