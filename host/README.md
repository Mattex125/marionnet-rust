# Host-side scripts of the original Marionnet

These files come **unmodified** from the original Marionnet
(<https://git.launchpad.net/marionnet>, commit `a13af2613ab4519ba5b288ada17d49012366f779`,
the oracle of the differential suite), by Jean-Vincent Loddo, Université Sorbonne Paris
Nord and the Marionnet contributors. Like this port, they are distributed under the GNU
General Public License, version 2 or later (see `../LICENSE` and `../NOTICE`).

They are carried here so that one package installs a working host, without the original
Marionnet's own installation. The differential suite validates `marionnet-rs` against exactly
these versions. To update them, copy the new versions, run the whole suite (L1, L2, L3 on the
three backends), and update the digests below.

| File | Role | SHA-256 |
|---|---|---|
| `gates/marionnet-sudoers.sh` | writes, checks and removes the sudoers rules that let a user (or a `%group`) run the gates below without a password | `179d2aaaeae5bd578e01a5cd860e6a41c1b59f17f9e6acc3e7a090de1b343e52` |
| `gates/marionnet-tap.sh` | the only privileged entry point for the guests' taps | `4c7c1f88479a142d95d58f90b1e1943dcc82e5858e4f88a31db7decb3aa46be2` |
| `gates/marionnet-tun-device.sh` | creates `/dev/net/tun` where it is missing (containers) | `caeaf8cbf3f857c3a99b7d1b1d17a1b6630a2ad20bbda729c8c2dd51cade3481` |
| `gates/marionnet-natbridge.sh` | the bridge of a "NAT bridge" component: it makes it, gives it the way out, and removes it | `ebcc2104e791e421957c9bdba5578e2696b36007c739bcf95f942e50ade2c8b3` |
| `gates/marionnet-dnsmasq.sh` | the DHCP service of a NAT bridge | `3c7b93ded5ca8930bab025e9a1319d83afb7ce76cb051c871ae14141e5242f53` |
| `gates/marionnet-ipv6.sh` | the IPv6 side of a NAT bridge | `b5a645bbc39614de4d55f5fe672e8c3a8260675a9c532eafc70972a2e6d28dd2` |
| `gates/marionnet-lanbridge.sh` | the bridge of a "LAN bridge" component, to the host's own network card (opt-in) | `9aabe52b730d49e2910210dba6529f4a467357493f1f931f6deefbe25bdaf21a` |
| `gates/bashbricks.sh` | the Bash library (by the same author) that the gates of the two bridges read, from the same folder; not a command | `c363fc768d452cbb16a9e6f9b540fa1e07fd113ec120ffd0ee614db462d2fa8d` |
| `marionnet-install.sh` | the image installer behind `marionnet images` (built into the executable) | `4ea816856688b60dde790e52f0bceb2408e42b20051d290f3913b36357e4d4b9` |

The gates are installed root-owned next to `marionnet` (`scripts/install.sh`, the packages).
Nothing is granted at installation: `sudo marionnet-sudoers.sh install <user or %group>`
grants the taps; adding `--enable-natbridge` (NAT bridge; it needs `jq`, `iptables` and
`dnsmasq`) or `--enable-lanbridge` (the host's
network card) grants the others. `sudo marionnet-sudoers.sh uninstall <user>` removes them.
