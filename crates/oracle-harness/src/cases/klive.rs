// Levels K3 and K4 — Kathará labs started in Kathará and in Marionnet, the devices compared.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// The reference is Kathará itself, live (the version and images of kathara.lock, in Docker),
// never the port. Each case starts one lab in Kathará (`lstart`) and the same lab imported in
// the backend under test (`import-kathara`, `start-all`), waits for every device's /tmp/EOS,
// and compares, device by device, what kathara/probe.sh sees:
//  1. after boot: the lab's interfaces (addresses, up or down, MTU), the routes that no
//     routing daemon made, the sysctls Kathará sets and the device's own, /etc/hosts, the
//     commands the startup scripts ran, the MD5 of every file of the device's folder and of
//     shared/, the daemons running;
//  2. after the routing converged (every table unchanged for CONVERGED_AFTER, or
//     CONVERGED_AFTER_BGP where a BGP daemon runs, in both worlds):
//     all the routes (destination, gateway, interface; metrics are the daemons' business), the
//     addresses that routers announced meanwhile (IPv6), and
//     the reachability matrix: from every device, a ping to every address of the lab.
// IPv4 and IPv6 alike. The addresses that IPv6 makes by itself come from the MAC address: a lab
// with IPv6 must give those of its devices, or Kathará makes them up.
// Marionnet's management interface (eth42) is not one of the lab's and is not compared.
//
// K3: labs whose devices all run kathara/quagga, which the import gives guignol (i386 UML: any
//     host); K4: labs with Debian devices (kathara/base, core, frr, apache, bind), which the
//     import gives trixie (x86_64 UML: hosts without AMX only).
// With `--guests container` the devices have the lab's own images in both worlds, on one
// kernel: nothing is left out for what a UML guest lacks, and no difference is excused.

use super::common::{kernel_has_ipv6, sh, NO_IPV6};
use super::k1;
use crate::session::{chown_tree, Backend, Session};
use crate::suite::{fail, skip, Case, Ctx, Fault, Level, Need, R};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Routing is converged when no table changed for this long...
const CONVERGED_AFTER: Duration = Duration::from_secs(40);
/// ... or for this long where bgpd runs: a BGP session that did not open at the first try
/// (a peer, or a tunnel, not up yet) is tried again after ConnectRetry, 120 s in Quagga.
const CONVERGED_AFTER_BGP: Duration = Duration::from_secs(130);
/// ... or given up on after this long.
const CONVERGE_LIMIT: Duration = Duration::from_secs(420);
/// The routes a routing daemon makes, here or on the router that announced them (`proto` of
/// `ip route`), left out of the state after boot.
const DYNAMIC_PROTOS: &[&str] = &[
    "ra",
    "zebra",
    "bgp",
    "ospf",
    "rip",
    "isis",
    "eigrp",
    "babel",
    "openfabric",
    "nhrp",
    "static",
];

// ---- the two worlds --------------------------------------------------------------------------

/// Where a lab runs: Kathará (its CLI on a copy of the lab), or a session of the backend.
enum World<'a> {
    Kathara {
        dir: PathBuf,
    },
    Marionnet {
        s: &'a Session,
        machine: BTreeMap<String, String>,
    },
}

impl World<'_> {
    fn name(&self) -> &'static str {
        match self {
            World::Kathara { .. } => "Kathará",
            World::Marionnet { .. } => "Marionnet",
        }
    }

    /// Run `cmd` (one line of bash) in `dev`; its standard output.
    fn exec(&self, dev: &str, cmd: &str) -> Result<String, Fault> {
        match self {
            World::Kathara { dir } => {
                let out = kathara(
                    dir,
                    &[
                        "exec",
                        "-d",
                        &dir.display().to_string(),
                        dev,
                        "--",
                        "bash",
                        "-c",
                        cmd,
                    ],
                    180,
                )?;
                Ok(out)
            }
            World::Marionnet { s, machine } => {
                let m = machine.get(dev).map(String::as_str).unwrap_or(dev);
                let r = s.ctl(&format!("exec {m} {cmd} --timeout=120"))?;
                if !r.ok() {
                    return fail(format!("exec in {m} refused: {}", r.raw));
                }
                if r.json["truncated"] == Value::Bool(true) {
                    return fail(format!("the output of exec in {m} was truncated"));
                }
                Ok(r.json["output"].as_str().unwrap_or("").to_string())
            }
        }
    }
}

/// Kathará's command line (kathara/kathara_cli.py), with a time limit; its standard output.
fn kathara(dir: &Path, args: &[&str], secs: u64) -> Result<String, Fault> {
    let py = k1::kathara_python().ok_or_else(|| Fault::Skip("no MRN_KATHARA_PYTHON".into()))?;
    let out = Command::new("timeout")
        .arg(secs.to_string())
        .arg(py)
        .arg("-I")
        .arg(k1::tools().join("kathara_cli.py"))
        .args(args)
        .current_dir(dir)
        .output()?;
    if !out.status.success() {
        return fail(format!(
            "kathara {} failed ({}): {}{}",
            args.first().unwrap_or(&""),
            out.status,
            String::from_utf8_lossy(&out.stderr)
                .chars()
                .rev()
                .take(1500)
                .collect::<String>()
                .chars()
                .rev()
                .collect::<String>(),
            String::from_utf8_lossy(&out.stdout)
                .chars()
                .rev()
                .take(500)
                .collect::<String>()
                .chars()
                .rev()
                .collect::<String>()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A lab started in Kathará, cleaned when dropped.
struct KatharaLab {
    dir: PathBuf,
}

impl KatharaLab {
    /// `lstart`, three times at most: it pulls the lab's images from Docker Hub and installs
    /// Kathará's network plugin, which the network can make fail now and then; a half-started
    /// lab is cleaned before each new try.
    fn start(dir: PathBuf) -> Result<KatharaLab, Fault> {
        let lab = KatharaLab { dir };
        let d = lab.dir.display().to_string();
        let mut last = None;
        for i in 1..=3u64 {
            let _ = kathara(&lab.dir, &["lclean", "-d", &d], 300);
            match kathara(&lab.dir, &["lstart", "--noterminals", "-d", &d], 900) {
                Ok(_) => return Ok(lab),
                Err(e) => last = Some(e),
            }
            if i < 3 {
                std::thread::sleep(Duration::from_secs(20 * i));
            }
        }
        Err(last.unwrap())
    }
}

impl Drop for KatharaLab {
    fn drop(&mut self) {
        let d = self.dir.display().to_string();
        let _ = kathara(&self.dir, &["lclean", "-d", &d], 300);
    }
}

/// `probe.sh` as one line of bash, with its arguments.
fn probe_line(args: &[String]) -> Result<String, Fault> {
    use base64::Engine;
    let text = std::fs::read(k1::tools().join("probe.sh"))?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(text);
    let quoted: Vec<String> = args.iter().map(|a| format!("'{a}'")).collect();
    // no `--` (the control channel ends its options there) and no argument starting with `-`
    Ok(format!(
        "echo {b64} | base64 -d | bash -s {}",
        quoted.join(" ")
    ))
}

/// Wait for /tmp/EOS on every device (Kathará's end of startup, written by both worlds).
fn wait_eos(w: &World, devices: &[String], limit: Duration) -> R {
    let t0 = Instant::now();
    for d in devices {
        loop {
            let out = w
                .exec(d, "test -f /tmp/EOS && echo EOS-yes")
                .unwrap_or_default();
            if out.contains("EOS-yes") {
                break;
            }
            if t0.elapsed() > limit {
                return fail(format!(
                    "{}: {d} has no /tmp/EOS after {}s",
                    w.name(),
                    limit.as_secs()
                ));
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    }
    Ok(())
}

// ---- what is compared --------------------------------------------------------------------------

/// The lab as Kathará reads it: each device's interfaces, sysctls, and files that should land.
struct LabModel {
    devices: Vec<String>,
    ifaces: BTreeMap<String, Vec<String>>,
    sysctls: BTreeMap<String, Vec<String>>,
    files: BTreeMap<String, Vec<String>>,
}

/// Does this device ask for IPv6 (`pc1[ipv6]="True"`, read as Python's strtobool)? Without it,
/// Kathará turns IPv6 off in the device.
fn asks_for_ipv6(device: &Value) -> bool {
    match &device["meta"]["ipv6"] {
        Value::Bool(b) => *b,
        Value::String(s) => {
            ["y", "yes", "t", "true", "on", "1"].contains(&s.to_ascii_lowercase().as_str())
        }
        _ => false,
    }
}

/// The sysctls Kathará sets in a device, but those the probe always reads: of each interface
/// too. That IPv6 is off, where it is not asked for, can be seen only if this computer's kernel,
/// which Kathará's containers use, has it.
fn set_by_kathara(ifaces: &[String], ipv6: bool, kernel_has_ipv6: bool) -> Vec<String> {
    let mut out: Vec<String> = ifaces
        .iter()
        .map(|i| format!("net.ipv4.conf.{i}.rp_filter"))
        .collect();
    let of_ipv6: &[&str] = match (ipv6, kernel_has_ipv6) {
        (true, _) => &["forwarding", "accept_ra", "disable_ipv6"],
        (false, true) => &["disable_ipv6"],
        (false, false) => &[],
    };
    if ipv6 {
        out.push("net.ipv6.icmp.ratelimit".into());
    }
    for i in ["all", "default"]
        .into_iter()
        .chain(ifaces.iter().map(String::as_str))
    {
        out.extend(of_ipv6.iter().map(|k| format!("net.ipv6.conf.{i}.{k}")));
    }
    out
}

fn lab_model(model: &Value, lab: &Path) -> Result<LabModel, Fault> {
    let mut m = LabModel {
        devices: vec![],
        ifaces: BTreeMap::new(),
        sysctls: BTreeMap::new(),
        files: BTreeMap::new(),
    };
    let shared = files_under(&lab.join("shared"))?;
    for d in model["devices"].as_array().into_iter().flatten() {
        let name = d["name"].as_str().unwrap_or("").to_string();
        let ifaces: Vec<String> = d["interfaces"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|i| format!("eth{}", i["num"]))
            .collect();
        let mut sysctls: BTreeSet<String> = d["meta"]["sysctls"]
            .as_object()
            .map(|o| o.keys().cloned().collect())
            .unwrap_or_default();
        sysctls.extend(set_by_kathara(&ifaces, asks_for_ipv6(d), kernel_has_ipv6()));
        let mut files: Vec<String> = files_under(&lab.join(&name))?
            .into_iter()
            .map(|f| format!("/{f}"))
            .collect();
        files.extend(shared.iter().map(|f| format!("/shared/{f}")));
        files.retain(|f| !f.contains(|c: char| c.is_whitespace() || c == '\''));
        m.devices.push(name.clone());
        m.ifaces.insert(name.clone(), ifaces);
        m.sysctls
            .insert(name.clone(), sysctls.into_iter().collect());
        m.files.insert(name, files);
    }
    Ok(m)
}

/// The files under `dir` (relative paths).
fn files_under(dir: &Path) -> Result<Vec<String>, Fault> {
    if !dir.is_dir() {
        return Ok(vec![]);
    }
    let out = sh(&format!(
        "cd '{}' && find -L . -type f | sed 's|^\\./||' | sort",
        dir.display()
    ))?;
    Ok(out.lines().map(String::from).collect())
}

/// The probe's text, split in sections.
fn sections(text: &str) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut cur = String::new();
    for l in text.lines() {
        if let Some(s) = l.strip_prefix("### ") {
            cur = s.trim().to_string();
            out.entry(cur.clone()).or_default();
        } else if !cur.is_empty() {
            out.entry(cur.clone()).or_default().push(l.to_string());
        }
    }
    out
}

/// `ip -o` gives `N: NAME[@PEER]: …` (link) or `N: NAME    inet …` (addr).
fn iface_of(line: &str) -> Option<String> {
    let rest = line.split_once(": ")?.1;
    let name = rest.split([':', ' ']).next()?;
    Some(name.split('@').next()?.to_string())
}

/// The next hops of the nexthop objects (`ip nexthop show`): id -> next hops. A group lists
/// its members' ids (`group 11/12`, or `group 11,1/12,1` with weights).
fn nexthop_objects(lines: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut single: BTreeMap<String, String> = BTreeMap::new();
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in lines {
        let t: Vec<&str> = line.split_whitespace().collect();
        let after = |k: &str| {
            t.iter()
                .position(|x| *x == k)
                .and_then(|i| t.get(i + 1))
                .copied()
        };
        let Some(id) = after("id") else { continue };
        if let Some(g) = after("group") {
            let members = g
                .split('/')
                .map(|m| m.split(',').next().unwrap_or(m).to_string())
                .collect();
            groups.insert(id.to_string(), members);
        } else if let Some(dev) = after("dev") {
            let hop = match after("via") {
                Some(via) => format!("via {via} dev {dev}"),
                None => format!("dev {dev}"),
            };
            single.insert(id.to_string(), hop);
        }
    }
    let mut out: BTreeMap<String, Vec<String>> = single
        .iter()
        .map(|(k, v)| (k.clone(), vec![v.clone()]))
        .collect();
    for (id, members) in groups {
        let hops: Vec<String> = members
            .iter()
            .filter_map(|m| single.get(m).cloned())
            .collect();
        if hops.len() == members.len() {
            out.insert(id, hops);
        }
    }
    out
}

/// A route whose next hops are a nexthop object that could not be read.
const UNREAD_GROUP: &str = "(nexthop group)";

/// The routes of `ip -4 route show` or `ip -6 route show`, as compared: destination, then each
/// next hop (gateway, interface; several for a multipath route, whose next hops follow on lines
/// of their own, or come from its nexthop object); and whether a routing daemon made it, or a
/// router announced it (then it expires). Metrics and the rest are left out.
fn routes(
    lines: &[String],
    objects: &BTreeMap<String, Vec<String>>,
) -> Vec<(String, Vec<String>, bool)> {
    let mut out: Vec<(String, Vec<String>, bool)> = vec![];
    for line in lines {
        let t: Vec<&str> = line.split_whitespace().collect();
        let Some(first) = t.first() else { continue };
        let after = |k: &str| {
            t.iter()
                .position(|x| *x == k)
                .and_then(|i| t.get(i + 1))
                .copied()
        };
        let hop = after("dev").map(|dev| match after("via") {
            Some(via) => format!("via {via} dev {dev}"),
            None => format!("dev {dev}"),
        });
        if *first == "nexthop" {
            if let (Some(last), Some(h)) = (out.last_mut(), hop) {
                last.1.retain(|x| x != UNREAD_GROUP);
                if !last.1.contains(&h) {
                    last.1.push(h);
                }
            }
            continue;
        }
        let dynamic =
            after("proto").is_some_and(|p| DYNAMIC_PROTOS.contains(&p)) || t.contains(&"expires");
        let hops = match (hop, after("nhid")) {
            (Some(h), _) => vec![h],
            (None, Some(id)) => objects
                .get(id)
                .cloned()
                .unwrap_or_else(|| vec![UNREAD_GROUP.to_string()]),
            (None, None) => vec![],
        };
        out.push((first.to_string(), hops, dynamic));
    }
    out
}

/// Two types of IPv6 routes that a kernel makes for its own use, of its `local` table. One with a
/// single table for IPv6 (UML's: no CONFIG_IPV6_MULTIPLE_TABLES) shows them among the others.
const OF_THE_LOCAL_TABLE: &[&str] = &["anycast", "multicast"];

/// What the probe saw of `dev`, normalized; `all`: also what came from the network, by itself
/// (the daemons' routes; the IPv6 routes and addresses that a router announces).
fn normalize(text: &str, ifaces: &[String], all: bool) -> Value {
    let s = sections(text);
    let get = |k: &str| s.get(k).cloned().unwrap_or_default();
    let mut ifs = Map::new();
    for i in ifaces {
        ifs.insert(i.clone(), json!({"addrs": [], "up": false, "mtu": null}));
    }
    for l in get("addr").into_iter().chain(get("addr6")) {
        let Some(i) = iface_of(&l) else { continue };
        if let Some(e) = ifs.get_mut(&i) {
            let t: Vec<&str> = l.split_whitespace().collect();
            if !all && t.contains(&"dynamic") {
                continue;
            }
            if let Some(p) = t.iter().position(|x| ["inet", "inet6"].contains(x)) {
                if let Some(a) = t.get(p + 1) {
                    e["addrs"].as_array_mut().unwrap().push(json!(a));
                }
            }
        }
    }
    for l in get("link") {
        let Some(i) = iface_of(&l) else { continue };
        if let Some(e) = ifs.get_mut(&i) {
            let flags = l
                .split_once('<')
                .and_then(|(_, r)| r.split_once('>'))
                .map(|(f, _)| f)
                .unwrap_or("");
            e["up"] = json!(flags.split(',').any(|f| f == "UP"));
            let t: Vec<&str> = l.split_whitespace().collect();
            if let Some(p) = t.iter().position(|x| *x == "mtu") {
                e["mtu"] = json!(t.get(p + 1));
            }
        }
    }
    for e in ifs.values_mut() {
        if let Some(a) = e["addrs"].as_array_mut() {
            a.sort_by(|x, y| x.as_str().cmp(&y.as_str()));
        }
    }
    let objects = nexthop_objects(&get("nexthop"));
    let v6 = routes(&get("route6"), &objects)
        .into_iter()
        .filter(|(dst, _, _)| !OF_THE_LOCAL_TABLE.contains(&dst.as_str()))
        // `default` is IPv4's
        .map(|(dst, hops, dynamic)| match dst.as_str() {
            "default" => ("::/0".to_string(), hops, dynamic),
            _ => (dst, hops, dynamic),
        });
    let routes: BTreeSet<String> = routes(&get("route"), &objects)
        .into_iter()
        .chain(v6)
        .filter(|(_, hops, dynamic)| {
            (all || !dynamic)
                && hops.iter().any(|h| {
                    h == UNREAD_GROUP
                        || ifaces
                            .iter()
                            .any(|i| h.split_whitespace().last() == Some(i))
                })
        })
        .map(|(dst, mut hops, _)| {
            hops.sort();
            format!("{dst} {}", hops.join(" + "))
        })
        .collect();
    let sysctl: BTreeMap<String, String> = get("sysctl")
        .iter()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.trim().to_string()))
        .collect();
    let squash = |v: Vec<String>| -> Vec<String> {
        v.iter()
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|l| !l.is_empty())
            .collect()
    };
    let files: BTreeMap<String, String> = get("files")
        .iter()
        .filter_map(|l| l.split_once(' '))
        .map(|(h, f)| (f.to_string(), h.to_string()))
        .collect();
    let raw_routes = [get("route"), get("route6")].concat();
    json!({
        "hostname": get("hostname").join(""),
        "interfaces": ifs,
        "routes": routes,
        "sysctl": sysctl,
        "hosts": squash(get("hosts")),
        "startup": squash(get("startup")),
        "files": files,
        "daemons": get("daemons"),
        "complete": s.contains_key("end"),
        // `ip route` as printed, for the report when the routes differ (never compared)
        "raw_routes": raw_routes,
    })
}

/// The probe on every device of the lab.
fn probe_all(w: &World, m: &LabModel, all: bool) -> Result<BTreeMap<String, Value>, Fault> {
    let mut out = BTreeMap::new();
    for d in &m.devices {
        let mut args = vec![{
            let s = &m.sysctls[d];
            if s.is_empty() {
                "none".to_string()
            } else {
                s.join(",")
            }
        }];
        args.extend(m.files[d].iter().cloned());
        let text = w.exec(d, &probe_line(&args)?)?;
        let v = normalize(&text, &m.ifaces[d], all);
        if v["complete"] != Value::Bool(true) {
            return fail(format!(
                "{}: the probe of {d} did not complete:\n{text}",
                w.name()
            ));
        }
        out.insert(d.clone(), v);
    }
    Ok(out)
}

/// Every device's routes and addresses, until none changed for `quiet` (or CONVERGE_LIMIT
/// passed).
fn converge(
    w: &World,
    m: &LabModel,
    quiet: Duration,
) -> Result<(BTreeMap<String, Value>, Duration), Fault> {
    let t0 = Instant::now();
    let mut last = probe_all(w, m, true)?;
    let mut since = Instant::now();
    loop {
        std::thread::sleep(Duration::from_secs(5));
        let now = probe_all(w, m, true)?;
        let state = |p: &BTreeMap<String, Value>| -> Vec<Value> {
            p.values()
                .map(|v| json!([v["routes"], v["interfaces"]]))
                .collect()
        };
        if state(&now) != state(&last) {
            since = Instant::now();
        }
        last = now;
        if since.elapsed() >= quiet || t0.elapsed() >= CONVERGE_LIMIT {
            return Ok((last, t0.elapsed()));
        }
    }
}

/// How long routing must stay unchanged, after what the boot probe saw running.
fn quiet_for(boot: &BTreeMap<String, Value>) -> Duration {
    let bgp = boot.values().any(|v| {
        v["daemons"]
            .as_array()
            .is_some_and(|d| d.iter().any(|x| x == "bgpd"))
    });
    if bgp {
        CONVERGED_AFTER_BGP
    } else {
        CONVERGED_AFTER
    }
}

/// From every device, a ping to every address: the lines `DEVICE ADDRESS 0|1`.
fn reachability(w: &World, m: &LabModel, addrs: &[String]) -> Result<BTreeSet<String>, Fault> {
    let mut out = BTreeSet::new();
    let list = addrs.join(" ");
    for d in &m.devices {
        // an old ping knows IPv4 only, and has a ping6 beside it
        let cmd = format!(
            "six=ping6; command -v ping6 >/dev/null || six='ping -6'; for a in {list}; do \
             case $a in *:*) p=$six;; *) p=ping;; esac; \
             ($p -c2 -W2 $a >/dev/null 2>&1 && echo \"$a 1\" || echo \"$a 0\") & done; wait"
        );
        let text = w.exec(d, &cmd)?;
        for l in text.lines() {
            if l.split_whitespace().count() == 2 {
                out.insert(format!("{d} -> {l}"));
            }
        }
    }
    Ok(out)
}

/// The differences between two observations of the lab, readable.
fn differences(
    what: &str,
    k: &BTreeMap<String, Value>,
    ours: &BTreeMap<String, Value>,
) -> Vec<String> {
    let mut d = vec![];
    for (dev, kv) in k {
        let Some(mv) = ours.get(dev) else {
            d.push(format!("{what}: {dev} missing in Marionnet"));
            continue;
        };
        for (field, kf) in kv.as_object().into_iter().flatten() {
            if field == "complete" || field == "raw_routes" {
                continue;
            }
            if mv.get(field) != Some(kf) {
                d.push(format!(
                    "{what}: {dev} {field}\n    Kathará:   {kf}\n    Marionnet: {}",
                    mv.get(field).cloned().unwrap_or(Value::Null)
                ));
            }
        }
    }
    d
}

// ---- the cases ---------------------------------------------------------------------------------

/// A lab of a K3/K4 case: a folder of Kathara-Labs (relative to MRN_KATHARA_LABS), the same
/// without one of its devices, or a lab of ours, written by `own_lab`.
enum Source {
    Corpus(&'static str),
    Without(&'static str, &'static str),
    Own(&'static str),
}

/// Labs that are no reference: Kathará itself gives different routes from one start to the next.
const NO_REFERENCE: &[(&str, &str)] = &[
    (
        "main-labs/interdomain-routing/quagga/bgp-transit-as/kathara-lab_bgp-transit-as-redistribute-bgp-deterministic",
        "it redistributes BGP into RIP, where two exits at the same distance are told apart by \
         which update came first: the routes, and the pings with them, change from one start to \
         the next in Kathará itself (measured on 12 and 22 December 2026), and between two \
         containers of the same image",
    ),
    (
        "main-labs/interdomain-routing/quagga/bgp-transit-as/kathara-lab_bgp-transit-as-redistribute-bgp-nondeterministic",
        "the lab shows BGP choosing a route by the order the updates arrive: the result changes \
         from one start to the next, in Kathará too",
    ),
];

/// Labs that need what Marionnet's UML kernels do not have: only containers play them.
const NOT_ON_UML: &[(&str, &str)] = &[(
    "main-labs/interdomain-routing/quagga/bgp-transit-as/kathara-lab_bgp-transit-as-tunnel-ipip",
    "its BGP runs over IP-in-IP tunnels, which Marionnet's UML kernels do not have \
     (CONFIG_NET_IPIP; the import's report says so): the tunnels are never created",
)];

fn run_lab(ctx: &mut Ctx, src: &Source) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return skip("the original has no Kathará import");
    }
    let base = k1::scratch(ctx, "live")?;
    let lab_src = match src {
        Source::Corpus(rel) | Source::Without(_, rel) => {
            let Some(root) = std::env::var("MRN_KATHARA_LABS")
                .ok()
                .filter(|s| !s.is_empty())
            else {
                return skip("Kathara-Labs not fetched: MRN_KATHARA_LABS (ci/fetch-kathara.sh)");
            };
            let uml = ctx.env.containers.is_none();
            let not_here = NOT_ON_UML.iter().filter(|_| uml);
            if let Some((_, why)) = NO_REFERENCE.iter().chain(not_here).find(|(l, _)| l == rel) {
                return skip(format!("{rel}: {why}"));
            }
            let lab = PathBuf::from(root).join(rel);
            if let Source::Without(device, _) = src {
                let copy = base.join("without");
                std::fs::create_dir_all(&copy)?;
                sh(&format!(
                    "cp -a '{0}/.' '{1}/' && sed -i '/^{device}\\[/d' '{1}/lab.conf'",
                    lab.display(),
                    copy.display()
                ))?;
                copy
            } else {
                lab
            }
        }
        Source::Own(name) => {
            let d = base.join("own");
            own_lab(name, &d)?;
            d
        }
    };
    if !lab_src.join("lab.conf").is_file() {
        return fail(format!("no lab in {}", lab_src.display()));
    }
    let models = k1::kathara_dump(&[lab_src.display().to_string()], false)?;
    let model = &models[0];
    if model["ok"] != Value::Bool(true) {
        return fail(format!("Kathará refuses the lab: {}", model["error"]));
    }
    let six = model["devices"].as_array().into_iter().flatten();
    if !kernel_has_ipv6() && six.clone().any(asks_for_ipv6) {
        return skip(NO_IPV6);
    }
    let m = lab_model(model, &lab_src)?;

    // Kathará first, twice, each on its own copy: what it gives must be the same both times
    // to be a reference (a lab whose routing depends on timing is no oracle)
    let mut runs = vec![];
    for n in ["a", "b"] {
        let kdir = base
            .join(format!("kathara-{n}"))
            .join(ctx.case_id.to_ascii_lowercase());
        std::fs::create_dir_all(&kdir)?;
        sh(&format!(
            "cp -a '{}/.' '{}/'",
            lab_src.display(),
            kdir.display()
        ))?;
        let _lab = KatharaLab::start(kdir.clone())?;
        let w = World::Kathara { dir: kdir.clone() };
        wait_eos(&w, &m.devices, Duration::from_secs(300))?;
        let boot = probe_all(&w, &m, false)?;
        let (conv, t) = converge(&w, &m, quiet_for(&boot))?;
        let reach = reachability(&w, &m, &addresses(&conv))?;
        runs.push((boot, conv, reach, t));
    }
    let (k_boot, k_conv, k_reach, k_time) = runs.remove(0);
    let (b2, c2, r2, _) = runs.remove(0);
    // the state after boot is the import's business: Kathará must give it twice the same
    let unstable = differences("after boot", &k_boot, &b2);
    if !unstable.is_empty() {
        return fail(format!(
            "Kathará gives a different state after boot on two starts of the lab, so it cannot \
             be the reference (\"Marionnet\" below is Kathará's second start):\n{}",
            unstable.join("\n")
        ));
    }
    // what routing then settles on is the reference where both starts agree; a destination
    // whose route differs between them (two equal paths, the first update winning) is left
    // out, and so is a ping whose answer differs
    let undetermined = undetermined_routes(&k_conv, &c2);
    let unsure: BTreeSet<String> = k_reach
        .symmetric_difference(&r2)
        .map(|x| reach_key(x).to_string())
        .collect();
    // then the backend under test
    let s = ctx.launch_default()?;
    let mdir = s.work().join("lab");
    std::fs::create_dir_all(&mdir)?;
    sh(&format!(
        "cp -a '{}/.' '{}/'",
        lab_src.display(),
        mdir.display()
    ))?;
    chown_tree(&mdir, s.env());
    let out = s.work().join("lab.mar");
    let r = s.ctl(&format!(
        "import-kathara {} {}",
        mdir.display(),
        out.display()
    ))?;
    if !r.ok() {
        return fail(format!("import refused: {}", r.raw));
    }
    let machine: BTreeMap<String, String> = r.json["report"]["renamed"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|x| {
            (
                x["kathara"].as_str().unwrap_or("").to_string(),
                x["machine"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    s.ok("start-all")?;
    s.ok("wait-all --state=on --timeout=600")?;
    let w = World::Marionnet { s: &s, machine };
    wait_eos(&w, &m.devices, Duration::from_secs(600))?;
    let m_boot = probe_all(&w, &m, false)?;
    let (m_conv, m_time) = converge(&w, &m, quiet_for(&k_boot))?;
    let m_reach = reachability(&w, &m, &addresses(&k_conv))?;
    // (a process that died, say, is the reason of what differs)
    let told = s.ok("notifications")?.json["notifications"].clone();
    let _ = s.ctl("poweroff-all");

    let mut problems = differences("after boot", &k_boot, &m_boot);
    // the addresses by now, where both starts of Kathará agree
    let given = |p: &BTreeMap<String, Value>| -> BTreeMap<String, Value> {
        p.iter()
            .filter(|(d, _)| k_conv[*d]["interfaces"] == c2[*d]["interfaces"])
            .map(|(d, v)| (d.clone(), json!({ "interfaces": v["interfaces"] })))
            .collect()
    };
    problems.extend(differences("converged", &given(&k_conv), &given(&m_conv)));
    let mut behaviour: Vec<(&str, String)> = vec![];
    let settled = |p: &BTreeMap<String, Value>| routes_without(p, &undetermined);
    let (k_set, m_set) = (settled(&k_conv), settled(&m_conv));
    // the destinations each device has a route to: compared as they are
    for d in differences("converged", &destinations(&k_set), &destinations(&m_set)) {
        // with `ip route` as each world printed it
        let dev = d
            .strip_prefix("converged: ")
            .and_then(|r| r.split_whitespace().next())
            .unwrap_or("");
        let raw = |p: &BTreeMap<String, Value>| -> String {
            p.get(dev)
                .and_then(|v| v["raw_routes"].as_array())
                .into_iter()
                .flatten()
                .filter_map(|l| l.as_str())
                .take(40)
                .collect::<Vec<_>>()
                .join("\n      ")
        };
        behaviour.push((
            "converged",
            format!(
                "{d}\n    Kathará's ip route:\n      {}\n    Marionnet's ip route:\n      {}",
                raw(&k_conv),
                raw(&m_conv)
            ),
        ));
    }
    let mut reach_differs = false;
    for x in k_reach
        .symmetric_difference(&m_reach)
        .filter(|x| !unsure.contains(reach_key(x)))
    {
        reach_differs = true;
        let side = if k_reach.contains(x) {
            "Kathará"
        } else {
            "Marionnet"
        };
        behaviour.push((
            "reachability",
            format!("reachability: only {side} has `{x}`"),
        ));
    }
    // towards a destination both have, another next hop is the daemons' choice among equal
    // paths (or one of several where Kathará keeps them all: Marionnet's UML kernels have no
    // multipath routing): accepted when every
    // ping answers alike, shown with the rest otherwise
    let choices = differences("converged", &k_set, &m_set);
    if reach_differs {
        behaviour.extend(choices.into_iter().map(|d| ("converged", d)));
    } else if !choices.is_empty() {
        ctx.note(format!(
            "{} devices reach some destination through another next hop, the pings alike",
            choices.len()
        ));
    }
    // what the guest's routing daemons decide may differ where declared (divergences.toml); the
    // pings first: they are fewer, and say where nothing goes through
    for obs in ["reachability", "converged"] {
        let here: Vec<String> = behaviour
            .iter()
            .filter(|(o, _)| *o == obs)
            .map(|(_, d)| d.clone())
            .collect();
        if here.is_empty() {
            continue;
        }
        let declared = crate::contract::declared(ctx.case_id, obs, ctx.backend.name());
        match declared.filter(|_| ctx.env.containers.is_none()) {
            Some(d) => {
                if !ctx.diverged.contains(&d.id) {
                    ctx.diverged.push(d.id.clone());
                }
                ctx.note(format!(
                    "{obs}: {} differences, declared ({})",
                    here.len(),
                    d.id
                ));
            }
            None => problems.extend(here),
        }
    }
    let ok_pairs = k_reach.iter().filter(|l| l.ends_with(" 1")).count();
    if !undetermined.is_empty() || !unsure.is_empty() {
        ctx.note(format!(
            "left out, Kathará choosing differently on its two starts: {} routes, {} pings",
            undetermined.len(),
            unsure.len()
        ));
    }
    ctx.note(format!(
        "{} devices; routes stable after {}s in Kathará, {}s in Marionnet; {ok_pairs}/{} pings answered in Kathará",
        m.devices.len(),
        k_time.as_secs(),
        m_time.as_secs(),
        k_reach.len()
    ));
    let _ = std::fs::remove_dir_all(&base);
    if !problems.is_empty() {
        let bodies = told.as_array().into_iter().flatten();
        let bodies: Vec<&str> = bodies.filter_map(|n| n["body"].as_str()).collect();
        let said = match bodies.is_empty() {
            true => String::new(),
            false => format!(", and Marionnet said {bodies:?}"),
        };
        return fail(format!(
            "{} differences{said}:\n{}",
            problems.len(),
            problems
                .iter()
                .take(12)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    Ok(())
}

/// The (device, destination) whose route differs between two observations.
fn undetermined_routes(
    a: &BTreeMap<String, Value>,
    b: &BTreeMap<String, Value>,
) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    for (dev, va) in a {
        let set = |v: Option<&Value>| -> BTreeSet<String> {
            v.and_then(|v| v["routes"].as_array())
                .into_iter()
                .flatten()
                .filter_map(|r| r.as_str().map(String::from))
                .collect()
        };
        let (ra, rb) = (set(Some(va)), set(b.get(dev)));
        for r in ra.symmetric_difference(&rb) {
            out.insert((dev.clone(), dst_of(r).to_string()));
        }
    }
    out
}

fn dst_of(route: &str) -> &str {
    route.split_whitespace().next().unwrap_or("")
}

/// The routes of an observation, without those of `left_out` (device, destination).
fn routes_without(
    p: &BTreeMap<String, Value>,
    left_out: &BTreeSet<(String, String)>,
) -> BTreeMap<String, Value> {
    p.iter()
        .map(|(d, v)| {
            let kept: Vec<&Value> = v["routes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|r| {
                    !left_out.contains(&(d.clone(), dst_of(r.as_str().unwrap_or("")).to_string()))
                })
                .collect();
            (d.clone(), json!({ "routes": kept }))
        })
        .collect()
}

/// Only the destinations of an observation's routes.
fn destinations(p: &BTreeMap<String, Value>) -> BTreeMap<String, Value> {
    p.iter()
        .map(|(d, v)| {
            let dst: BTreeSet<&str> = v["routes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| dst_of(r.as_str().unwrap_or("")))
                .collect();
            (d.clone(), json!({ "destinations": dst }))
        })
        .collect()
}

/// `DEVICE -> ADDRESS` of a reachability line `DEVICE -> ADDRESS 0|1`.
fn reach_key(line: &str) -> &str {
    line.rsplit_once(' ').map_or(line, |(k, _)| k)
}

/// Every address of the lab's interfaces (without the prefix), but those of IPv6 that are
/// valid on their link only.
fn addresses(p: &BTreeMap<String, Value>) -> Vec<String> {
    let mut out = BTreeSet::new();
    for v in p.values() {
        for i in v["interfaces"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(_, i)| i)
        {
            for a in i["addrs"].as_array().into_iter().flatten() {
                if let Some(a) = a.as_str().and_then(|a| a.split('/').next()) {
                    if !a.starts_with("fe80:") {
                        out.insert(a.to_string());
                    }
                }
            }
        }
    }
    out.into_iter().collect()
}

/// Our own labs (GPL-2+, written at run time).
fn own_lab(name: &str, dir: &Path) -> R {
    let w = |file: &str, text: &str| -> std::io::Result<()> {
        let p = dir.join(file);
        std::fs::create_dir_all(p.parent().unwrap())?;
        std::fs::write(p, text)
    };
    match name {
        // the import's mechanics: startup scripts that exit or leave a job behind, the
        // device's folder and shared/, a routed host, a quagga that is told to start
        "mechanics" => {
            w(
                "lab.conf",
                "LAB_DESCRIPTION=\"Two routers and a host: the import's mechanics\"\n\
                 r1[0]=A\nr1[1]=B\nr1[image]=\"kathara/quagga\"\n\
                 r2[0]=B\nr2[1]=C\nr2[image]=\"kathara/quagga\"\nr2[sysctl]=net.ipv4.conf.all.send_redirects=0\n\
                 h1[0]=A\nh1[image]=\"kathara/quagga\"\nh2[0]=C\nh2[image]=\"kathara/quagga\"\n",
            )?;
            w("r1.startup", "ip address add 10.0.1.1/24 dev eth0\nip address add 10.0.2.1/24 dev eth1\nip route add 10.0.3.0/24 via 10.0.2.2\necho done > /root/marker\nexit 0\n")?;
            w("r2.startup", "ip address add 10.0.2.2/24 dev eth0\nip address add 10.0.3.1/24 dev eth1\nsystemctl start quagga\n")?;
            w(
                "r2/etc/quagga/daemons",
                "zebra=yes\nripd=yes\nospfd=no\nbgpd=no\n",
            )?;
            w("r2/etc/quagga/zebra.conf", "hostname r2\npassword zebra\n")?;
            w("r2/etc/quagga/ripd.conf", "hostname ripd\npassword zebra\nrouter rip\nredistribute connected\nnetwork 10.0.0.0/8\n")?;
            w("h1.startup", "ip address add 10.0.1.2/24 dev eth0\nip route add default via 10.0.1.1\nsleep 600 &\n")?;
            w(
                "h2.startup",
                "ip address add 10.0.3.2/24 dev eth0\nip route add default via 10.0.3.1\n",
            )?;
            w("shared.startup", "echo shared > /root/shared-marker\n")?;
            w("shared/note.txt", "a file for every device\n")?;
            w("r1/etc/motd", "r1's own file\n")?;
            Ok(())
        }
        _ => fail(format!("no own lab {name}")),
    }
}

fn run(ctx: &mut Ctx) -> R {
    let src = &LABS
        .iter()
        .find(|(i, _)| *i == ctx.case_id)
        .expect("a K3/K4 case has a lab")
        .1;
    run_lab(ctx, src)
}

const K3_NEEDS: &[Need] = &[Need::KatharaPy, Need::Docker, Need::Images, Need::I386];
const K4_NEEDS: &[Need] = &[Need::KatharaPy, Need::Docker, Need::Images, Need::Uml64];

/// The cases and their labs, from one list.
macro_rules! cases {
    ($($id:literal, $level:ident, $title:literal, $src:expr;)*) => {
        pub static CASES: &[Case] = &[$(Case {
            id: $id,
            level: Level::$level,
            title: concat!("Kathará live: ", $title),
            needs: if matches!(Level::$level, Level::K3) { K3_NEEDS } else { K4_NEEDS },
            timeout: Duration::from_secs(2400),
            run,
        },)*];
        const LABS: &[(&str, Source)] = &[$(($id, $src),)*];
    };
}

cases! {
    "K3-01", K3, "the import's mechanics, routers and hosts (ours)", Source::Own("mechanics");
    "K3-02", K3, "quagga introduction", Source::Corpus("main-labs/intradomain-routing/quagga/quagga-introduction/kathara-lab_quagga");
    "K3-03", K3, "RIP", Source::Corpus("main-labs/intradomain-routing/quagga/rip/kathara-lab_rip");
    "K3-04", K3, "OSPF, single area", Source::Corpus("main-labs/intradomain-routing/quagga/ospf/kathara-lab_ospf/kathara-lab_ospf-singlearea");
    "K3-05", K3, "OSPF, multi-area", Source::Corpus("main-labs/intradomain-routing/quagga/ospf/kathara-lab_ospf/kathara-lab_ospf-multiarea");
    "K3-06", K3, "OSPF, complex", Source::Corpus("main-labs/intradomain-routing/quagga/ospf/kathara-lab_ospf/kathara-lab_ospf-complex");
    "K3-07", K3, "BGP, simple peering", Source::Corpus("main-labs/interdomain-routing/quagga/bgp-simple-peering/kathara-lab_bgp-simple-peering");
    "K3-08", K3, "BGP, announcement", Source::Corpus("main-labs/interdomain-routing/quagga/bgp-announcement/kathara-lab_bgp-announcement");
    "K3-09", K3, "BGP, stub AS", Source::Corpus("main-labs/interdomain-routing/quagga/bgp-stub-as/kathara-lab_bgp-stub-as");
    "K3-10", K3, "BGP, stub AS, static", Source::Corpus("main-labs/interdomain-routing/quagga/bgp-stub-as-static/kathara-lab_bgp-stub-as-static");
    "K3-11", K3, "BGP, prefix filtering", Source::Corpus("main-labs/interdomain-routing/quagga/bgp-prefix-filtering/kathara-lab_bgp-prefix-filtering");
    "K3-12", K3, "BGP, multi-homed stub", Source::Corpus("main-labs/interdomain-routing/quagga/bgp-multi-homed-stub/kathara-lab_bgp-multi-homed-stub");
    "K3-13", K3, "BGP, multi-homed stub, large", Source::Corpus("main-labs/interdomain-routing/quagga/bgp-multi-homed-stub-large/kathara-lab_bgp-multi-homed-stub-large");
    "K3-14", K3, "BGP, multi-homed", Source::Corpus("main-labs/interdomain-routing/quagga/bgp-multi-homed/kathara-lab_bgp-multi-homed");
    "K3-15", K3, "BGP, transit AS, deterministic", Source::Corpus("main-labs/interdomain-routing/quagga/bgp-transit-as/kathara-lab_bgp-transit-as-redistribute-bgp-deterministic");
    "K3-16", K3, "BGP, transit AS, nondeterministic", Source::Corpus("main-labs/interdomain-routing/quagga/bgp-transit-as/kathara-lab_bgp-transit-as-redistribute-bgp-nondeterministic");
    "K3-17", K3, "BGP, transit AS, IP-in-IP tunnel", Source::Corpus("main-labs/interdomain-routing/quagga/bgp-transit-as/kathara-lab_bgp-transit-as-tunnel-ipip");
    "K3-18", K3, "BGP, OSPF and RIP together", Source::Corpus("main-labs/labs-integrating-several-technologies/bgp-ospf-rip-interplay/kathara-lab_bgp-ospf-rip");
    "K4-01", K4, "static routing", Source::Corpus("main-labs/basic-topics/static-routing/kathara-lab_static-routing");
    "K4-02", K4, "ARP", Source::Corpus("main-labs/basic-topics/arp/kathara-lab_arp");
    "K4-03", K4, "subnetting, 2 LANs (solution)", Source::Corpus("main-labs/basic-topics/subnetting-ipv4/kathara-lab_subnetting-ipv4/solutions/kathara-lab_subnetting-2-lan-solution");
    "K4-04", K4, "subnetting, 4 LANs (solution)", Source::Corpus("main-labs/basic-topics/subnetting-ipv4/kathara-lab_subnetting-ipv4/solutions/kathara-lab_subnetting-4-lan-solution");
    "K4-05", K4, "one bridge", Source::Corpus("main-labs/switching/one-bridge/kathara-lab_one-bridge");
    "K4-06", K4, "FRR introduction", Source::Corpus("main-labs/intradomain-routing/frr/frrouting-introduction/kathara-lab_frr");
    "K4-07", K4, "FRR, RIP", Source::Corpus("main-labs/intradomain-routing/frr/rip/kathara-lab_rip");
    "K4-08", K4, "FRR, OSPF, single area", Source::Corpus("main-labs/intradomain-routing/frr/ospf/kathara-lab_ospf/kathara-lab_ospf_frr-singlearea");
    "K4-09", K4, "FRR, OSPF, multi-area", Source::Corpus("main-labs/intradomain-routing/frr/ospf/kathara-lab_ospf/kathara-lab_ospf_frr-multiarea");
    "K4-10", K4, "FRR, BGP, simple peering", Source::Corpus("main-labs/interdomain-routing/frr/bgp-simple-peering/kathara-lab_bgp-simple-peering");
    "K4-11", K4, "FRR, BGP, multi-homed", Source::Corpus("main-labs/interdomain-routing/frr/bgp-multi-homed/kathara-lab_bgp-multi-homed");
    "K4-12", K4, "web server", Source::Corpus("main-labs/application-level/web-server/kathara-lab_web-server");
    "K4-13", K4, "traffic control, fixed delay", Source::Corpus("tutorials/traffic-control/fixed-delay/lab");
    // (its wireshark device is no part of the network: a program to look at it from a browser)
    "K4-14", K4, "IPv6, addresses announced by the routers", Source::Without("wireshark", "main-labs/basic-topics/basic-ipv6/kathara-lab_basic-ipv6");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_on_nexthop_objects_are_read_through_them() {
        let text = "### route\n10.0.1.0/24 nhid 18 proto ospf metric 20 \n\
                    100.0.0.0/30 nhid 10 via 10.0.0.1 dev eth0 proto ospf metric 20 \n\
                    10.0.3.0/24 nhid 99 proto ospf metric 20 \n\
                    ### nexthop\nid 10 via 10.0.0.1 dev eth0 scope link proto zebra \n\
                    id 11 via 10.0.0.2 dev eth0 scope link proto zebra \n\
                    id 12 via 10.0.2.2 dev eth1 scope link proto zebra \n\
                    id 18 group 11/12 proto zebra \n### end\n";
        let two = vec!["eth0".to_string(), "eth1".to_string()];
        assert_eq!(
            normalize(text, &two, true)["routes"],
            json!([
                "10.0.1.0/24 via 10.0.0.2 dev eth0 + via 10.0.2.2 dev eth1",
                "10.0.3.0/24 (nexthop group)",
                "100.0.0.0/30 via 10.0.0.1 dev eth0"
            ])
        );
        // Kathará's way: the group's next hops printed under the route
        let kathara = "### route\n10.0.1.0/24 nhid 23 proto ospf metric 20 \n\
                       \tnexthop via 10.0.0.2 dev eth0 weight 1 \n\tnexthop via 10.0.2.2 dev eth1 weight 1 \n### end\n";
        assert_eq!(
            normalize(kathara, &two, true)["routes"],
            json!(["10.0.1.0/24 via 10.0.0.2 dev eth0 + via 10.0.2.2 dev eth1"])
        );
    }

    #[test]
    fn what_a_router_announces_is_no_part_of_the_state_after_boot() {
        let text = "### addr6\n\
                    2: eth0    inet6 2001:0:0:1:200:ff:fe00:1/64 scope global dynamic mngtmpaddr \\       valid_lft 86399sec preferred_lft 14399sec\n\
                    2: eth0    inet6 fe80::200:ff:fe00:1/64 scope link \\       valid_lft forever preferred_lft forever\n\
                    ### link\n2: eth0: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500 qdisc noqueue\n\
                    ### route6\n2001:0:0:1::/64 dev eth0 proto kernel metric 256 expires 86399sec pref medium\n\
                    2001:0:0:9::/64 via fe80::2 dev eth0 metric 1024 pref medium\n\
                    fe80::/64 dev eth0 proto kernel metric 256 pref medium\n\
                    fe80::/64 dev eth42 proto kernel metric 256 pref medium\n\
                    default via fe80::200:ff:fe00:a1 dev eth0 proto ra metric 1024 expires 27sec hoplimit 64 pref medium\n\
                    ### end\n";
        let one = vec!["eth0".to_string()];
        let boot = normalize(text, &one, false);
        assert_eq!(
            boot["interfaces"]["eth0"]["addrs"],
            json!(["fe80::200:ff:fe00:1/64"])
        );
        assert_eq!(
            boot["routes"],
            json!(["2001:0:0:9::/64 via fe80::2 dev eth0", "fe80::/64 dev eth0"])
        );
        let later = normalize(text, &one, true);
        assert_eq!(
            later["routes"],
            json!([
                "2001:0:0:1::/64 dev eth0",
                "2001:0:0:9::/64 via fe80::2 dev eth0",
                "::/0 via fe80::200:ff:fe00:a1 dev eth0",
                "fe80::/64 dev eth0"
            ])
        );
        // and the addresses to ping are those that other links can reach
        let all = BTreeMap::from([("pc1".to_string(), later)]);
        assert_eq!(addresses(&all), ["2001:0:0:1:200:ff:fe00:1"]);
    }

    #[test]
    fn a_kernel_with_one_table_for_ipv6_is_read_as_the_others() {
        let others = "### route6\n\
                      2001:0:0:1::/64 dev eth0 proto kernel metric 256 expires 86396sec pref medium\n\
                      fe80::/64 dev eth0 proto kernel metric 256 pref medium\n\
                      default via fe80::200:ff:fe00:a1 dev eth0 proto ra metric 1024 expires 23sec hoplimit 64 pref medium\n\
                      ### end\n";
        // trixie's kernel, for the same routes
        let uml = "### route6\n\
                   anycast 2001:0:0:1:: dev eth0 proto kernel metric 0 pref medium\n\
                   2001:0:0:1::/64 dev eth0 proto kernel metric 256 expires 86398sec pref medium\n\
                   anycast fe80:: dev eth0 proto kernel metric 0 pref medium\n\
                   fe80::/64 dev eth0 proto kernel metric 256 pref medium\n\
                   multicast ff00::/8 dev eth0 proto kernel metric 256 pref medium\n\
                   default via fe80::200:ff:fe00:a1 dev eth0 proto ra metric 1024 expires 25sec hoplimit 64 pref medium\n\
                   ### end\n";
        let one = vec!["eth0".to_string()];
        for all in [false, true] {
            assert_eq!(
                normalize(uml, &one, all)["routes"],
                normalize(others, &one, all)["routes"]
            );
        }
        assert_eq!(
            normalize(uml, &one, true)["routes"],
            json!([
                "2001:0:0:1::/64 dev eth0",
                "::/0 via fe80::200:ff:fe00:a1 dev eth0",
                "fe80::/64 dev eth0"
            ])
        );
    }

    #[test]
    fn ipv6_is_asked_for_as_kathara_reads_it() {
        for (v, yes) in [
            (json!("True"), true),
            (json!("on"), true),
            (json!(true), true),
            (json!("False"), false),
            (json!(null), false),
        ] {
            assert_eq!(asks_for_ipv6(&json!({"meta": {"ipv6": v}})), yes, "{v}");
        }
    }

    #[test]
    fn of_each_interface_what_kathara_sets_is_compared() {
        let ifaces = ["eth0".to_string(), "eth1".to_string()];
        let of = |ipv6, kernel| set_by_kathara(&ifaces, ipv6, kernel);
        // without IPv6 in this computer's kernel Kathará's containers cannot show it is off
        assert_eq!(
            of(false, false),
            [
                "net.ipv4.conf.eth0.rp_filter",
                "net.ipv4.conf.eth1.rp_filter"
            ]
        );
        assert!(of(false, true).contains(&"net.ipv6.conf.eth1.disable_ipv6".to_string()));
        assert_eq!(of(false, true).len(), 2 + 4);
        assert!(of(true, true).contains(&"net.ipv6.conf.eth0.accept_ra".to_string()));
        assert_eq!(of(true, true).len(), 2 + 1 + 4 * 3);
    }

    #[test]
    fn a_route_kathara_chooses_differently_is_left_out() {
        let obs = |r: &[&str]| -> BTreeMap<String, Value> {
            [("r1".to_string(), json!({ "routes": r }))]
                .into_iter()
                .collect()
        };
        let a = obs(&["10.0.0.0/24 dev eth0", "10.0.4.0/30 via 10.0.0.9 dev eth0"]);
        let b = obs(&["10.0.0.0/24 dev eth0", "10.0.4.0/30 via 10.0.0.2 dev eth0"]);
        let left = undetermined_routes(&a, &b);
        assert_eq!(left.len(), 1);
        let ours = obs(&["10.0.0.0/24 dev eth0", "10.0.4.0/30 via 10.0.0.5 dev eth0"]);
        assert_eq!(routes_without(&a, &left), routes_without(&ours, &left));
        assert_eq!(reach_key("r1 -> 10.0.0.1 1"), "r1 -> 10.0.0.1");
    }

    #[test]
    fn every_case_has_its_lab() {
        for c in CASES {
            assert!(LABS.iter().any(|(i, _)| *i == c.id), "{}", c.id);
        }
        assert_eq!(CASES.len(), LABS.len());
    }

    #[test]
    fn the_probe_is_read_the_same_from_old_and_new_ip() {
        let new = "### hostname\nr1\n### addr\n14: eth0    inet 10.0.0.1/24 scope global eth0\\       valid_lft forever\n\
                   ### link\n14: eth0@if15: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500 qdisc noqueue\n\
                   ### route\n10.0.0.0/24 dev eth0 proto kernel scope link src 10.0.0.1 \n\
                   10.0.1.0/24 via 10.0.0.2 dev eth0 proto zebra metric 20 \n### end\n";
        let old = "### hostname\nr1\n### addr\n4: eth0    inet 10.0.0.1/24 scope global eth0\\       valid_lft forever\n\
                   6: eth42    inet 172.23.0.1/16 brd 172.23.255.255 scope global eth42\n\
                   ### link\n4: eth0: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500 qdisc pfifo_fast\n\
                   ### route\n10.0.0.0/24 dev eth0  proto kernel  scope link  src 10.0.0.1 \n\
                   10.0.1.0/24 via 10.0.0.2 dev eth0  proto zebra  metric 31 \n\
                   172.23.0.0/16 dev eth42  proto kernel  scope link  src 172.23.0.1 \n### end\n";
        let ifs = vec!["eth0".to_string()];
        let compared = |text: &str, all: bool| {
            let mut v = normalize(text, &ifs, all);
            v.as_object_mut().unwrap().remove("raw_routes");
            v
        };
        for all in [false, true] {
            assert_eq!(compared(new, all), compared(old, all));
        }
        assert_eq!(
            normalize(old, &ifs, false)["routes"],
            json!(["10.0.0.0/24 dev eth0"])
        );
        let multipath = "### route\ndefault proto zebra metric 20 \n\tnexthop via 10.0.0.2 dev eth0 weight 1 \n\
                         \tnexthop via 10.0.1.2 dev eth1 weight 1 \n10.0.1.0/24 dev eth1 proto kernel scope link src 10.0.1.1\n### end\n";
        let two = vec!["eth0".to_string(), "eth1".to_string()];
        assert_eq!(
            normalize(multipath, &two, true)["routes"],
            json!([
                "10.0.1.0/24 dev eth1",
                "default via 10.0.0.2 dev eth0 + via 10.0.1.2 dev eth1"
            ])
        );
        assert_eq!(
            normalize(multipath, &two, false)["routes"],
            json!(["10.0.1.0/24 dev eth1"])
        );
        assert_eq!(
            normalize(old, &ifs, true)["routes"],
            json!(["10.0.0.0/24 dev eth0", "10.0.1.0/24 via 10.0.0.2 dev eth0"])
        );
    }
}
