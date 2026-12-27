# Developing marionnet-rs

How the port is built and checked. The [README](README.md) is for the people who use it.

The port is driven by **differential testing**: the original OCaml Marionnet
(`git.launchpad.net/marionnet`, frozen at commit `a13af26`) is the behavioural oracle, and the
expected results (goldens) are recorded from it. Built that way, the port first reproduced the
whole suite exactly. Since then the rule is the **compatibility contract** of
[COMPATIBILITY.md](COMPATIBILITY.md): the contract cases (project files both ways, the control
channel, what the guests see, the calls to the privileged helpers) must match the original
exactly; the other cases may differ when the difference is declared in
`crates/oracle-harness/divergences.toml`, and are then reported `DIVERGED`. A feature the
original lacks is measured against another reference where there is one (the Kathará import,
against Kathará); otherwise it would have native cases, recorded from the port (none so far).

## Crates

| Crate | Role |
|---|---|
| `crates/marionnet-core` | headless engine: `.mar` v3 persistence, network model, the `--control-socket` protocol, process orchestration; also `marionnet-container` (below) |
| `crates/marionnet-gui` | the end-user executable `marionnet`: the GTK 4 / libadwaita GUI (Phase 4), also `--headless` and the console port helper |
| `crates/oracle-harness` | the differential suite and its runner, `mrn-suite` |

## Compatibility contract

- Projects: the `.mar` v3 format (tar.gz + JSON), written by both implementations and opened by
  both; the v1 and v2 formats of Marionnet 1.x (OCaml `Marshal` files) are read and saved as
  v3, as the oracle does.
- Control channel: the same Unix-socket protocol (`--control-socket PATH`, one text request,
  one JSON reply, 44 verbs), error texts included, so that scripts and labs work unchanged.
- Host side: the same programs with the same arguments (`vde_switch`, `wirefilter`,
  `slirpvde`, UML kernels), the same name formats (MACs, sockets, COW files), and the original
  privileged helper scripts, reused as they are.

A number like `Q-22` in a comment is one of the original's quirks, in the order in which they were
found: the comment says what it is.

## Machines that are containers

User-Mode Linux exists for x86 only, so on ARM a machine is a rootless Podman container with one
of Kathará's images (on x86-64 it can be, for a distribution that is a container image). The
engine does not know: where it starts a UML kernel it starts `marionnet-container`
(`crates/marionnet-core/src/container/`), a small program that takes the same command line and
answers in the same way, so everything built around a kernel (states, consoles, `exec`, suspend,
history) is one code. Its three contracts:

- **the command line** of a UML kernel: `umid`, `ubda` (the disk's state, the image), `eth0` …
  (the hublets), `hostfs`, the guest's parameters;
- **the mconsole socket**, on which it answers `version`, `cad`, `halt`, `stop`, `go`, `sysrq`;
- **the files of the hostfs folder**: `boot_parameters`, the startup scripts, the relay of
  `exec` and `report`, which the script inside the machine
  (`src/scripts/marionnet-container-init.sh`) reads as a guest's relay does. That script is the
  first process of the machine: at a stop it runs what the others left for the shutdown, then
  tells every program to end and gives it ten seconds, as the init of any machine does.

It creates the container with no network and no privilege, plugs each card with `vde_plug2tap`,
run in the container's own network namespace, and packs the files the machine changed (the
overlay's upper folder, as a tar) in the history's file when the machine stops. No daemon is
involved, and nothing runs as root on the computer; an installed package adds one AppArmor
profile (`data/apparmor/`), because Ubuntu forbids user namespaces to programs without one.
The images are Kathará's, at the digests this release was tested with
(`src/container/images.rs`): none is built or kept by this project.

## The oracle environment

`oracle/setup-native.sh` (as root) installs everything on Ubuntu 24.04: the apt packages, an
opam switch with OCaml 5.4.1 (versions frozen in `oracle/opam-switch.lock`), a build of the
oracle in `/opt/oracle`, its privileged helpers and the sudoers grants for the unprivileged
user `mrn`. `oracle/Dockerfile` does the same in an image. UML kernels and guest images are
fetched once with the oracle's own installer:

```bash
sudo oracle/setup-native.sh
bash /opt/oracle/src/bin/scripts/marionnet-install.sh --fetch-only --prefix /opt/oracle/images --yes
```

## Status of the port

| Step | Content | Suite |
|---|---|---|
| 3.1 | `.mar` v3 persistence (`marionnet_core::persist`) | L1-19 |
| 3.2 | network model, treeviews, project life cycle, and the `--control-socket` server with the oracle's 44 verbs and error texts (`marionnet-rs`) | **L1 green on both backends** |
| 3.3 | bidirectional `.mar` interoperability: L1-16 both ways, and the L1-20 matrix (15 projects × 2 directions × 3 hops, models and archive contents compared) | L1-16, L1-20 |
| 3.4 | simulation level, VDE part: spawner (`setpriv --pdeathsig KILL`), switches, hubs, clouds, world gateways (`vde_switch`, hublets, `wirefilter`, `slirpvde`), cables, defects, suspend/resume, unexpected deaths, `switch-info` | L2-01..06, L2-16, L2-17, L2-20 |
| 3.5 | UML machines and routers: history state + COW at device creation (sparse copy from the nearest ancestor), ghost tap on eth42, hostfs content (`boot_parameters`, relay, rc files, Quagga configs), kernel argv as the oracle's, Quagga telnet xterms, mconsole (`cad`×5 / `halt`×3 on errors only, 75 s deferred hierarchy kill), poweroff (`sysrq e`, `sysrq i`, `halt`), restart, suspend/resume, `exec` and `report` through the hostfs protocol, `history-start`, save excluding old states | L2-07..13, L2-18, L2-19 (L2: 18/21, the three bridge cases are 3.6) |
| 3.6 | the privileged boundary through the oracle's own gates: NAT bridges (`marionnet-natbridge.sh`: privilege probe, instance numbers, `up`/`down`, the warning that names the cause and its remedy, `marionnet-no-such-bridge` when no bridge could be built), LAN bridges (`marionnet-lanbridge.sh`, or the bridge configured with `MARIONNET_BRIDGE`), bridged taps (`marionnet-tap.sh create-bridged`), and the bridges given back at `quit` | L2-14, L2-15, L2-21 (**L2 21/21**) |
| 3.7 | end to end with real UML guests: the console companion `marionnet_uml_port_helper` (a Rust port of the oracle's, installed beside `marionnet-rs`), the exam locks of the control channel (`quit`, `poweroff`, `poweroff-all`, `--no-save`, `del` of a component which has run), the Quagga files written where the guest expects them | **L3 17/17 + 1 SKIP** (L3-18 needs a host without AMX) |
| 4.0 | core prerequisites of the GUI (Phase 4): push events (`events`: one lock choke point, a guard that publishes what changed, unbounded non-blocking channels; traffic from the cables' blinker), the component registry (`registry`) and wiring rules (`wiring`), the GUI's positions (`layout`: `netmodel/layout.json`), the oracle's drawing (`dot`: `tmp/sketch.dot` byte for byte, `dot -Tplain` layout), typed operations without a verb (`api`: documents, copy to, options), the port helper in any executable (`port_helper`) | L1-21, L2-22 (**L1 22/22, L2 22/22**) |
| 4.1 | the application shell: the single executable `marionnet` (GUI by default, `--headless`, port-helper mode), the core in the same process behind `CoreLink` (requests on worker threads, events awaited on the GTK main loop, never the core's lock on it), the window (header bar, Topology / Interfaces / Defects / Snapshots / Documents views, simulation bar), the project's life cycle (new, open, save, save as, copy to, close, quit, with the unsaved-changes question), preferences (the oracle's Options menu), about, toasts from the core's notifications, the exam banner, and `--control-socket` served by the GUI's own session | `--backend gui`: **L1 22/22, L2 22/22** with the same goldens; GUI smoke test under Xvfb |
| 4.2 | the topology canvas: every kind drawn as a vector glyph with its state, cables with their kind, correctness, plugging and end LEDs; zoom (at the pointer, pinch), pan, selection (click, Ctrl, rubber band), moves with alignment guides and grid snapping, keyboard nudges; components without a position placed by Graphviz on the oracle's own DOT (off the main thread, not a change of the project), auto-arrange with the oracle's drawing options (`dotoptions`), positions, view and label toggles (port names, IPv4 addresses) kept in `netmodel/layout.json`, export as PNG, SVG or the Graphviz source | L1-21 extended (the layout written by the GUI's path survives the oracle's open and save; golden recorded from the oracle); canvas test under Xvfb: an oracle-made project placed, moved, saved, reopened, arranged, exported; 200 components without stalling the main loop |
| 4.3 | editing on the canvas: a dock of the registry's kinds by category (click: add in view; drag: add where dropped), the oracle's name suggestions (`m1`, `S1`, `d1`/`c1`…), the cable tool (drag from a component to another; ports asked only when there is a choice; straight or crossover chosen by the endpoints' polarities, so the cable is never incorrect), rename (F2; a cable is destroyed and made again, as in the oracle's GUI), delete (Delete; a component takes its cables), context menus; every edit is a verb, so the core validates it and words its refusals | editing test under Xvfb: the L1-05 network built with the canvas equals the one built with verbs, and a real oracle session reads it identically; all 36 pairs of kinds wired correctly |
| 4.4 | the live simulation on the canvas: per-component actions offered as the core's `can` allows them (start, stop, suspend, resume, restart, power off; exam-aware), Suspend/Resume All, states and LEDs from the core's events (green: link up; amber: defects on the cable or port; red: down after a run; dark: never run), cables flashing with their traffic (the blinker of the wirefilters), double click on a running machine, router or switch for its terminal (a machine's console reattached through mconsole) | live test with real guests (opt-in, as the nightly suite): two machines and a switch wired on the canvas, Start All → every LED green with no request sent while waiting, a ping through with the cables flashing, a defect → amber, Stop All → red |
| 4.5 | the inspector, a side panel for the selected component or cable: Properties built from the registry for every kind (text, numbers, switches, choices of distributions, variants, kernels and terminals from the installed images, scripts), Interfaces (MAC, MTU, IPv4/IPv6 addresses and gateways per port), Link Quality (loss, duplication, flipped bits, delays per port and direction, or per cable direction), a cable's label and kind (made again, as the oracle's dialog does), Journals of the guests, Actions, and an activity strip of the ports; every edit is a verb, a refusal is shown on the field in the core's words | parity checklist test: every field of the 8 kinds reachable, each edit gives the same model as the verb on a twin, invalid input shows the core's refusal; interfaces, port and cable defects, cable kind |
| 4.6 | the tables of the other views: Interfaces, Defects, Snapshots, Documents (the oracle's notebook), with in-cell editing (`ifconfig-set`, `defects-set`, a snapshot's comment), a filter by component, the eight actions of the oracle's snapshots menu (start in this state, export as a variant, delete this state, all but this one, all of the component except the most recent, all of the component, all but the most recent ones, all; each component keeps its root state), and documents imported, opened and removed. Fix (core): `history-del --except` also deleted the component's root state, which the oracle keeps | L2-23 (new, golden from the oracle: `history-del` and `--except`); tables test: cell edits = verbs, each menu action leaves what the oracle's menu leaves, a document imported by the GUI is listed by the oracle; live test: start in a state from the menu |
| 4.7 | startup scripts and presets: a GtkSourceView editor (shell highlighting for the guests' scripts) with a snippet library kept as data files (`resources/snippets/`: forwarding, routes, addresses, masquerade, services, host names, the readiness marker of `wait --ready`, a switch VLAN, zebra/RIP/OSPF lines under the oracle's own Quagga templates), and VM templates: a component's settings, scripts and interfaces saved outside any project (`$XDG_DATA_HOME/marionnet/templates`), offered in the dock, applied to a new component with the same verbs. Fix (core): `wait --ready` never answered ready; it now follows the oracle (the guest's marker, newer than its current boot, on a running component) | L2-24 (new, golden from the oracle: `wait --ready`); presets test: snippets reach the scripts and the oracle reads them identically, a template made in one project gives the same component in another; live test: the IPv4 forwarding preset routes between two subnets |
| 4.9 | polish and release: every action reachable from the keyboard (the shortcuts are in the tables of `app.rs`, also shown in a Shortcuts window; the canvas's menu with the Menu key; Enter opens a terminal), every icon-only button named for screen readers, a light/dark/system style preference, the desktop entry, icon and `.mar` MIME type, `scripts/install.sh`, our own `marionnet_telnet.sh`, and the user guide (`USER-GUIDE.md`) | keyboard-access test (every action of the window); the whole suite on the three backends |
| 5 | distribution to students and labs: the images looked for where packages and users put them; `marionnet doctor` (and System Check in the window); `marionnet images list/fetch` (the original installer, built in); the original privileged gates carried in `host/`; the `.deb` (Ubuntu 24.04/26.04, Debian 13) and the Arch PKGBUILDs (with `slirpvde` built from Debian's vde2 2.3.2, since Arch's vde2 2.3.3 dropped it; `vdeterm` for `unixterm`); the application icon and the refined glyphs; the README's screenshots, taken with real guests by `tests/screenshots.rs`, and the projects of Marionnet 1.x (format v2: OCaml `Marshal` files, read by `persist::marshal`, converted to v3 on save, as the oracle does) | L1-23 (new, golden from the oracle: v2 projects made by the original before its JSON format); `packages` workflow: install and check in fresh ubuntu:24.04, ubuntu:26.04, debian:13 and archlinux containers (real UML kernels, a switch, a world gateway, the window); suite unchanged |
| 6 | ARM: machines that are containers (above), a second way to run a guest beside User-Mode Linux, chosen by the distribution; the images (`images fetch --containers`, or any image by name), what `doctor` checks for them, the Kathará import on a lab's own images; the `.deb`, the tarball and the installer for aarch64. Fix, in the packages of 0.1.0 and 0.2.0: the gates of the NAT and LAN bridges read a library of the original's, `bashbricks.sh`, which was not in the package | L3 on containers, against the original's verdicts; K3 and K4 with the same image on both sides (no difference); C-01..13 (new); all three on GitHub's ARM runners with the package installed, and on x86-64; the packages' own check now builds a NAT bridge |
| 7 | 1.0.0: IPv6 throughout (routers, RIPng, OSPFv3, the NAT bridge, Kathará's lab), and what an independent test of the whole program found, some fifty defects, with those met while correcting them. The largest: the work of a session that ended abruptly is recovered (`recovery`); what takes time (a guest, a bridge, the end of a process) no longer holds the session, so nobody waits; the graphical programs of the classic guests reach the right screen (`screen`); nothing survives a Marionnet that was killed (`remains`); a project made on purpose cannot reach other files. And the keys that build the network (`app::TOPOLOGY_SHORTCUTS`) | L1-24..30, L2-25..56, L3-19..27 (new), with unit and window tests, one of them on a real keyboard; the suite and the window's tests in Debian 13, Ubuntu 26.04 and Arch too |

At 1.0.0 the suite has 113 cases against the original (L1 30, L2 56, L3 27), 39 against Kathará
(K1 3, K2 4, K3 18, K4 14) and 13 of the machines that are containers (C). What follows is how it
stood when each phase was closed.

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
block the control channel, per-layer error types, property tests of the codecs and the CI.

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

## Running the suite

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

Continuous integration (`.github/workflows/`):

- `ci.yml`, every push to `main` and every pull request (by hand on any other branch, Actions →
  ci → Run workflow): formatting, clippy, unit and property tests, L1 on the Rust backend against
  the goldens (with an image skeleton instead of the images) and the GUI (its tests and L1 on the
  `gui` backend, under Xvfb), all on x86-64 and on ARM; the GUI's tests once more in Debian 13,
  Ubuntu 26.04 and Arch, each with the GTK it has (`ci/window-tests.sh`);
- `compat.yml`, the compatibility contract ([COMPATIBILITY.md](COMPATIBILITY.md)) on GitHub's
  own runners:
  - K1 and K2 on every push, to any branch, and every pull request (Kathará's lab reader and the
    import, against Kathará; a few minutes), but not for a push of documents, pictures or packaging
    alone; with `ci.yml` and `packages.yml`, what a push to `main` must pass;
  - the heavy jobs nightly, on demand (Actions → compat → Run workflow, any branch), and for
    every release: the original built from Launchpad at the pinned commit, then L1, L2 and L3
    (twice) on the oracle, `marionnet-rs` and the GUI, one job each; K2-03 (the imported
    projects opened by the original); K3/K4 (Kathará's labs live, in Docker; K4 needs a CPU that
    GitHub gives at random, and a warning on the whole run says when none of its three tries got
    one: start it again, for `K4` alone); then, with the
    `.deb` installed on ARM (Ubuntu 24.04 and 26.04) and on a PC, L3, C and K3/K4 with
    containers for guests; and L1, L2 and L3 in Debian 13, Ubuntu 26.04 and Arch, on what the
    package installs there and with the programs of that distribution (`ci/distribution.sh`;
    `levels: D` for these alone). They test
    against what this project does not control (the original under load, Docker Hub, the
    runners and their caches), so they do not block a push: a red nightly run is looked into
    (GitHub mails it); they do block a release (below). Run them on demand before merging
    anything that touches the core, the harness or the CI scripts;
  - weekly, when the original is no longer at the pinned commit, its latest one against the
    goldens (L1, L2, L3), to see a change on its side (it warns, never blocks);
- `packages.yml`, every push to `main` and every pull request (by hand on any other branch): the
  packages, installed and checked in fresh containers (see Releasing).

Every job calls a script of `ci/`. A red job of `compat.yml` says on the page of its run which
cases failed and why, a green one which cases it could not play. `scripts/compat-local.sh` runs
the same scripts on a developer's machine, with the same report in `results/`:

```bash
scripts/compat-local.sh --setup                      # once: build the original, fetch the images
scripts/compat-local.sh                              # L1, L2, L3, K1, K2 on the three backends
scripts/compat-local.sh --levels K1,K2 --backends rust
```

It needs Linux x86_64, sudo, `/dev/net/tun`, about 15 GB free, Python 3.12+ for K1 to K4 and a
Docker daemon for K3 and K4 (Kathará goes into a venv under `~/.cache/marionnet-ci`), and a CPU
without AMX for L3-18, L3-22, L3-26 and K4. With containers for guests, on ARM too, it is two
commands, on a computer that can be thrown away (a virtual machine: the first changes its system,
installs the package, and creates the user `mrn` with its images; with `--switches` also those of
the P4 and SDN labs, 1 GB more, or C-13 is skipped):

```bash
sudo ci/setup-containers.sh dist/marionnet-rs_*.deb
sudo env INSTALLED=yes bash ci/suite.sh rust L3,C 1 -- --guests container
```

In another distribution (`debian:13`, `ubuntu:26.04`, `archlinux:latest`), in a container of it,
on the package made from the release build:

```bash
mkdir -p results
v=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
packaging/deb/build-deb.sh $v && packaging/tarball.sh $v
DOCKER_ARGS="-v $PWD/results:/src/results -v /opt/oracle/images:/opt/oracle/images:ro -v /opt/oracle/src:/opt/oracle/src:ro --shm-size 4g" \
  packaging/test/run-in-container.sh debian:13 $v "/src/ci/distribution.sh rust L1,L2,L3"
```

Three levels: **L1** (`.mar` format and control-channel contract, no process), **L2**
(command spying: every program the backend runs, through PATH shims and a fake UML kernel),
**L3** (real UML guests: reachability, routing, VLANs, STP, NAT, defects, history…), and the
Kathará levels, compared live with Kathará: **K1** (its lab reader), **K2** (the import,
without guests), **K3** and **K4** (labs started in Kathará and in the port, the devices
compared; K4 needs a CPU without AMX). A level more is for the machines that are containers:
**C**, what neither the original nor Kathará can be asked (`--guests container` only, which also
plays L3, K3 and K4 with containers). L1, L2, K1 and K2 run in parallel; L3, K3, K4 and C run
sequentially. Goldens are recorded from the oracle
(`mrn-suite record`) and stored, normalized, under `crates/oracle-harness/golden/`; the goldens
of native cases, when there are any, are recorded from the port (`mrn-suite record --backend
rust --native`) under `crates/oracle-harness/golden-native/`. The few verdicts that containers
give better than the original's guests are under `crates/oracle-harness/golden-containers/`.
Outcomes: `PASS`, `DIVERGED` (a difference declared in `divergences.toml`, allowed on
non-contract cases; of the contract's, on the routes and pings of K3/K4 and on one observation
each of L3-12 and L3-17: `WAIVABLE`, in `contract.rs`), `FAIL`, `SKIP`.

Two tests of the window take the pictures of the README when they are told where to put them: the
first runs a lab of real guests, as root, the second makes the animated one (`keyboard.gif`).

```bash
export MRN_SCREENSHOTS=$PWD/assets/screenshots
cargo test --release -p marionnet-gui --test screenshots --config \
  'target."cfg(unix)".runner = ["sudo", "-E", "xvfb-run", "-a", "-s", "-screen 0 1920x1080x24"]'
xvfb-run -a cargo test --release -p marionnet-gui --test keyboard
```

On hosts whose CPU has AMX (Intel Sapphire Rapids and later), the published x86_64 UML kernel
cannot run guests; the i386 guest images cover the L3 topologies, and the cases that need the
x86_64 image (L3-18, L3-22, L3-26, K4) are reported as SKIP with the reason.

## Releasing

The `packages` workflow (`.github/workflows/packages.yml`) builds the `.deb` and the binary
tarball on Ubuntu 24.04, for x86-64 and for ARM (each on its own runners: nothing is
cross-compiled), installs and checks them in fresh containers (Ubuntu 24.04 and 26.04, Debian 13;
on x86-64 also Arch, from the binary and from the sources), and on a tag `v<version>` (equal to the
`version` of `Cargo.toml`) runs the whole compatibility suite (`compat.yml`, called) on the
tagged commit, then publishes the GitHub release: the packages, their version-less copies
(the README's "latest" links), `SHA256SUMS`, and the AUR recipes with their checksums and
`.SRCINFO`, ready to be pushed to the AUR. Nothing is published unless that suite is green;
when one of its jobs fails for a reason outside the code (a runner, a cache, a download),
"Re-run failed jobs" on that run tries it again, and the release follows.

Without a tag (a push to `main`, a pull request, by hand) the same job runs as a rehearsal, without
the suite unless it is asked for, and stops just before publishing. To release, in one commit: the
new `version` in the root `Cargo.toml`, the `Cargo.lock` that goes with it (any plain `cargo build`,
or `cargo update -w`, rewrites the workspace crates' versions there; the release builds with
`--locked` and fails without it), the `pkgver` of the two recipes in `packaging/arch/` (`ci.yml`
checks that it is the same), and `packaging/release-notes.md`. Once that commit is green on `main`:

```bash
git tag v1.0.0 && git push origin v1.0.0
```

