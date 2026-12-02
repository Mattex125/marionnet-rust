# marionnet-rust

A Rust port of [Marionnet](https://www.marionnet.org), the virtual network laboratory based on
User-Mode Linux and VDE. Licence: GPL-2.0-or-later (see `LICENSE` and `NOTICE`).

The port is driven by **differential testing**: the original OCaml implementation
(`git.launchpad.net/marionnet`, frozen at commit `a13af26`) is the behavioural oracle, and every
module of the Rust engine must pass the same suite the oracle passes.

| Crate | Role |
|---|---|
| `crates/marionnet-core` | headless engine: `.mar` v3 persistence, network model, the `--control-socket` protocol, process orchestration |
| `crates/marionnet-gui` | graphical front-end, a client of the core |
| `crates/oracle-harness` | the differential suite and its runner, `mrn-suite` |

## Compatibility contract

- Projects: the `.mar` v3 format (tar.gz + JSON) only; archives written by either implementation
  open in the other.
- Control channel: the same Unix-socket protocol (`--control-socket PATH`, one text request,
  one JSON reply, 44 verbs), error texts included, so that scripts and labs work unchanged.
- Host side: the same programs with the same arguments (`vde_switch`, `wirefilter`,
  `slirpvde`, UML kernels), the same name formats (MACs, sockets, COW files), and the original
  privileged helper scripts, reused as they are.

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

## Running the suite

```bash
cargo build
sudo ./target/debug/mrn-suite check --repeat 2     # the oracle against the goldens, twice
sudo ./target/debug/mrn-suite check --backend rust # the port against the same goldens
sudo ./target/debug/mrn-suite --list
```

Three levels: **L1** (`.mar` format and control-channel contract, no process), **L2**
(command spying: every program the backend runs, through PATH shims and a fake UML kernel),
**L3** (real UML guests: reachability, routing, VLANs, STP, NAT, defects, history…). L1 and L2
run in parallel; L3 runs sequentially. Goldens are recorded from the oracle only
(`mrn-suite record`) and stored, normalized, under `crates/oracle-harness/golden/`.

On hosts whose CPU has AMX (Intel Sapphire Rapids and later), the published x86_64 UML kernel
cannot run guests; the i386 guest images cover the L3 topologies, and the one case that needs
the x86_64 image is reported as SKIP with the reason.
