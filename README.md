# marionnet-rs

Rust port of [Marionnet](https://www.marionnet.org), the virtual network laboratory based on
User-Mode Linux and VDE. Licence: GPL-2.0-or-later (see `LICENSE` and `NOTICE`).

The port is driven by **differential testing**: the original OCaml implementation, frozen at
commit `a13af26`, is the behavioural oracle, and every module of the Rust engine must pass the
same suite the oracle passes.

| Crate | Role |
|---|---|
| `crates/marionnet-core` | headless engine: `.mar` v3, network model, `--control-socket` protocol, process orchestration |
| `crates/marionnet-gui` | graphical front-end, a client of the core |
| `crates/oracle-harness` | differential test suite (L1 format/protocol, L2 command spying, L3 end-to-end) and the `mrn-suite` runner |

Documents: `docs/FASE1-REPORT.md` (analysis of the original), `docs/ORACLE.md` (oracle
environment and platform findings), `docs/TEST-SUITE.md` (the suite, how to run it),
`docs/QUIRKS.md` (observable behaviours of the oracle and the position taken on each),
`docs/FASE3-PLAN.md` (incremental rewrite of the core).

Quick start (as root, on a machine prepared by `oracle/setup-native.sh` or in the image of
`oracle/Dockerfile`):

```bash
cargo build
./target/debug/mrn-suite check --repeat 2     # the oracle against the goldens, twice
```
