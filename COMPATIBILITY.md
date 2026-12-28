# Compatibility with the original Marionnet

marionnet-rs is a rewrite of [Marionnet](https://www.marionnet.org/) (OCaml). Until its first
release, the rule was that every part of it reproduces the original exactly, quirks included,
against expected results recorded from the original only. Now that the port works, the rule is
narrower and explicit: a **contract**, which the CI checks against the real original every
night, on demand, and on every release, which is published only if the contract holds on the
released commit. Outside the contract the port may differ, but every
difference is declared, so none happens by accident.

## The contract: never broken

| Area | What is guaranteed | Cases of the suite |
|---|---|---|
| Project files | A project saved by marionnet-rs opens identically in the original, and the reverse; but the original drops the machines that have run as [containers](#machines-that-are-containers), whose saved disks it cannot read. The formats of Marionnet 1.x (v1, v2) are read | L1-16, L1-19, L1-20 (15 projects × 2 directions × 3 hops), L1-23 |
| Control channel | The same 44 verbs with the same replies and error texts, so that scripts and course labs written for the original work unchanged. New verbs (so far `import-kathara`) are added without changing the others: where a reply lists every verb (`help`, an unknown command), the original's part of the list is compared, byte for byte | L1-00 … L1-21, L1-24 … L1-30 |
| Labs | The guests see the same network: reachability, routing, VLANs, STP, NAT, cable defects give the same results, with IPv6 as with IPv4 (alone too: across routers, with RIPng and OSPFv3, and out through a NAT bridge). Their graphical programs are on the user's screen | L3-01 … L3-27 |
| Privileged helpers | The original helper scripts (carried unmodified in `host/`) are called with the arguments they accept | L2-14, L2-15, L2-21 |
| Kathará labs | A lab is read exactly as Kathará 3.9.0 reads it (devices, interfaces, options, collision domains, boot order, warnings, or the same error). The import refuses what Kathará refuses and what no Marionnet guest can run; otherwise every device becomes a machine, every interface lands on the segment of its collision domain, and the report names everything not translated. The imported project opens identically in the original (before it runs on containers), and once started its devices are in the state Kathará's are in; what their routing daemons then decide (routes, reachability) is compared too, and may differ only where declared below | K1-01 … K1-03, K2-01 … K2-04, K3-01 … K3-18, K4-01 … K4-14 |

A difference in one of these cases fails the CI, and it cannot be declared away: the suite
refuses a declared divergence on a contract case, but for single observations named one by one in
its code (`WAIVABLE`, in `crates/oracle-harness/src/contract.rs`): what the routing daemons of a
Kathará lab decide, an interface that has only an IPv6 address, and what stays of the machines
of a Marionnet that was killed ([below](#divergences-declared-so-far)).

These cases, and those of the next section, are played on Ubuntu 24.04, beside the original; and
once more in Debian 13, Ubuntu 26.04 and Arch, against the same expected results, on the port that
the package installs there and with the programs that each has: its VDE, its Graphviz, its `sudo`,
its GTK.

## Outside the contract: free, when declared

The rest of the suite (L2 apart from the cases above) observes how the work is done rather than
its result: which programs are spawned and with which arguments, how long a stop takes, how a
corner case of the original is reproduced. There the port may improve on the original:

- exact process command lines (for example the original gives `vde_switch` world-writable
  sockets with `-mod 777`);
- waits and timings: some are imitated from the original (the stop of a guest artificially lasts
  2.5 s), others are not (a fifth of a second for each process that ends, two seconds for each
  Quagga terminal of a router that starts). A guest that does not shut down is ended after 75 s in
  both; in the original a power off asked meanwhile waits for that end, here it acts at once, and
  after 20 s the port says what is happening;
- bugs of the original, for example a cable's minimum/maximum delay applied as min ± max; a
  component that does not start when one of its defects is written `5%` or `0,5`, which the table
  takes, or, a switch, when it has 9 ports, or 11, 13, 15; a NAT bridge that, once a script has
  given it a network that is none, refuses every right one; a cable that loses its defects when it
  is renamed; a machine that a script cannot add, because its image suggests more memory than a
  machine can have (here it gets the most, 1024 MiB); a guest whose clock stays at UTC where the
  computer has its time zone in `/etc/localtime` only, as on the newest distributions; a machine
  that ends as soon as it starts where the folder of its memory (`/dev/shm`) is mounted `noexec`,
  one that stops halfway through its boot where the terminal chosen for its console does not open
  (it is not installed, or does not take the options written for it: here it goes on without), and
  one that never starts again once it was started on half an image, which was still being installed
  (its disk is made for that half: here it does not start before the image is whole); a project
  whose file could not be read, which still takes components, that can then be neither started nor
  saved; on a busy computer, a hub or a switch with two ports that never hear each other
  (`vde_switch` mistakes one program for another when several plug in at the same time, as the
  cables inside a hub do in the original: here each one waits until the switch has done with the one
  before);
- a project that cannot be saved (a full disk, a folder that is not there): the original answers
  "saved" all the same. The port says that it is not saved, and why, and the file stays what it
  was. What is not a file (a pipe, a device) is neither opened nor written. A project called
  `tmp.mar`, which the original saves empty, is saved like any other;
- the last disk of a machine, which is saved and started again, is the one made last. The original
  compares dates, and after a clock that went back it takes an older one;
- the work of a session that ended abruptly: the original says that there is some, and offers the
  project as it was last saved, with the disks of its machines. The port writes the project in its
  working folder two seconds after each change, and recovers that. Ctrl+C is the window's close
  button, which asks, in both; here so are a terminal that is closed, which ends the original at
  once, and `kill`, which the original ignores;
- projects that name files outside their own folder (a startup script or a disk state called
  `../x` or `/home/…`) are refused at opening, where the original would read, write or delete
  those files;
- a project whose file has a name that is not UTF-8, with the accents as an old system wrote them (it
  comes out of some archives): the original opens it, the port does not, and the file that a script
  asks for with such a name gets another one. Rename it first: accents as every system writes them
  today are letters like the others;
- a cable whose program ends as soon as it is started (a vde2 that is broken or half installed):
  the original starts it again every two seconds, for ever, with a notice each time. The port
  tries three times, then says that the cable carries nothing;
- the graphical programs of the guests: the original lets whoever can reach the computer's port
  6000 use the user's screen, and writes the key to it in the guests and in the project. The port
  lets in the guests of its user only, listens to nobody else, and keeps the key. The windows of a
  machine that is powered off go away with it;
- what the original leaves unsaid: a project opened where no guest image is installed loses its
  machines and routers in both, and the port says so, in the window with a dialog, since saving
  the project then would lose them for good. A project whose tables cannot be read opens without
  them in both: the port says which, and does not save over the file by itself, as *Start All*
  does. A machine whose saved disk cannot be copied whole, for want of space, starts in the
  original on what there is of it, with a warning; here it does not start, and says why. When the
  kernel of a machine ends at once, the original says that it "died unexpectedly", and so does the
  port, with the reason where it is in the computer: a processor that it does not run on, a C
  library that is not installed, a file that is not executable. A disk that was made on an image
  with another date, or another length, is refused by the kernel: the port does not start the
  machine, and says how it can start. A NAT
  bridge asked for IPv6 on a computer that has none starts with IPv4 only in both, and the port
  says that too. An IPv6 address that the tables take and a guest does not (`2001:db8:1:10/64`,
  a `::` forgotten) leaves its card without one in both: the port says it, on the card and when
  the machine starts;
- the window, which is another one, its keys included. The original's, which it does not show, open
  the dialog of a component (`Ctrl+M` a machine, `Ctrl+S` a switch, `Ctrl+H` a hub...) or close the
  project (`Ctrl+W`). Here each is written beside what it adds, adds it at once, and most of the
  letters are others: `Ctrl+H` is a machine (a host), `Ctrl+W` a switch, `Ctrl+U` a hub, `Ctrl+C` a
  cable of the right kind; `Ctrl+S` saves, and the project is closed with `Ctrl+Shift+W`;
- features the original does not have. The Kathará import is one, but it is not free: its
  reference is Kathará itself (below), and its projects are bound by the contract like any
  other.

A difference that a case of the suite sees is also an entry of
[`crates/oracle-harness/divergences.toml`](crates/oracle-harness/divergences.toml): the case,
the observation, the reason, and optionally the parts of the observation that may differ. The
suite then reports the case as `DIVERGED` (listed in the report, not failing). An undeclared
difference fails as before. The entries are [few](#divergences-declared-so-far): most of the list
above is what no case compares with the original, and is declared here only. The original itself is
never excused by a declared divergence: it
plays every case against its own expected results, which is what proves them stable. In the CI,
where each job runs on whatever CPU GitHub assigns, a few of those results turn out to record
the original's timings on the host where they were taken (a half-second window; a stop answered
1.5 s late): when the original differs from its own goldens there, the run shows a warning
naming the cases, rather than failing. What blocks is what the port and the GUI do against those
goldens, and the interoperability cases, which run the original live. One tolerance for the
original's own behaviour under load, never for the port's: when its GTK thread is slow to
answer, or it leaves a request without a reply while its process runs on (a lock its garbage
collector takes twice; seen four times in all the runs so far), the case is played once more,
from the start. And a reply that the original sends twice is read once: it copies itself at each
connection to the port it keeps for the X clients of its guests, another original that starts
tries that port, and the copy, as it ends, writes again what it found on its way out (seen
twice). The case says so in its result.

A feature the original lacks, with no other reference either, would be tested by a **native**
case, whose expected results are recorded from the port (`mrn-suite record --backend rust
--native`) and kept apart, in `crates/oracle-harness/golden-native/`, each with a note saying
who recorded it. There is none so far: the Kathará import, the one such feature, is measured
against Kathará itself (below).

## Kathará

The K cases compare with [Kathará](https://www.kathara.org/) itself, live, never with results
recorded from the port: `kathara==3.9.0` and the official labs (Kathara-Labs) at the commit
pinned in [`crates/oracle-harness/kathara.lock`](crates/oracle-harness/kathara.lock), fetched
by [`ci/fetch-kathara.sh`](ci/fetch-kathara.sh) and kept out of this repository (they are
GPL-3.0). The Docker images the live labs use and Kathará's network plugin are pinned there
too, by digest ([`ci/pin-kathara.sh`](ci/pin-kathara.sh)): an update on Docker Hub cannot
move the reference.

- **K1**, the reader: Kathará's own parsers and `marionnet_core::kathara` must give the same
  canonical JSON for the official labs, about 150 hand-made edge cases, and 2000 fuzzed labs
  per run.
- **K2**, the import, without starting anything: from Kathará's model of each lab, the case
  decides whether the import must refuse it and otherwise what the project must hold
  (machines, segments, cable polarity, MACs, memory, distribution, a startup script that is
  valid bash and carries exactly the device's files, a report naming every option left out);
  the project then survives open, save, open unchanged, and the original opens it with the
  same model and the same startup scripts.
- **K3** and **K4**, live: each lab is started in Kathará (Docker) and, imported, in
  marionnet-rs; on every device the same probe compares the state after boot (addresses,
  interfaces up or down, MTU, the routes no daemon made, the sysctls, `/etc/hosts`, the
  commands the startup scripts ran, the files of the device's folder and of `shared/`, the
  daemons running), then, once routing has converged in both, all the routes, the IPv6 addresses
  that routers announced meanwhile, and the reachability matrix (a ping from every device to
  every address). Marionnet's management interface (`eth42`) and route metrics are not compared.
  Kathará starts each lab twice: its state after boot must be the same both times, and of what
  routing settles on only what both starts agree on is the reference. K3 holds the labs whose devices
  run `kathara/quagga`, which become guignol guests and run on any host; K4 those with Debian
  devices, which become trixie guests and need a CPU without AMX.

Kathará's images and Marionnet's differ, and the import bridges what it can. Guignol has no
systemd, so `systemctl` and `service` in a lab's scripts are answered by a small script of the
import, which starts Quagga's daemons as Debian does (those marked in `/etc/quagga/daemons`).
One difference stays, and the K cases would show it if it changed a lab's routes: guignol's
Quagga honours `ospf cost` written without `ip`, Debian 12's ignores it (and keeps the cost
10), so OSPF metrics differ in labs that write it so.

## Machines that are containers

On an ARM computer there is no User-Mode Linux: every machine is a container (Podman, without
any privilege) with one of Kathará's images; on a PC it can be. The contract does not change,
and the same suite holds it, on ARM and on x86-64 runners, with `--guests container`:

- **L3**: the same cases, a container in the place of each guest, against what was recorded from
  the original with its own guests. Three verdicts are better than the original's (the
  end-of-session report is written; and, as in the port with every guest, an interface with only
  an IPv6 address comes up, and nothing is left behind by a Marionnet that was killed): each has
  its own expected result, with the reason, in
  [`crates/oracle-harness/golden-containers/`](crates/oracle-harness/golden-containers/README.md).
- **K3** and **K4**: every device runs the very image it runs in Kathará, so nothing is bridged
  and no difference is declared, not even the ones below; the lab of IP-in-IP tunnels, which
  the User-Mode Linux guests cannot run, is played too.
- **C** (C-01 … C-13), what has no reference elsewhere: a machine takes no privilege on the
  computer; the tools of a networking course work in it, and the switches of Kathará's P4 and
  SDN labs, with their controller, on the images of those labs; the computer's own protections
  (AppArmor) do not reach its programs; its disk, its terminals and its end are a machine's;
  nothing that it leaves in its shared folder or in its saved disk leads to other files of the
  computer; on a PC, it shares a network and a project with the original's guests; on a very slow
  computer it starts all the same, and with a name longer than a computer can have too; when
  Podman does not create it, its reason is told.

What differs from a User-Mode Linux guest is in the
[user guide](USER-GUIDE.md#machines-that-are-containers).

## Which original

The reference is the original at commit `a13af26` (`git.launchpad.net/marionnet`, version
1.0.485). It is built by [`oracle/setup-native.sh`](oracle/setup-native.sh), in the CI as
on a developer's machine. When the original moves, a weekly CI run plays L1, L2 and L3 on its
latest commit, against the same expected results, so that a change on its side is seen; moving the
reference is a deliberate commit.

## Divergences declared so far

Against the original, two. The port matches it in every other case of the suite; what it does
otherwise on purpose, where the original loses a project or leaves its folder, is in the list
[above](#outside-the-contract-free-when-declared).

| Id | Case | What differs |
|---|---|---|
| D-03 | L3-12 (`ipv6-only`) | An interface that has an IPv6 address and no IPv4 one. The startup script inside the original's Debian wheezy image (2014) gives it the address and leaves it down, so the machine is cut off; the port turns it up. The original's newer images do so by themselves |
| D-04 | L3-17 (`grandchildren`) | A Marionnet that is killed, or whose user's session ends while it is open. Its kernels die with it, but the original leaves what they had started: the terminals, and the processes of the guests, some of which then keep a processor busy until somebody ends them. In the port nothing is left |

Against Kathará, in the live cases, where the routing daemons of guignol (Quagga 0.99) decide
differently from those of `kathara/quagga` (Debian 12, Quagga 1.2.4). The state after boot,
which the import decides, is never waived. Once routing has settled, the destinations of every
table and the ping matrix are compared as they are; another next hop towards a destination
both have is accepted when every ping answers alike (two equal paths, chosen by whichever
update arrived first, in Kathará too; or one next hop where Kathará installs all the equal
ones: Marionnet's UML kernels have no multipath routing, `ip route add … nexthop … nexthop`
answers "Invalid argument"). What Kathará gives differently on its two starts is
left out. Declared:

| Id | Case | What differs |
|---|---|---|
| D-01, D-02 | K3-12 (BGP multi-homed stub) | A router's best BGP path has a next hop reachable only through another BGP route: Debian's Quagga keeps it and installs nothing, guignol's falls back to the eBGP path, so two routers reach one more address in Marionnet |

Marionnet's UML kernels (6.12.95, both builds) lack some of what Kathará's containers get from
the host's kernel: multipath routing, IP-in-IP and GRE tunnels, VXLAN, policy routing
(`ip rule`). Multipath only changes which next hop carries the traffic (above); for the others,
the import's report names every device whose scripts use them, and those commands fail.

Three official labs are left out of the comparison. One builds its BGP sessions over IP-in-IP
tunnels, which the User-Mode Linux guests cannot create (containers play it). The other two are
the BGP transit labs that redistribute BGP into RIP. The "nondeterministic" one shows, by design,
a choice that changes from one start to the next. So does the "deterministic" one, in the end:
Kathará gives different routes on two starts, because RIP finds two exits at the same distance
and keeps the one it hears of first; two containers of the same image differ in the same way.
