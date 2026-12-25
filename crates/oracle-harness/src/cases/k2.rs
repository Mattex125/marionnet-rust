// Level K2 — Kathará labs imported as Marionnet projects, checked without starting anything.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// The reference is Kathará, never the port: every lab is read by Kathará's own parsers
// (kathara/dump_model.py, as in K1), and from that model alone the case decides
//  - whether the import must be refused (Kathará refuses the lab; a device has more than 8
//    interfaces; an image no Marionnet guest can stand for), and then the refusal must be
//    clear and change nothing;
//  - otherwise what the project must hold: one machine per device (renamed only when Marionnet
//    refuses its name), every interface on the segment of its collision domain and no other,
//    cables of the right polarity, the MACs asked for, the memory, the distribution of the
//    image, a startup script that is valid bash, sets the device's own hostname and carries
//    exactly the device's files; and a report naming everything that is not translated.
// Then the project survives open → save → open unchanged (K2-01, K2-02), and the original
// Marionnet opens it with the same model and the same startup scripts (K2-03: the imported
// project keeps the contract of COMPATIBILITY.md).
//
// K2-01: the hand-made labs of kathara/edge_cases.py (most of them refused by Kathará), and the
//        labs written here, one per rule of the translation;
// K2-02: every lab of Kathara-Labs at its pinned commit (MRN_KATHARA_LABS);
// K2-03: the projects of K2-02, opened by the original (needs it installed);
// K2-04: the lab in a .zip.

use super::common::{norm_snapshot, sh};
use super::k1;
use crate::session::{chown_tree, Backend, Session};
use crate::suite::{fail, skip, Case, Ctx, Fault, Level, Need, R};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The images the import refuses: what they need (P4 switches, OpenFlow controllers) no
/// Marionnet guest has.
const UNSUPPORTED_IMAGES: &[&str] = &[
    "kathara/bmv2",
    "kathara/p4",
    "kathara/sdn",
    "kathara/pox",
    "kathara/ryu",
];
/// The interfaces of a Marionnet machine.
const MAX_INTERFACES: usize = 8;
/// The meta-data the translation uses; every other one must be in the report.
const TRANSLATED_META: &[&str] = &[
    "envs",
    "exec_commands",
    "image",
    "ports",
    "sysctls",
    "ulimits",
    "volumes",
    "mem",
    "bridged",
    "ipv6",
];

/// One lab to import: its folder (readable by the harness), lab.conf-less or not.
struct Lab {
    dir: PathBuf,
    force_lab: bool,
}

fn list_line(l: &Lab) -> String {
    if l.force_lab {
        format!("{}\t--force-lab", l.dir.display())
    } else {
        l.dir.display().to_string()
    }
}

/// Why the import must refuse a lab Kathará gives `model` for, if it must.
fn must_refuse(model: &Value) -> Option<&'static str> {
    if model["ok"] != Value::Bool(true) {
        return Some("Kathará would refuse this lab too");
    }
    for d in model["devices"].as_array().into_iter().flatten() {
        let bridged = usize::from(d["meta"]["bridged"] == Value::Bool(true));
        let n = d["interfaces"].as_array().map_or(0, |a| a.len()) + bridged;
        if n > MAX_INTERFACES {
            return Some("interfaces: a Marionnet machine has at most 8");
        }
        let image = d["meta"]["image"].as_str().unwrap_or("kathara/base");
        if UNSUPPORTED_IMAGES.iter().any(|u| image.starts_with(u)) {
            return Some("which needs what no Marionnet guest has");
        }
    }
    None
}

/// `mem` of Kathará in MiB (a number, then b, k, m or g).
fn mem_mib(v: &str) -> Option<i64> {
    let v = v.trim().to_ascii_lowercase();
    let i = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
    let n: i64 = v[..i].parse().ok()?;
    let mul = match &v[i..] {
        "" | "b" => 1,
        "k" => 1 << 10,
        "m" => 1 << 20,
        "g" => 1 << 30,
        _ => return None,
    };
    Some((n * mul + (1 << 20) - 1) >> 20)
}

/// The word of the distribution an image stands for (DEFAULT_IMAGES of the import).
fn distribution_of(image: &str) -> Option<&'static str> {
    let image = image.split('@').next().unwrap_or(image);
    let image = image.rsplit_once(':').map_or(image, |(i, _)| i);
    match image {
        "kathara/base" | "kathara/frr" | "kathara/core" | "kathara/bind" | "kathara/apache" => {
            Some("trixie")
        }
        "kathara/quagga" => Some("guignol"),
        _ => None,
    }
}

fn fault_text(f: Fault) -> String {
    match f {
        Fault::Fail(m) | Fault::Skip(m) => m,
    }
}

fn valid_name(n: &str) -> bool {
    n.starts_with(|c: char| c.is_ascii_alphabetic())
        && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

struct Uf(HashMap<String, String>);

impl Uf {
    fn find(&mut self, x: &str) -> String {
        let p = self.0.get(x).cloned().unwrap_or_else(|| x.to_string());
        if p == x {
            self.0.insert(x.into(), x.into());
            return p;
        }
        let r = self.find(&p);
        self.0.insert(x.into(), r.clone());
        r
    }
    fn union(&mut self, a: &str, b: &str) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.0.insert(ra, rb);
        }
    }
}

/// Files by their paths: `MODE CONTENT IN BASE64`, or `-> TARGET` for a link.
type Files = BTreeMap<String, String>;

fn file_shown(mode: u32, content: &[u8]) -> String {
    use base64::Engine;
    let content = base64::engine::general_purpose::STANDARD.encode(content);
    format!("{:o} {content}", mode & 0o7777)
}

/// The files that a startup script carries.
fn payload_files(rc: &str) -> Result<Files, String> {
    let Some(at) = rc.find("<<'MRN_KATHARA_PAYLOAD'\n") else {
        return Ok(Files::new());
    };
    let body = &rc[at + "<<'MRN_KATHARA_PAYLOAD'\n".len()..];
    let end = body
        .find("\nMRN_KATHARA_PAYLOAD\n")
        .ok_or("the payload has no end marker")?;
    if body[..end].lines().any(|l| l.len() > 76) {
        return Err("a payload line is longer than 76 characters".into());
    }
    use base64::Engine;
    let tar_gz = base64::engine::general_purpose::STANDARD
        .decode(body[..end].lines().collect::<String>())
        .map_err(|e| e.to_string())?;
    let read = || -> std::io::Result<Files> {
        let mut out = Files::new();
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(&tar_gz[..]));
        for e in tar.entries()? {
            let mut e = e?;
            let name = e.path()?.to_string_lossy().to_string();
            let mode = e.header().mode()?;
            if let Some(target) = e.link_name()? {
                out.insert(name, format!("-> {}", target.display()));
            } else if e.header().entry_type().is_file() {
                let mut content = vec![];
                std::io::Read::read_to_end(&mut e, &mut content)?;
                out.insert(name, file_shown(mode, &content));
            } else if mode != 0o755 && !name.starts_with("shared") {
                out.insert(name, format!("a folder with the mode {mode:o}"));
            }
        }
        Ok(out)
    };
    read().map_err(|e| e.to_string())
}

/// `shared/` of a lab, which Kathará mounts as it is.
fn shared_files(lab: &Path) -> std::io::Result<Files> {
    use std::os::unix::fs::MetadataExt;
    let mut out = Files::new();
    let mut folders = vec![lab.join("shared")];
    while let Some(d) = folders.pop().filter(|d| d.is_dir()) {
        for e in std::fs::read_dir(d)? {
            let p = e?.path();
            let name = p.strip_prefix(lab).unwrap().to_string_lossy().to_string();
            let m = p.symlink_metadata()?;
            if m.is_symlink() {
                out.insert(name, format!("-> {}", p.read_link()?.display()));
            } else if m.is_dir() {
                folders.push(p);
            } else {
                out.insert(name, file_shown(m.mode(), &std::fs::read(&p)?));
            }
        }
    }
    Ok(out)
}

/// What is not the same in the two, shortly.
fn files_differ(got: &Files, want: &Files) -> Option<String> {
    let names: BTreeSet<&String> = got.keys().chain(want.keys()).collect();
    let shown = |f: Option<&String>| -> String {
        f.map_or("absent".into(), |t| t.chars().take(60).collect())
    };
    let differ: Vec<String> = names
        .into_iter()
        .filter(|n| got.get(*n) != want.get(*n))
        .map(|n| {
            format!(
                "{n}: {}, in Kathará {}",
                shown(got.get(n)),
                shown(want.get(n))
            )
        })
        .collect();
    (!differ.is_empty()).then(|| differ.into_iter().take(3).collect::<Vec<_>>().join("; "))
}

/// The project open in `s`, imported from `lab` (Kathará's `model`, the import's `report`),
/// against the rules of the translation. The problems found.
fn invariants(
    s: &Session,
    lab: &Path,
    model: &Value,
    report: &Value,
    scratch: &Path,
) -> Result<Vec<String>, Fault> {
    let mut bad = vec![];
    let can = s.ok("can")?;
    let kinds: BTreeMap<String, String> = can.json["components"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            (
                c["name"].as_str().unwrap_or("").to_string(),
                c["kind"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let renamed: HashMap<String, String> = report["renamed"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            (
                r["kathara"].as_str().unwrap_or("").to_string(),
                r["machine"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let items: Vec<&Value> = report["items"].as_array().into_iter().flatten().collect();
    let has_item = |device: Option<&str>, what: &str, levels: &[&str]| {
        items.iter().any(|i| {
            i["device"].as_str() == device
                && i["what"] == what
                && levels.contains(&i["level"].as_str().unwrap_or(""))
        })
    };
    let devices: Vec<&Value> = model["devices"].as_array().into_iter().flatten().collect();

    // one machine per device, renamed only when Marionnet refuses the name
    let machines: BTreeSet<&String> = kinds
        .iter()
        .filter(|(_, k)| *k == "machine")
        .map(|(n, _)| n)
        .collect();
    if machines.len() != devices.len() {
        bad.push(format!(
            "{} devices, {} machines",
            devices.len(),
            machines.len()
        ));
    }
    let mut machine_of = HashMap::new();
    for d in &devices {
        let name = d["name"].as_str().unwrap_or("");
        let m = match renamed.get(name) {
            Some(m) => {
                if valid_name(name) {
                    bad.push(format!(
                        "{name} renamed {m}, though Marionnet accepts its name"
                    ));
                }
                m.clone()
            }
            None => name.to_string(),
        };
        if !valid_name(&m) || kinds.get(&m).map(String::as_str) != Some("machine") {
            bad.push(format!("device {name}: no machine {m}"));
            continue;
        }
        machine_of.insert(name.to_string(), m);
    }
    if !bad.is_empty() {
        return Ok(bad);
    }

    // the segments: union of the cables' ends, a hub or a gateway being one point
    let mut uf = Uf(HashMap::new());
    let point = |node: &str, port: &str| -> String {
        if kinds.get(node).map(String::as_str) == Some("machine") {
            format!("{node}:{port}")
        } else {
            node.to_string()
        }
    };
    let mut plugged = BTreeSet::new();
    for (c, k) in &kinds {
        if k != "cable" {
            continue;
        }
        let f = s.ok(&format!("get {c}"))?.json["fields"].clone();
        let (ln, lp) = (
            f["leftnodename"].as_str().unwrap_or(""),
            f["leftreceptname"].as_str().unwrap_or(""),
        );
        let (rn, rp) = (
            f["rightnodename"].as_str().unwrap_or(""),
            f["rightreceptname"].as_str().unwrap_or(""),
        );
        let is_m = |n: &str| kinds.get(n).map(String::as_str) == Some("machine");
        let want_cross = is_m(ln) == is_m(rn);
        if (f["crossover"] == "true") != want_cross {
            bad.push(format!(
                "cable {c} ({ln}:{lp} – {rn}:{rp}) is {}: it should be {}",
                if want_cross { "straight" } else { "crossover" },
                if want_cross { "crossover" } else { "straight" }
            ));
        }
        for (n, p) in [(ln, lp), (rn, rp)] {
            if is_m(n) {
                plugged.insert(format!("{n}:{p}"));
            }
        }
        uf.union(&point(ln, lp), &point(rn, rp));
    }
    let mut segment_of_cd: BTreeMap<String, String> = BTreeMap::new();
    let mut cd_of_segment: BTreeMap<String, String> = BTreeMap::new();
    let mut gateway_segment = None;
    for (g, k) in &kinds {
        if k == "world_gateway" {
            gateway_segment = Some(uf.find(g));
        }
    }
    for d in &devices {
        let name = d["name"].as_str().unwrap_or("");
        let m = &machine_of[name];
        let ifaces = d["interfaces"].as_array().map_or(0, |a| a.len());
        let bridged = d["meta"]["bridged"] == Value::Bool(true);
        let fields = s.ok(&format!("get {m}"))?.json["fields"].clone();
        let ports: usize = fields["port_no"]
            .as_str()
            .and_then(|p| p.parse().ok())
            .unwrap_or(0);
        if ports < ifaces + usize::from(bridged) {
            bad.push(format!("{m}: {ports} ports for {ifaces} interfaces"));
        }
        for i in d["interfaces"].as_array().into_iter().flatten() {
            let p = format!("{m}:eth{}", i["num"]);
            let cd = i["cd"].as_str().unwrap_or("").to_string();
            if !plugged.contains(&p) {
                bad.push(format!("{p} (collision domain {cd}) is plugged nowhere"));
                continue;
            }
            let seg = uf.find(&p);
            match segment_of_cd.get(&cd) {
                Some(s0) if *s0 != seg => bad.push(format!(
                    "{p} is not on the segment of collision domain {cd}"
                )),
                Some(_) => {}
                None => {
                    if let Some(other) = cd_of_segment.get(&seg) {
                        bad.push(format!(
                            "collision domains {other} and {cd} share a segment"
                        ));
                    }
                    segment_of_cd.insert(cd.clone(), seg.clone());
                    cd_of_segment.insert(seg, cd);
                }
            }
        }
        if bridged {
            let p = format!("{m}:eth{ifaces}");
            if !plugged.contains(&p) || Some(uf.find(&p)) != gateway_segment {
                bad.push(format!("{p}, bridged, does not lead to a world gateway"));
            }
        }
        // the MACs Kathará was asked for
        let macs = s.ok(&format!("ifconfig {m}"))?;
        let mac_of = |port: &str| -> String {
            macs.json["rows"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|r| r["children"].as_array().into_iter().flatten())
                .find(|c| c["fields"]["Name"] == port)
                .and_then(|c| c["fields"]["MAC address"].as_str())
                .unwrap_or("")
                .to_string()
        };
        for i in d["interfaces"].as_array().into_iter().flatten() {
            if let Some(want) = i["mac"].as_str() {
                let port = format!("eth{}", i["num"]);
                let got = mac_of(&port);
                if !got.eq_ignore_ascii_case(want) {
                    bad.push(format!("{m}:{port}: MAC {got}, Kathará's is {want}"));
                }
            }
        }
        // memory, distribution
        let memory: i64 = fields["memory"]
            .as_str()
            .and_then(|x| x.parse().ok())
            .unwrap_or(0);
        if !(8..=1024).contains(&memory) {
            bad.push(format!("{m}: memory {memory}"));
        }
        if let Some(v) = d["meta"]["mem"].as_str() {
            if !has_item(Some(name), "mem", &["approximated", "unsupported"])
                && mem_mib(v) != Some(memory)
            {
                bad.push(format!(
                    "{m}: mem={v} but memory {memory}, and no word in the report"
                ));
            }
        }
        let image = d["meta"]["image"].as_str().unwrap_or("kathara/base");
        let distrib = fields["distrib"].as_str().unwrap_or("");
        let translated = has_item(Some(name), "image", &["translated"]);
        match distribution_of(image) {
            Some(w) if translated && !distrib.contains(w) => {
                bad.push(format!("{m}: {image} became {distrib}, not a {w}"))
            }
            _ if !translated && !has_item(Some(name), "image", &["approximated"]) => {
                bad.push(format!("{m}: the report says nothing of the image {image}"))
            }
            _ => {}
        }
        // every option the translation leaves out is in the report
        for (k, v) in d["meta"].as_object().into_iter().flatten() {
            let used = TRANSLATED_META.contains(&k.as_str());
            if !used && !has_item(Some(name), k, &["unsupported"]) {
                bad.push(format!("{name}[{k}] is missing from the report"));
            }
            let empty = v.as_object().is_some_and(|o| o.is_empty());
            let item = match k.as_str() {
                "ports" => "port",
                "ulimits" => "ulimit",
                "volumes" => "volume",
                _ => "",
            };
            if !item.is_empty() && !empty && !has_item(Some(name), item, &["unsupported"]) {
                bad.push(format!("{name}: its {k} are missing from the report"));
            }
            if k == "envs" && !empty && !has_item(Some(name), "env", &["approximated"]) {
                bad.push(format!("{name}: its env are missing from the report"));
            }
        }
        // the startup script
        let rc = s.ok(&format!("rc-get {m}"))?;
        if rc.json["enabled"] != Value::Bool(true) {
            bad.push(format!("{m}: the startup script is not enabled"));
        }
        let text = rc.json["content"].as_str().unwrap_or("");
        let f = scratch.join("rc.sh");
        std::fs::write(&f, text)?;
        if let Err(e) = sh(&format!("bash -n '{}'", f.display())) {
            bad.push(format!(
                "{m}: the startup script is not valid bash: {}",
                fault_text(e)
            ));
        }
        if !text.contains(&format!("hostname '{name}'")) {
            bad.push(format!("{m}: the script does not set the hostname {name}"));
        }
        for c in d["meta"]["exec_commands"].as_array().into_iter().flatten() {
            if !text.contains(c.as_str().unwrap_or("")) {
                bad.push(format!("{m}: the exec command {c} is not in the script"));
            }
        }
        // its files: those of its container in Kathará, and the shared ones
        let got = match payload_files(text) {
            Ok(f) => f,
            Err(e) => {
                bad.push(format!("{m}: the files: {e}"));
                continue;
            }
        };
        if d["files"].get("error").is_some() {
            // Kathará does not start the lab: whatever is done of it, the report tells
            if !items
                .iter()
                .any(|i| i["device"] == d["name"] && i["what"].as_str().unwrap_or("").contains('/'))
            {
                bad.push(format!(
                    "{m}: files Kathará refuses are missing from the report"
                ));
            }
            continue;
        }
        let mut want = shared_files(lab)?;
        for (n, f) in d["files"].as_object().into_iter().flatten() {
            want.insert(n.clone(), f.as_str().unwrap_or("").into());
        }
        if let Some(why) = files_differ(&got, &want) {
            bad.push(format!("{m}: the files differ: {why}"));
        }
    }
    // the collision domains
    for cd in model["collision_domains"].as_array().into_iter().flatten() {
        let what = format!("collision domain {}", cd["name"].as_str().unwrap_or(""));
        if !has_item(None, &what, &["translated", "approximated"]) {
            bad.push(format!("{what} is missing from the report"));
        }
        let ext = cd["external"].as_array().is_some_and(|a| !a.is_empty());
        let meta = cd["meta"]
            .as_object()
            .is_some_and(|o| o.contains_key("ageing_time") || o.contains_key("group_fwd_mask"));
        if (ext || meta) && !has_item(None, &what, &["unsupported"]) {
            bad.push(format!(
                "{what}: what it cannot keep is missing from the report"
            ));
        }
    }
    if model["dependencies"]
        .as_object()
        .is_some_and(|d| !d.is_empty())
        && !has_item(None, "lab.dep", &["approximated"])
    {
        bad.push("lab.dep is missing from the report".into());
    }
    // the lab's description, in the project's document
    let docs = s.ok("documents")?;
    if docs.json["count"] != json!(1) {
        bad.push(format!("{} documents, not 1", docs.json["count"]));
    }
    Ok(bad)
}

/// The open project as a comparison sees it: the model, and each machine's startup script.
fn snapshot(s: &Session) -> Result<Value, Fault> {
    let mut rcs = serde_json::Map::new();
    let can = s.ok("can")?;
    for c in can.json["components"].as_array().into_iter().flatten() {
        if c["kind"] == "machine" {
            let n = c["name"].as_str().unwrap_or("");
            rcs.insert(
                n.into(),
                s.ok(&format!("rc-get {n}"))?.json["content"].clone(),
            );
        }
    }
    Ok(json!({"model": norm_snapshot(s)?, "rc": rcs}))
}

/// A session of the backend under test, which must have the import.
fn session(ctx: &Ctx) -> Result<Session, Fault> {
    if matches!(ctx.backend, Backend::Oracle) {
        return skip("the original has no Kathará import");
    }
    ctx.launch_default()
}

/// Import every lab of `labs` in `s`; returns the imported projects.
fn import_all(
    ctx: &mut Ctx,
    s: &Session,
    labs: &[Lab],
    roundtrip: bool,
) -> Result<Vec<PathBuf>, Fault> {
    let list: Vec<String> = labs.iter().map(list_line).collect();
    let models = k1::kathara_dump(&list, true)?;
    let root = s.work().join("k2");
    std::fs::create_dir_all(&root)?;
    let scratch = k1::scratch(ctx, "check")?;
    let mut problems: Vec<String> = vec![];
    let mut imported = vec![];
    let (mut refused, mut ok) = (0, 0);
    for (i, (lab, model)) in labs.iter().zip(&models).enumerate() {
        let base = lab
            .dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let tag = format!("{i}:{base}");
        let dir = root.join(i.to_string());
        std::fs::create_dir_all(&dir)?;
        sh(&format!(
            "cp -a '{}' '{}/'",
            lab.dir.display(),
            dir.display()
        ))?;
        let copy = dir.join(&base);
        chown_tree(&dir, s.env());
        let out = s.work().join(format!("k2-{i}.mar"));
        let before = s.ok("status")?.json["file"].clone();
        let r = s.ctl(&format!(
            "import-kathara {} {} --force --no-save{}",
            copy.display(),
            out.display(),
            if lab.force_lab { " --force-lab" } else { "" }
        ))?;
        match (must_refuse(model), r.ok()) {
            (Some(why), true) => problems.push(format!(
                "{tag}: imported, though it must be refused ({why})"
            )),
            (Some(why), false) => {
                refused += 1;
                let detail = r.json["detail"].as_str().unwrap_or("");
                if r.error() != Some("import_failed") || !detail.contains(why) {
                    problems.push(format!("{tag}: refused, but not for {why:?}: {}", r.raw));
                }
                if out.exists() {
                    problems.push(format!("{tag}: refused, but {} was left", out.display()));
                }
                if s.ok("status")?.json["file"] != before {
                    problems.push(format!("{tag}: refused, but the open project changed"));
                }
            }
            (None, false) => problems.push(format!("{tag}: refused: {}", r.raw)),
            (None, true) => {
                ok += 1;
                for p in invariants(s, &copy, model, &r.json["report"], &scratch)? {
                    problems.push(format!("{tag}: {p}"));
                }
                if roundtrip {
                    let first = snapshot(s)?;
                    s.ok("close --no-save")?;
                    s.ok(&format!("open {} --timeout=60", out.display()))?;
                    let second = snapshot(s)?;
                    s.ok("save")?;
                    s.ok("close --no-save")?;
                    s.ok(&format!("open {} --timeout=60", out.display()))?;
                    let third = snapshot(s)?;
                    if second != first {
                        problems.push(format!(
                            "{tag}: reopened, the project differs:\n{}",
                            crate::suite::first_diff(
                                &serde_json::to_string_pretty(&first).unwrap(),
                                &serde_json::to_string_pretty(&second).unwrap()
                            )
                        ));
                    } else if third != second {
                        problems.push(format!("{tag}: saved and reopened, the project differs"));
                    }
                }
                imported.push(out);
            }
        }
    }
    let _ = s.ctl("close --no-save");
    let _ = std::fs::remove_dir_all(&scratch);
    ctx.note(format!(
        "{} labs: {ok} imported, {refused} refused as Kathará's model says",
        labs.len()
    ));
    if !problems.is_empty() {
        return fail(format!(
            "{} problems:\n{}",
            problems.len(),
            problems
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    Ok(imported)
}

/// The labs written here, one per rule of the translation.
fn own_labs(dir: &Path) -> Result<Vec<Lab>, Fault> {
    let w = |lab: &str, file: &str, text: &str| -> std::io::Result<()> {
        let p = dir.join(lab).join(file);
        std::fs::create_dir_all(p.parent().unwrap())?;
        std::fs::write(p, text)
    };
    let conf = |lab: &str, text: String| w(lab, "lab.conf", &text);
    let eth =
        |dev: &str, n: usize| -> String { (0..n).map(|i| format!("{dev}[{i}]=cd{i}\n")).collect() };
    conf("eight", eth("pc", 8) + &eth("pd", 8))?;
    conf("nine", eth("pc", 9))?;
    conf("eight_bridged", eth("pc", 8) + "pc[bridged]=true\n")?;
    conf("p4", "s1[0]=A\ns1[image]=\"kathara/p4\"\npc[0]=A\n".into())?;
    conf(
        "hub40",
        (0..40)
            .map(|i| format!("pc{i}[0]=LAN\n"))
            .collect::<String>()
            + "r[0]=WAN\nr[1]=LAN\n",
    )?;
    conf(
        "names",
        "1pc[0]=A\nk1pc[0]=A\n_x[0]=B\nx[0]=B\nk_x[0]=C\nc1[0]=C\ncd_a[0]=a\npc[0]=a\n".into(),
    )?;
    conf(
        "macs",
        "pc1[0]=A/02:42:AC:11:00:02\npc2[0]=A/02:42:ac:11:00:03\npc2[1]=B\n".into(),
    )?;
    conf(
        "options",
        "pc[0]=A\npc[cpus]=0.5\npc[shell]=/bin/sh\npc[num_terms]=2\npc[env]=FOO=bar\n\
         pc[sysctl]=net.ipv4.tcp_syncookies=0\npc[exec]=echo kathara-exec-1\n\
         pc[exec]=echo kathara-exec-2\npc[ipv6]=true\npc[privileged]=true\n\
         pc[entrypoint]=/bin/bash\npc[args]=-c true\n"
            .into(),
    )?;
    conf("option_port", "pc[0]=A\npc[port]=8080:80/tcp\n".into())?;
    conf(
        "option_ulimit",
        "pc[0]=A\npc[ulimit]=nofile=1024:2048\n".into(),
    )?;
    conf("option_volume", "pc[0]=A\npc[volume]=/tmp|/mnt|rw\n".into())?;
    conf(
        "memory",
        "r[0]=A\nr[mem]=64m\ns[0]=A\ns[mem]=2g\nt[0]=A\nt[mem]=300m\nt2[0]=A\nt2[mem]=lots\n"
            .into(),
    )?;
    conf(
        "images",
        "u[0]=A\nu[image]=\"kathara/quagga\"\nv[0]=A\nv[image]=\"example/unknown:1.0\"\n\
         w[0]=A\nw[image]=\"kathara/frr:latest\"\nx[0]=A\n"
            .into(),
    )?;
    conf(
        "bridged",
        "pc1[0]=A\npc1[bridged]=true\npc2[0]=A\npc2[1]=B\npc2[bridged]=true\npc3[0]=B\n".into(),
    )?;
    conf(
        "links",
        "a[0]=BR\nb[0]=BR\nc[0]=HUB\nd[0]=HUB\ne[0]=P2P\nf[0]=P2P\ng[0]=AGE\nh[0]=AGE\ni[0]=AGE\n"
            .into(),
    )?;
    w(
        "links",
        "lab.links",
        "BR[type]=bridge\nHUB[type]=hub\nP2P[type]=p2p\nAGE[type]=bridge\nAGE[ageing_time]=30\n",
    )?;
    conf("ext", "a[0]=A\nb[0]=A\n".into())?;
    w("ext", "lab.ext", "A eth0.10\n")?;
    conf("dep", "a[0]=A\nb[0]=A\nc[0]=A\n".into())?;
    w("dep", "lab.dep", "c: a b\nb: a\n")?;
    conf("files", "r1[0]=A\nr2[0]=A\nr3[0]=A\nr4[0]=A\n".into())?;
    w("files", "r1/etc/frr/frr.conf", "router ospf\n")?;
    w("files", "r1/etc/hosts", "127.0.0.1 localhost r1\n")?;
    w("files", "r1/root/capture.pcap", "carried")?;
    w("files", "r1/root/notes with spaces.txt", "kept\n")?;
    w("files", "r1/root/.DS_Store", "left behind")?;
    w(
        "files",
        "r1.startup",
        "ip address add 10.0.0.1/24 dev eth0\n",
    )?;
    w("files", "r1.shutdown", "echo bye\n")?;
    w("files", "r2.startup", "exit 3\n")?;
    w("files", "shared.startup", "echo shared\n")?;
    w("files", "shared/tool.sh", "echo tool\n")?;
    symlink("frr.conf", dir.join("files/r1/etc/frr/link.conf"))?;
    // written on Windows: every text of a device, and nothing else
    w("files", "r3.startup", "\u{feff}ip link set eth0 up\r\n")?;
    w("files", "r3/etc/a.conf", "one\r\ntwo\rthree\n")?;
    w("files", "r3/etc/a.pdf", "%PDF-1.4\r\n")?;
    w("files", "shared/windows.txt", "as it is\r\n")?;
    std::fs::write(dir.join("files/r3/etc/latin1.conf"), b"perch\xe9\r\n")?;
    std::fs::write(dir.join("files/r3/etc/data"), b"\0\x01\x02\xff\r\n")?;
    w("files", "r3/root/run.sh", "#!/bin/sh\n")?;
    std::fs::set_permissions(
        dir.join("files/r3/root/run.sh"),
        std::fs::Permissions::from_mode(0o700),
    )?;
    // links: to a file of another device, to a folder of the lab, to the folder of a device
    w("files", "common/deep/f.txt", "in common\n")?;
    symlink("../../r1/etc/hosts", dir.join("files/r3/etc/hosts"))?;
    symlink("../../common", dir.join("files/r3/root/common"))?;
    symlink("r1", dir.join("files/r4"))?;
    symlink("../common/deep/f.txt", dir.join("files/shared/link.txt"))?;
    conf("link_to_nowhere", "pc[0]=A\n".into())?;
    std::fs::create_dir_all(dir.join("link_to_nowhere/pc/etc"))?;
    symlink("/no/where", dir.join("link_to_nowhere/pc/etc/link"))?;
    conf(
        "meta",
        "LAB_DESCRIPTION=\"A lab, with: punctuation\"\nLAB_VERSION=1.0\nLAB_AUTHOR=\"Ann O'Nymous\"\n\
         LAB_EMAIL=a@example.org\nLAB_WEB=https://example.org/\npc[0]=A\n"
            .into(),
    )?;
    w("folders/pc1/etc", "hostname", "pc1\n")?;
    w("folders/pc2/root", "x", "y\n")?;
    let mut labs: Vec<Lab> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| Lab {
            force_lab: e.file_name() == "folders",
            dir: e.path(),
        })
        .collect();
    labs.sort_by(|a, b| a.dir.cmp(&b.dir));
    Ok(labs)
}

fn k2_01(ctx: &mut Ctx) -> R {
    let dir = k1::scratch(ctx, "labs")?;
    let tool = k1::tools().join("edge_cases.py");
    let edge = dir.join("edge");
    std::fs::create_dir_all(&edge)?;
    let names = k1::script(&[&tool.display().to_string(), &edge.display().to_string()])?;
    let mut labs: Vec<Lab> = names
        .iter()
        .map(|l| {
            let mut parts = l.split('\t');
            Lab {
                dir: edge.join(parts.next().unwrap_or("")),
                force_lab: parts.any(|f| f == "--force-lab"),
            }
        })
        .collect();
    let own = dir.join("own");
    std::fs::create_dir_all(&own)?;
    labs.extend(own_labs(&own)?);
    let r = session(ctx).and_then(|s| import_all(ctx, &s, &labs, true).map(|_| ()));
    let _ = std::fs::remove_dir_all(&dir);
    r
}

/// make_zips.py LAB OUT: the archives of one lab as the programs that make them do: with its
/// folder, without it, by .NET (`\` between folders), on a Mac, with a few bytes before;
/// without its lab.conf; with two labs; with a link to a file of the computer.
const MAKE_ZIPS: &str = r##"
import sys, zipfile
from pathlib import Path
lab, out = Path(sys.argv[1]), Path(sys.argv[2])
files = {p.relative_to(lab).as_posix(): p.read_bytes() for p in lab.rglob("*") if p.is_file()}
def make(name, content, system=3, modes={}):
    with zipfile.ZipFile(out / name, "w") as z:
        for n, data in content:
            i = zipfile.ZipInfo("x")
            i.filename, i.create_system = n, system
            i.external_attr = modes.get(n, 0o100644) << 16 if system == 3 else 0
            z.writestr(i, data)
def under(folder, content=files):
    return [(folder + n, d) for n, d in content.items()]
make("folder.zip", under("campus/"))
make("campus.zip", under(""))
make("windows.zip", [(n.replace("/", "\\"), d) for n, d in under("campus/")], system=0)
make("mac.zip", under("campus/") + under("__MACOSX/campus/._"))
(out / "prefix.zip").write_bytes(b"#!/bin/sh\n" + (out / "folder.zip").read_bytes())
bare = {n: d for n, d in files.items() if n != "lab.conf"}
make("no_conf.zip", under("campus/", bare))
make("two.zip", under("a/") + under("b/"))
make("link.zip", under("campus/") + [("campus/pc1/etc/link", b"/etc/passwd")],
     modes={"campus/pc1/etc/link": 0o120777})
"##;

/// A lab that comes in a .zip is the lab of its folder.
fn k2_04(ctx: &mut Ctx) -> R {
    let s = session(ctx)?;
    let dir = s.work().join("k2-zip");
    let lab = dir.join("campus");
    let w = |file: &str, text: &str| -> std::io::Result<()> {
        let p = lab.join(file);
        std::fs::create_dir_all(p.parent().unwrap())?;
        std::fs::write(p, text)
    };
    w("lab.conf", "pc1[0]=A\npc2[0]=A\n")?;
    w("pc1.startup", "ip link set eth0 up\r\n")?;
    w("pc1/etc/a.conf", "a\n")?;
    w("pc2/etc/a.conf", "b\n")?;
    let text = |p: &Path| p.display().to_string();
    k1::script(&["-c", MAKE_ZIPS, &text(&lab), &text(&dir)])?;
    chown_tree(&dir, s.env());
    let import = |src: &str, flags: &str| -> Result<_, Fault> {
        let r = s.ctl(&format!(
            "import-kathara {} {} --force --no-save{flags}",
            dir.join(src).display(),
            dir.join("out.mar").display(),
        ))?;
        Ok(r)
    };
    let good = |src: &str, flags: &str| -> Result<(Value, Value), Fault> {
        let r = import(src, flags)?;
        if !r.ok() {
            return fail(format!("{src}{flags}: {}", r.raw));
        }
        let report = r.json["report"].clone();
        if report["lab"] != "campus" {
            return fail(format!("{src}{flags}: the lab is called {}", report["lab"]));
        }
        Ok((snapshot(&s)?, report))
    };
    // times are not the same in the archives, so the payloads are compared by what they hold
    let files = |project: &Value, machine: &str| -> Result<Files, Fault> {
        payload_files(project["rc"][machine].as_str().unwrap_or("")).map_err(Fault::Fail)
    };
    // the project, but for the name of the imported report's file, which is new every time
    let document = regex::Regex::new(r"document-\d+").unwrap();
    let model = |project: &Value| -> String {
        let text = serde_json::to_string_pretty(&project["model"]).unwrap();
        document.replace_all(&text, "document").into_owned()
    };
    let (want, _) = good("campus", "")?;
    for (src, flags) in [
        ("folder.zip", ""),
        ("campus.zip", ""),
        ("windows.zip", ""),
        ("mac.zip", ""),
        ("prefix.zip", ""),
        ("no_conf.zip", " --force-lab"),
    ] {
        let (got, _) = good(src, flags)?;
        // without a lab.conf Kathará makes devices without interfaces
        if flags.is_empty() && model(&got) != model(&want) {
            return fail(format!(
                "{src}: another project:\n{}",
                crate::suite::first_diff(&model(&want), &model(&got))
            ));
        }
        for pc in ["pc1", "pc2"] {
            if let Some(why) = files_differ(&files(&got, pc)?, &files(&want, pc)?) {
                return fail(format!("{src}: the files differ from the folder's: {why}"));
            }
        }
    }
    // a link out of the archive does not take the files of who imports it
    let (got, report) = good("link.zip", "")?;
    let link = files(&got, "pc1")?.get("pc1/etc/link").cloned();
    let told = report["items"]
        .as_array()
        .is_some_and(|a| a.iter().any(|i| i["what"] == "pc1/etc/link"));
    if link.as_deref() != Some("-> /etc/passwd") || !told {
        return fail(format!("link.zip: {link:?}, in the report: {told}"));
    }
    for (src, why) in [
        ("no_conf.zip", "holds no lab.conf"),
        ("two.zip", "holds 2 labs"),
    ] {
        let r = import(src, "")?;
        if r.ok() || !r.json["detail"].as_str().unwrap_or("").contains(why) {
            return fail(format!("{src}: not refused for {why:?}: {}", r.raw));
        }
    }
    let _ = s.ctl("close --no-save");
    Ok(())
}

/// The project `p` as the original sees it, opened in its session `o` (as `name`).
fn original_view(o: &Session, p: &Path, name: &str) -> Result<Value, Fault> {
    let copy = super::common::copy_into(o, p, name)?;
    let r = o.ctl(&format!("open {} --timeout=60", copy.display()))?;
    if !r.ok() {
        return fail(format!("refused by the original: {}", r.raw));
    }
    // the original's GTK thread can stall on a big project (as the suite's retry knows)
    let v = snapshot(o).or_else(|e| match e {
        Fault::Fail(m) if m.contains("the GTK main thread did not answer within") => {
            std::thread::sleep(Duration::from_secs(5));
            snapshot(o)
        }
        e => Err(e),
    })?;
    o.ok("close --no-save")?;
    Ok(v)
}

fn corpus() -> Result<Vec<Lab>, Fault> {
    let Some(labs) = k1::corpus() else {
        return skip("Kathara-Labs not fetched: MRN_KATHARA_LABS (ci/fetch-kathara.sh)");
    };
    if labs.len() < 50 {
        return fail(format!(
            "only {} labs found in MRN_KATHARA_LABS",
            labs.len()
        ));
    }
    Ok(labs
        .into_iter()
        .map(|dir| Lab {
            dir,
            force_lab: false,
        })
        .collect())
}

fn k2_02(ctx: &mut Ctx) -> R {
    let labs = corpus()?;
    let s = session(ctx)?;
    import_all(ctx, &s, &labs, true).map(|_| ())
}

fn k2_03(ctx: &mut Ctx) -> R {
    let labs = corpus()?;
    let s = session(ctx)?;
    let projects = import_all(ctx, &s, &labs, false)?;
    let oracle_ctx = Ctx {
        env: ctx.env.clone(),
        backend: Backend::Oracle,
        mode: ctx.mode,
        case_id: ctx.case_id,
        golden_dir: ctx.golden_dir.clone(),
        notes: vec![],
        goldens_checked: 0,
        diverged: vec![],
    };
    let mut o = oracle_ctx.launch_default()?;
    let mut problems = vec![];
    for p in &projects {
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        let r = s.ctl(&format!("open {} --timeout=60", p.display()))?;
        if !r.ok() {
            problems.push(format!("{}: reopened by the port: {}", p.display(), r.raw));
            continue;
        }
        let ours = snapshot(&s)?;
        s.ok("close --no-save")?;
        // the original's view; if its session dies on the way (a crash of the original, rare
        // and not reproduced), the project is opened once more in a new session, and the
        // crash, with the end of its stderr, stays in the case's notes
        let mut theirs = original_view(&o, p, &name);
        if let Err(Fault::Fail(m)) = &theirs {
            if m.contains("[oracle session]") {
                ctx.note(format!(
                    "{name}: the original stopped once, opened again in a new session: {m}"
                ));
                o = oracle_ctx.launch_default()?;
                theirs = original_view(&o, p, &name);
            }
        }
        let theirs = match theirs {
            Ok(v) => v,
            Err(e) => {
                problems.push(format!("{}: {}", p.display(), fault_text(e)));
                if !o.is_alive() {
                    break;
                }
                continue;
            }
        };
        if ours != theirs {
            problems.push(format!(
                "{}: the original sees another project:\n{}",
                p.display(),
                crate::suite::first_diff(
                    &serde_json::to_string_pretty(&ours).unwrap(),
                    &serde_json::to_string_pretty(&theirs).unwrap()
                )
            ));
        }
    }
    ctx.note(format!(
        "{} projects opened by the original",
        projects.len()
    ));
    if !problems.is_empty() {
        return fail(format!(
            "{} of {} projects:\n{}",
            problems.len(),
            projects.len(),
            problems
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    Ok(())
}

pub static CASES: &[Case] = &[
    Case {
        id: "K2-01",
        level: Level::K2,
        title:
            "Kathará import: edge cases and one lab per translation rule, against Kathará's model",
        needs: &[Need::KatharaPy],
        timeout: Duration::from_secs(900),
        run: k2_01,
    },
    Case {
        id: "K2-02",
        level: Level::K2,
        title:
            "Kathará import: every lab of Kathara-Labs, against Kathará's model; reopen idempotent",
        needs: &[Need::KatharaPy],
        timeout: Duration::from_secs(900),
        run: k2_02,
    },
    Case {
        id: "K2-03",
        level: Level::K2,
        title: "Kathará import: the projects of Kathara-Labs open identical in the original",
        needs: &[Need::KatharaPy, Need::Oracle],
        timeout: Duration::from_secs(1800),
        run: k2_03,
    },
    Case {
        id: "K2-04",
        level: Level::K2,
        title: "Kathará import: a lab in a .zip, however it was made, is the lab of its folder",
        needs: &[Need::KatharaPy],
        timeout: Duration::from_secs(120),
        run: k2_04,
    },
];
