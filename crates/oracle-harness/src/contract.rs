// The compatibility contract: which cases must match the original Marionnet exactly, which
// may differ when the difference is declared, and the declared differences themselves.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// COMPATIBILITY.md says it in prose; this module is what the suite enforces:
//
//  - a CONTRACT case (project files both ways, the control channel, what the guests see,
//    the calls to the privileged helpers) must reproduce its goldens exactly, on every
//    backend: a difference is a FAIL, and declaring one is refused, but for the few
//    observations named in WAIVABLE;
//  - a BEHAVIOUR case (the exact processes spawned, timings, the original's bugs) may differ
//    from its goldens when `divergences.toml` declares the difference: the outcome is then
//    DIVERGED, reported but not failing. Undeclared differences still FAIL;
//  - a NATIVE case tests what the original cannot do: its goldens are recorded from the
//    port (`mrn-suite record --backend rust --native`) into `golden-native/`.
//
// The oracle backend is never excused: it plays every non-native case against its own
// goldens, which is what proves them stable.

use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Class {
    Contract,
    Behaviour,
}

/// The class of a case, from the table of COMPATIBILITY.md.
pub fn class_of(id: &str) -> Class {
    // L1: the project format and the control channel (verbs, replies, error texts), and the
    // interoperability cases that hand projects from one implementation to the other.
    // L3: the verdicts of real guests (reachability, routing, VLANs, NAT, defects...).
    // L2-14, L2-15, L2-21: the calls to the original privileged helpers (host/), whose
    // interface the port must keep. The rest of L2 observes which programs are spawned and
    // how: an implementation detail the port may improve.
    // K1: Kathará's lab reader, which the import must reproduce exactly; K2: the import
    // against Kathará's model, and its projects open identical in the original.
    if id.starts_with("L1-")
        || id.starts_with("L3-")
        || id.starts_with("K1-")
        || id.starts_with("K2-")
        || id.starts_with("K3-")
        || id.starts_with("K4-")
    {
        return Class::Contract;
    }
    match id {
        "L2-14" | "L2-15" | "L2-21" => Class::Contract,
        _ => Class::Behaviour,
    }
}

/// Cases of features the original does not have: their goldens come from the port.
pub const NATIVE_CASES: &[&str] = &[];

pub fn is_native(id: &str) -> bool {
    NATIVE_CASES.contains(&id)
}

/// Control verbs the port adds to the original's 44. The contract keeps the original's
/// vocabulary unchanged and lets new verbs be added: where a reply lists every verb (`help`,
/// the `unknown_command` detail), these are taken out before the comparison, so the original's
/// part of the list must still be identical.
pub const EXTENSION_VERBS: &[&str] = &["import-kathara"];

/// Take the extension verbs out of a control reply (see [`EXTENSION_VERBS`]).
pub fn strip_extension_verbs(reply: &mut Value) {
    if let Some(cmds) = reply.get_mut("commands").and_then(Value::as_array_mut) {
        let before = cmds.len();
        cmds.retain(|c| {
            !c.get("verb")
                .and_then(Value::as_str)
                .is_some_and(|v| EXTENSION_VERBS.contains(&v))
        });
        let removed = (before - cmds.len()) as i64;
        if let Some(n) = reply.get("count").and_then(Value::as_i64) {
            reply["count"] = Value::from(n - removed);
        }
    }
    if let Some(d) = reply.get("detail").and_then(Value::as_str) {
        if let Some(i) = d.find("known commands: ") {
            let (head, list) = d.split_at(i + "known commands: ".len());
            let kept: Vec<&str> = list
                .split(", ")
                .filter(|v| !EXTENSION_VERBS.contains(v))
                .collect();
            reply["detail"] = Value::from(format!("{head}{}", kept.join(", ")));
        }
    }
}

/// One declared difference from the original.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Divergence {
    /// D-01, D-02...
    pub id: String,
    /// The case it concerns: a Behaviour case, or one of [`WAIVABLE`].
    pub case: String,
    /// The golden it concerns (its file name without `.json`), or "*" for any of the case.
    pub observation: String,
    /// Why the port differs, in a sentence a reviewer can judge.
    pub reason: String,
    /// The original's quirk behind it, if any (Q-xx).
    #[serde(default)]
    pub quirk: Option<String>,
    /// JSON pointers ignored in the comparison. Empty: the observation may differ entirely.
    #[serde(default)]
    pub ignore: Vec<String>,
    /// Backends it applies to (default: rust and gui; never the oracle).
    #[serde(default = "default_backends")]
    pub backends: Vec<String>,
}

fn default_backends() -> Vec<String> {
    vec!["rust".into(), "gui".into()]
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    divergence: Vec<Divergence>,
}

/// Parse and validate a divergences file.
pub fn parse(text: &str) -> Result<Vec<Divergence>, String> {
    let f: File = toml::from_str(text).map_err(|e| format!("divergences.toml: {e}"))?;
    let mut seen = std::collections::BTreeSet::new();
    for d in &f.divergence {
        if !seen.insert(d.id.clone()) {
            return Err(format!("divergences.toml: {} is declared twice", d.id));
        }
        if class_of(&d.case) == Class::Contract && !waivable(&d.case, &d.observation) {
            return Err(format!(
                "divergences.toml: {} concerns {}, a contract case: the contract cannot be \
                 waived (COMPATIBILITY.md)",
                d.id, d.case
            ));
        }
        if d.backends.iter().any(|b| b == "oracle") {
            return Err(format!(
                "divergences.toml: {} names the oracle backend, which is never excused",
                d.id
            ));
        }
        if d.reason.trim().is_empty() {
            return Err(format!("divergences.toml: {} gives no reason", d.id));
        }
        for p in &d.ignore {
            if !p.starts_with('/') {
                return Err(format!(
                    "divergences.toml: {}: `{p}` is not a JSON pointer (it starts with /)",
                    d.id
                ));
            }
        }
    }
    Ok(f.divergence)
}

/// The observations of a contract case that may still be declared different:
///  - in the live Kathará cases (K3, K4), what the routing daemons of the guest image decide (the
///    converged routes, the reachability), as opposed to what the import decides (the state
///    after boot);
///  - in L3-12, the interface with an IPv6 address only, which a guest image of the original
///    leaves down (quirk Q-19);
///  - in L3-17, what is left of the machines when Marionnet is killed (quirk Q-18).
pub const WAIVABLE: &[(&str, &str)] = &[
    ("K3-", "converged"),
    ("K3-", "reachability"),
    ("K4-", "converged"),
    ("K4-", "reachability"),
    ("L3-12", "ipv6-only"),
    ("L3-17", "grandchildren"),
];

pub fn waivable(case: &str, observation: &str) -> bool {
    WAIVABLE
        .iter()
        .any(|(cases, o)| case.starts_with(cases) && observation == *o)
}

/// The declared divergence of `case` for `observation` on `backend`, if any.
pub fn declared(case: &str, observation: &str, backend: &str) -> Option<&'static Divergence> {
    divergences().iter().find(|d| {
        d.case == case
            && (d.observation == observation || d.observation == "*")
            && d.backends.iter().any(|b| b == backend)
    })
}

pub fn divergences_path() -> PathBuf {
    std::env::var("MRN_DIVERGENCES")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::env::harness_dir().join("divergences.toml"))
}

/// The declared divergences, loaded once. A malformed file is fatal: a typo must not turn a
/// declared difference into an undeclared one, nor the reverse.
pub fn divergences() -> &'static [Divergence] {
    static D: OnceLock<Vec<Divergence>> = OnceLock::new();
    D.get_or_init(|| {
        let p = divergences_path();
        match std::fs::read_to_string(&p) {
            Ok(t) => parse(&t).unwrap_or_else(|e| {
                eprintln!("mrn-suite: {e}");
                std::process::exit(2)
            }),
            Err(_) => vec![],
        }
    })
}

fn remove_pointer(v: &mut Value, pointer: &str) {
    let Some((parent, last)) = pointer.rsplit_once('/') else {
        return;
    };
    let last = last.replace("~1", "/").replace("~0", "~");
    let target = if parent.is_empty() {
        Some(v)
    } else {
        v.pointer_mut(parent)
    };
    match target {
        Some(Value::Object(m)) => {
            m.remove(&last);
        }
        Some(Value::Array(a)) => {
            if let Ok(i) = last.parse::<usize>() {
                if i < a.len() {
                    a[i] = Value::Null;
                }
            }
        }
        _ => {}
    }
}

/// Does a declared divergence excuse this mismatch? Returns its id.
pub fn excuse<'a>(
    divs: &'a [Divergence],
    backend: &str,
    case: &str,
    observation: &str,
    want: &Value,
    got: &Value,
) -> Option<&'a str> {
    if class_of(case) == Class::Contract && !waivable(case, observation) {
        return None;
    }
    divs.iter()
        .filter(|d| d.case == case)
        .filter(|d| d.observation == "*" || d.observation == observation)
        .filter(|d| d.backends.iter().any(|b| b == backend))
        .find(|d| {
            if d.ignore.is_empty() {
                return true;
            }
            let (mut w, mut g) = (want.clone(), got.clone());
            for p in &d.ignore {
                remove_pointer(&mut w, p);
                remove_pointer(&mut g, p);
            }
            w == g
        })
        .map(|d| d.id.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_contract_table() {
        assert_eq!(class_of("L1-16"), Class::Contract);
        assert_eq!(class_of("L3-07"), Class::Contract);
        assert_eq!(class_of("L2-14"), Class::Contract);
        assert_eq!(class_of("L2-21"), Class::Contract);
        assert_eq!(class_of("K1-03"), Class::Contract);
        assert_eq!(class_of("L2-01"), Class::Behaviour);
        assert_eq!(class_of("L2-11"), Class::Behaviour);
    }

    #[test]
    fn a_contract_case_cannot_be_waived() {
        let e = parse(
            r#"[[divergence]]
id = "D-01"
case = "L1-09"
observation = "*"
reason = "nope""#,
        )
        .unwrap_err();
        assert!(e.contains("contract case"), "{e}");
    }

    /// One observation of L3-12 and one of L3-17 can be declared, the rest of L3 cannot.
    #[test]
    fn what_can_be_waived_is_an_observation_not_a_case() {
        let entry = |case: &str, observation: &str| {
            parse(&format!(
                "[[divergence]]\nid = \"D-01\"\ncase = \"{case}\"\n\
                 observation = \"{observation}\"\nreason = \"r\""
            ))
        };
        for (case, observation) in [
            ("L3-12", "verdicts"),
            ("L3-12", "*"),
            ("L3-17", "verdicts"),
            ("L3-01", "ipv6-only"),
            ("K3-12", "boot"),
        ] {
            assert!(entry(case, observation).is_err(), "{case} {observation}");
        }
        assert!(entry("K4-02", "reachability").is_ok());
        assert!(entry("L3-17", "grandchildren").is_ok());
        let divs = entry("L3-12", "ipv6-only").unwrap();
        let (down, up) = (json!({"up": false}), json!({"up": true}));
        let excused = |backend, observation| {
            excuse(&divs, backend, "L3-12", observation, &down, &up).is_some()
        };
        assert!(excused("rust", "ipv6-only") && excused("gui", "ipv6-only"));
        assert!(!excused("oracle", "ipv6-only") && !excused("rust", "verdicts"));
    }

    #[test]
    fn the_oracle_is_never_excused_and_ids_are_unique() {
        let base = |extra: &str| {
            format!(
                "[[divergence]]\nid = \"D-01\"\ncase = \"L2-01\"\nobservation = \"argv\"\n\
                 reason = \"r\"\n{extra}"
            )
        };
        assert!(parse(&base("backends = [\"oracle\"]")).is_err());
        let twice = format!("{}\n{}", base(""), base(""));
        assert!(parse(&twice).unwrap_err().contains("twice"));
        assert!(parse(&base("ignore = [\"argv\"]")).is_err());
        assert!(parse(&base("bogus = 1")).is_err());
    }

    #[test]
    fn excuses_follow_case_observation_backend_and_masks() {
        let divs = parse(
            r#"[[divergence]]
id = "D-01"
case = "L2-01"
observation = "start"
reason = "sockets are not world-writable"
quirk = "Q-07"
ignore = ["/argv/4"]"#,
        )
        .unwrap();
        let want = json!({"argv": ["vde_switch", "-n", "5", "-mod", "777"]});
        let mut got = want.clone();
        got["argv"][4] = json!("770");
        assert_eq!(
            excuse(&divs, "rust", "L2-01", "start", &want, &got),
            Some("D-01")
        );
        // not for the oracle, another observation, another case
        assert_eq!(excuse(&divs, "oracle", "L2-01", "start", &want, &got), None);
        assert_eq!(excuse(&divs, "rust", "L2-01", "stop", &want, &got), None);
        assert_eq!(excuse(&divs, "rust", "L2-02", "start", &want, &got), None);
        // a difference outside the mask is not excused
        got["argv"][1] = json!("-x");
        assert_eq!(excuse(&divs, "rust", "L2-01", "start", &want, &got), None);
    }
}
