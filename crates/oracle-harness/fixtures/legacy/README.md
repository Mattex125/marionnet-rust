# Projects in the formats before v3 (L1-23)

`v2-*.mar` were saved by the original Marionnet as it was before its JSON format (upstream
commit `a4055b1`, the last one writing `v2` projects: data files dumped with OCaml's
`Marshal`), driven through its control socket by `make-v2-fixtures.py`:

- `v2-empty`: an empty project;
- `v2-lab`: every kind of component, straight and crossover cables, IPv4/IPv6 addresses and
  gateways, an MTU, defects on ports and cables, startup scripts (a machine's, a router's), a
  label that is not ASCII, a LAN bridge of that time (one port, `eth0`);
- `v2-history`: a machine started and stopped once, with a comment on its state.

To make them again: build that commit (`git clone` the upstream repository elsewhere,
`git checkout a4055b1`, `dune build` with the oracle's opam switch plus `lablgtk3-extras`), run
it with `--control-socket` and the guest images (as the oracle runs in a session), then
`make-v2-fixtures.py <socket> <directory>`. The goldens of L1-23 are recorded from the oracle
(`a13af26`) opening them.
