What a case of L3 gives when its guests are containers (`mrn-suite --guests container`), where
that differs from the original's golden: only these files; every other verdict must be the
original's own. Written by hand, one by one.

- `L3-12/ipv6-only.json`: an interface that has only an IPv6 address comes up. On the original's
  wheezy image it stays down (quirk Q-19), but not in the port (divergence D-03).
- `L3-16/exam-documents.json`: the end-of-session report is among the documents, as with the
  original's recent images (trixie). Its wheezy image does not write one.
- `L3-17/grandchildren.json`: nothing is left behind by a Marionnet that was killed. The original
  leaves the UML kernels' own processes to `marionnet-cleanup` (quirk Q-18); the port does not,
  whatever the guests are (divergence D-04).
