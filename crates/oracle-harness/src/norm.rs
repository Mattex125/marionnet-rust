// The deterministic normalizer: what two runs (or two backends) may legitimately disagree on
// is renamed consistently before any comparison.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// Alpha-renaming, not erasure: the first MAC seen becomes MAC#1 everywhere, the second MAC#2,
// and so on. Two traces that use the same address in the same places normalize identically;
// two traces where one reuses an address the other does not, do NOT. This keeps the
// comparison sensitive to the *structure* of the random choices (which port got which
// address) while ignoring their values.
//
// Sources of non-determinism in the oracle:
// random MACs (02:04:06:… for guest ports, 42:42:… for eth42), temp names of the project
// working directory, of VDE sockets, swap and COW files, UML umids, tap names, pids,
// timestamps, exec nonces, the obsolete random field of ifconfig-counters.

use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

struct Rule {
    class: &'static str,
    re: Regex,
    /// Keep this capture group verbatim and rename the rest.
    keep_prefix: bool,
}

fn rules() -> &'static Vec<Rule> {
    static R: OnceLock<Vec<Rule>> = OnceLock::new();
    R.get_or_init(|| {
        let r = |class, pat: &str, keep_prefix| Rule { class, re: Regex::new(pat).unwrap(), keep_prefix };
        vec![
            r("SESSION", r"/tmp/mrn-harness/s[0-9]+-[0-9]+", false),
            r("PWD", r"marionnet-[0-9]+\.dir", false),
            // VDE socket names: "<prefix>-socket-<digits>" and "<prefix>-socket-mgmt-<digits>"
            r("SOCK", r"(socket-(?:mgmt-)?)[0-9]+\b", true),
            // mktemp-style suffixes of the oracle and of the bash library of its scripts
            r("TMPF", r"(\.marionnet-sparse-probe\.|bashbricks_[a-z_]+\.|\btmp\.)[A-Za-z0-9]+", true),
            r("SWAP", r"sparse-swap-[0-9A-Za-z]+", false),
            r("RC", r"\brc_config\.[0-9]+\b", false),
            r("COW", r"\b[0-9]+-[0-9]+-[0-9]+\.cow\b", false),
            // STP bridge ids: 8 bytes (priority + a random MAC of the vde_switch)
            r("BRID", r"(?i)\b(?:[0-9a-f]{2}:){7}[0-9a-f]{2}\b", false),
            r("MAC42", r"(?i)\b42:42(?::[0-9a-f]{2}){4}\b", false),
            r("MAC", r"(?i)\b(?:[0-9a-f]{2}:){5}[0-9a-f]{2}\b", false),
            r("IP6LL", r"(?i)\bfe80::[0-9a-f:]+\b", false),
            r("TAP", r"\bmtap[0-9]+-[0-9]+\b", false),
            // the X display of the session (one Xvfb per session)
            r("DISPLAY", r"(x11_display_number=')[0-9]+\.[0-9]+", true),
            // NAT bridges are named after the owner pid and an instance number
            r("BRIDGE", r"\bmnbr[0-9]+(?:-[0-9]+)?\b", false),
            // the NAT gate's state directory is named after the run user's uid, which differs
            // from host to host
            r("RUNUID", r"(/run/marionnet-natbridge/)[0-9]+", true),
            r("UMID", r"\buml-[0-9]+\b", false),
            r("NONCE", r"\bid=[0-9A-Za-z._-]+", false),
            r("BLINK", r"\.marionnet-blinker-server-socket-[A-Za-z0-9]+", false),
            r("TS", r"\b20[0-9]{2}-[0-9]{2}-[0-9]{2}[ T][0-9]{2}:[0-9]{2}(?::[0-9]{2})?(?:\.[0-9]+)?(?:Z|[+-][0-9]{2}:?[0-9]{2})?", false),
        ]
    })
}

/// JSON keys whose values are volatile by nature (replaced by "<KEY>").
const VOLATILE_KEYS: &[&str] = &[
    "pid",
    "ts",
    "ppid",
    "uptime",
    "epoch",
    "seconds",
    "elapsed",
    "date",
    "mtime",
    "started_at",
    "time",
    "waited",
];

#[derive(Default)]
pub struct Normalizer {
    /// Mask mode: every token of a class becomes `<CLASS>` (no numbering). Used to compute
    /// the order-independent SHAPE of a record before the real renaming.
    pub mask: bool,
    maps: HashMap<&'static str, HashMap<String, usize>>,
    /// Extra literal substitutions applied first (e.g. a session's work dir → "<WORK>").
    pub literals: Vec<(String, String)>,
}

impl Normalizer {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_literal(mut self, from: impl Into<String>, to: impl Into<String>) -> Self {
        let f = from.into();
        if !f.is_empty() {
            self.literals.push((f, to.into()));
        }
        self.literals.sort_by_key(|l| std::cmp::Reverse(l.0.len()));
        self
    }

    pub fn masking() -> Self {
        Normalizer {
            mask: true,
            ..Default::default()
        }
    }

    fn token(&mut self, class: &'static str, value: &str) -> String {
        if self.mask {
            return format!("<{class}>");
        }
        let m = self.maps.entry(class).or_default();
        let n = m.len() + 1;
        let i = *m.entry(value.to_ascii_lowercase()).or_insert(n);
        format!("<{class}#{i}>")
    }

    pub fn string(&mut self, s: &str) -> String {
        let mut out = s.to_string();
        for (f, t) in &self.literals {
            out = out.replace(f.as_str(), t.as_str());
        }
        for rule in rules() {
            let mut res = String::with_capacity(out.len());
            let mut last = 0;
            for caps in rule.re.captures_iter(&out) {
                let m = caps.get(0).unwrap();
                res.push_str(&out[last..m.start()]);
                if rule.keep_prefix {
                    let p = caps.get(1).map(|c| c.as_str()).unwrap_or("");
                    res.push_str(p);
                    let rest = &m.as_str()[p.len()..];
                    res.push_str(&self.token(rule.class, rest));
                } else {
                    res.push_str(&self.token(rule.class, m.as_str()));
                }
                last = m.end();
            }
            res.push_str(&out[last..]);
            out = res;
        }
        out
    }

    pub fn json(&mut self, v: &Value) -> Value {
        match v {
            Value::String(s) => Value::String(self.string(s)),
            Value::Array(a) => Value::Array(a.iter().map(|x| self.json(x)).collect()),
            Value::Object(m) => {
                let mut o = serde_json::Map::new();
                for (k, x) in m {
                    if VOLATILE_KEYS.contains(&k.as_str()) && !x.is_object() && !x.is_array() {
                        o.insert(k.clone(), Value::String(format!("<{k}>")));
                    } else {
                        o.insert(k.clone(), self.json(x));
                    }
                }
                Value::Object(o)
            }
            other => other.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn alpha_renames_consistently() {
        let mut n = Normalizer::new();
        let a = n.string("eth0=daemon,02:04:06:aa:bb:cc,unix,/x/hublet-0-socket-1234/ctl eth42=tuntap,mtap77-1,42:42:01:02:03:04,172.23.0.254");
        let b = n.string("again 02:04:06:AA:BB:CC and 02:04:06:00:00:01 mtap77-1");
        assert_eq!(a, "eth0=daemon,<MAC#1>,unix,/x/hublet-0-socket-<SOCK#1>/ctl eth42=tuntap,<TAP#1>,<MAC42#1>,172.23.0.254");
        assert_eq!(b, "again <MAC#1> and <MAC#2> <TAP#1>");
    }
    #[test]
    fn volatile_keys() {
        let mut n = Normalizer::new();
        let v = serde_json::json!({"ok": true, "pid": 1234, "x": "uml-3"});
        assert_eq!(
            n.json(&v),
            serde_json::json!({"ok": true, "pid": "<pid>", "x": "<UMID#1>"})
        );
    }
    #[test]
    fn literals_first() {
        let mut n = Normalizer::new().with_literal("/tmp/mrn-harness/s1-2/work", "<WORK>");
        assert_eq!(n.string("/tmp/mrn-harness/s1-2/work/a.mar"), "<WORK>/a.mar");
    }
}
