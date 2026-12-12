# Compatibility with the original Marionnet

marionnet-rs is a rewrite of [Marionnet](https://www.marionnet.org/) (OCaml). Until its first
release, the rule was that every part of it reproduces the original exactly, quirks included,
against expected results recorded from the original only. Now that the port works, the rule is
narrower and explicit: a **contract**, which the CI checks against the real original on every
pull request and every push to `main`. Outside the contract the port may differ, but every
difference is declared, so none happens by accident.

## The contract: never broken

| Area | What is guaranteed | Cases of the suite |
|---|---|---|
| Project files | A project saved by marionnet-rs opens identically in the original, and the reverse. The formats of Marionnet 1.x (v1, v2) are read | L1-16, L1-19, L1-20 (15 projects × 2 directions × 3 hops), L1-23 |
| Control channel | The same 44 verbs with the same replies and error texts, so that scripts and course labs written for the original work unchanged. New verbs are added without changing the others | L1-01 … L1-22 |
| Labs | The guests see the same network: reachability, routing, VLANs, STP, NAT, cable defects, IPv6 give the same results | L3-01 … L3-18 |
| Privileged helpers | The original helper scripts (carried unmodified in `host/`) are called with the arguments they accept | L2-14, L2-15, L2-21 |

A difference in one of these cases fails the CI, and it cannot be declared away: the suite
refuses a declared divergence on a contract case.

## Outside the contract: free, when declared

The rest of the suite (L2 apart from the cases above) observes how the work is done rather than
its result: which programs are spawned and with which arguments, how long a stop takes, how a
corner case of the original is reproduced. There the port may improve on the original:

- exact process command lines (for example the original gives `vde_switch` world-writable
  sockets with `-mod 777`);
- waits and timings imitated from the original (a stop artificially lasting 2.5 s);
- bugs of the original, for example `save-as` into a missing directory answering "saved"
  without writing anything, or a cable's minimum/maximum delay applied as min ± max;
- features the original does not have, such as importing Kathará labs.

Each such difference is an entry of
[`crates/oracle-harness/divergences.toml`](crates/oracle-harness/divergences.toml): the case,
the observation, the reason, and optionally the parts of the observation that may differ. The
suite then reports the case as `DIVERGED` (listed in the report, not failing). An undeclared
difference fails as before. The original itself is never excused by a declared divergence: it
plays every case against its own expected results, which is what proves them stable. In the
CI, where each job runs on whatever CPU GitHub assigns, a few of those results turn out to
record the original's timings on the host where they were taken (a half-second window,
Q-22; a stop answered 1.5 s late, Q-27): when the original differs from its own goldens
there, the run shows a warning naming the cases, rather than failing. What blocks is what the
port and the GUI do against those goldens, and the interoperability cases, which run the
original live.

Features the original lacks are tested by **native** cases, whose expected results are
recorded from the port (`mrn-suite record --backend rust --native`) and kept apart, in
`crates/oracle-harness/golden-native/`, each with a note saying who recorded it.

## Which original

The reference is the original at commit `a13af26` (`git.launchpad.net/marionnet`, version
1.0.485). It is built by [`oracle/setup-native.sh`](oracle/setup-native.sh), in the CI as
on a developer's machine. A weekly CI run also plays the contract cases against the original's
latest commit, so that a change on its side is seen; moving the reference is a deliberate
commit.

## Divergences declared so far

None: the port still matches the original in every case of the suite.
