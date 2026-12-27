// Importing a Kathará lab: from the lab read by `kathara::load` to an ordinary .mar project.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// The result is a plain v3 project, which the original Marionnet opens and runs as well: every
// device becomes a machine, every collision domain a cable (two members) or a hub (the
// default collision domain of Kathará 3.9.0 is a VDE switch in hub mode: measured), the
// lab's files and scripts travel inside each machine's startup script (kathara::script).
// Everything is done with the verbs of the control channel, so that the core checks every
// step as it checks a user's, and nothing new enters the model.
//
// What does not translate is never dropped silently: it is in the report, with the device,
// the option and why (Translated, Approximated, Unsupported).

use super::{files, script, Lab};
use crate::container::{image_of_file, images};
use crate::inventory::Inventory;
use crate::model::{Kind, MEMORY};
use base64::Engine;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Translated,
    Approximated,
    Unsupported,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub level: Level,
    pub device: Option<String>,
    pub what: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub lab: String,
    pub items: Vec<Item>,
    /// Kathará name -> project name, where they differ
    pub renamed: Vec<(String, String)>,
}

impl Report {
    fn add(&mut self, level: Level, device: Option<&str>, what: &str, detail: impl Into<String>) {
        self.items.push(Item {
            level,
            device: device.map(String::from),
            what: what.into(),
            detail: detail.into(),
        });
    }
    pub fn count(&self, level: Level) -> usize {
        self.items.iter().filter(|i| i.level == level).count()
    }
    /// The report as JSON (the control channel's reply, the tests).
    pub fn json(&self) -> serde_json::Value {
        let level = |l: Level| match l {
            Level::Translated => "translated",
            Level::Approximated => "approximated",
            Level::Unsupported => "unsupported",
        };
        serde_json::json!({
            "lab": self.lab,
            "renamed": self.renamed.iter().map(|(k, m)| serde_json::json!({"kathara": k, "machine": m})).collect::<Vec<_>>(),
            "items": self.items.iter().map(|i| serde_json::json!({
                "level": level(i.level), "device": i.device, "what": i.what, "detail": i.detail,
            })).collect::<Vec<_>>(),
        })
    }

    /// The report as text, for a person.
    pub fn text(&self) -> String {
        let mut out = format!("Kathará lab \"{}\" imported.\n", self.lab);
        for (k, m) in &self.renamed {
            out.push_str(&format!("  renamed: device {k} is the machine {m}\n"));
        }
        for level in [Level::Approximated, Level::Unsupported] {
            let items: Vec<&Item> = self.items.iter().filter(|i| i.level == level).collect();
            if items.is_empty() {
                continue;
            }
            out.push_str(match level {
                Level::Approximated => "Approximated:\n",
                _ => "Not supported (left out):\n",
            });
            for i in items {
                let who = i
                    .device
                    .as_deref()
                    .map(|d| format!("{d}: "))
                    .unwrap_or_default();
                out.push_str(&format!("  - {who}{}: {}\n", i.what, i.detail));
            }
        }
        out.push_str(&format!(
            "{} translated, {} approximated, {} not supported.\n",
            self.count(Level::Translated),
            self.count(Level::Approximated),
            self.count(Level::Unsupported)
        ));
        out
    }
}

/// The images of Kathará and the guests of Marionnet that stand for them, when the image itself
/// is not installed as a container: a User-Mode Linux filesystem, by a word of its name, then a
/// container of the catalogue ([`images::CATALOGUE`]: base has bind and apache too). A user's
/// table (`~/.config/marionnet/kathara-images.conf`, lines `image = epithet`) comes first.
pub const DEFAULT_IMAGES: &[(&str, &str, &str)] = &[
    ("kathara/base", "trixie", "kathara-base"),
    ("kathara/frr", "trixie", "kathara-frr"),
    ("kathara/core", "trixie", "kathara-base"),
    ("kathara/bind", "trixie", "kathara-base"),
    ("kathara/apache", "trixie", "kathara-base"),
    ("kathara/quagga", "guignol", "kathara-quagga"),
];
/// The version of BIND in the guests that stand for `kathara/bind`: a filesystem, a container.
/// A name server does not start with a setting that its version no longer has, and the lab that
/// asks for an older one by its number (`kathara/bind:9.11.5`) may have some.
const BIND: [&str; 2] = ["9.20", "9.18"];
/// Images that need what no User-Mode Linux guest has (a P4 switch, an OpenFlow controller...).
const UNSUPPORTED_IMAGES: &[&str] = &[
    "kathara/bmv2",
    "kathara/p4",
    "kathara/sdn",
    "kathara/pox",
    "kathara/ryu",
];

/// The most interfaces a Marionnet machine has (Kind::port_bounds).
const MAX_INTERFACES: usize = 8;
/// A hub's ports.
const HUB_PORTS_MAX: usize = 16;
/// The files of one device, compressed, beyond which the import stops: they travel inside
/// the project's startup script, which the original's editor shows.
pub const PAYLOAD_MAX: usize = 1024 * 1024;

#[derive(Debug, Default, Clone)]
pub struct Options {
    /// `kathara lstart -F`: the devices from the folders when there is no lab.conf
    pub force_lab: bool,
    /// image -> epithet, before the defaults
    pub images: Vec<(String, String)>,
}

/// What to do to build the project.
#[derive(Debug, Default)]
pub struct Plan {
    pub verbs: Vec<String>,
    /// (machine, startup script)
    pub scripts: Vec<(String, String)>,
    pub report: Report,
}

/// Names valid for Marionnet (ocaml::identifierp) and unique in the project.
#[derive(Default)]
struct Names(Vec<String>);

impl Names {
    fn take(&mut self, wanted: &str) -> String {
        let mut base: String = wanted
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if !base.starts_with(|c: char| c.is_ascii_alphabetic()) {
            base = format!("k{base}");
        }
        let mut name = base.clone();
        let mut n = 2;
        while self.0.contains(&name) {
            name = format!("{base}_{n}");
            n += 1;
        }
        self.0.push(name.clone());
        name
    }
}

/// `mem` of Kathará (a number and b, k, m or g) in MiB.
fn mem_mib(v: &str) -> Option<i64> {
    let v = v.trim().to_ascii_lowercase();
    let (num, unit) = v.split_at(v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len()));
    // wide enough for any number of digits a size could have; beyond, it is no size
    let n: u128 = num.parse().ok()?;
    let mul: u128 = match unit {
        "b" | "" => 1,
        "k" => 1 << 10,
        "m" => 1 << 20,
        "g" => 1 << 30,
        _ => return None,
    };
    let mib = n.saturating_mul(mul).div_ceil(1 << 20);
    Some(i64::try_from(mib).unwrap_or(i64::MAX))
}

/// The guest of a device.
#[derive(Debug, PartialEq)]
enum Guest {
    /// The lab's own image, as a container.
    Same(String),
    /// Another version of it (this one).
    Version(String, String),
    /// One that stands for it.
    For(String),
    /// One that stands for it, with a name server of another version (this one).
    Bind(String, &'static str),
}

/// The installed guest for `image`: the one the user's table names; the very image, when it is
/// here as a container; the one that stands for it.
fn guest_for(image: &str, inv: &Inventory, opts: &Options) -> Option<Guest> {
    let m = &inv.machine;
    let full = images::full_reference(image.split('@').next().unwrap_or(image));
    let repository = images::repository(&full);
    let name = images::short_name(repository);
    // short or whole ("docker.io/..."), and with a version for that one alone
    let named = |entry: &str| {
        let theirs = images::full_reference(entry);
        let any_version = images::repository(entry) == entry;
        theirs == full || any_version && images::repository(&theirs) == repository
    };
    if let Some((_, e)) = opts.images.iter().find(|(i, _)| named(i)) {
        return m.exists(e).then(|| Guest::For(e.clone()));
    }
    let (containers, filesystems): (Vec<_>, Vec<_>) = m
        .filesystems
        .iter()
        .partition(|f| m.is_container(&f.epithet));
    let mut other = None;
    for f in &containers {
        let Some(i) = image_of_file(&f.path) else {
            continue;
        };
        if i == full {
            return Some(Guest::Same(f.epithet.clone()));
        }
        if images::repository(&i) == repository {
            other = Some(Guest::Version(f.epithet.clone(), images::short_name(&i)));
        }
    }
    if other.is_some() {
        return other;
    }
    let (_, word, container) = DEFAULT_IMAGES.iter().find(|(i, ..)| *i == name)?;
    let filesystems = filesystems.iter().map(|f| &f.epithet);
    let filesystem = filesystems.filter(|e| e.contains(word)).max();
    let mut containers = containers.iter().map(|f| &f.epithet);
    let e = filesystem.or_else(|| containers.find(|e| e == container))?;
    let bind = BIND[usize::from(filesystem.is_none())];
    let version = full.rsplit(':').next().unwrap_or_default();
    let same = version == "latest" || version.starts_with(bind);
    Some(match name.as_str() {
        "kathara/bind" if !same => Guest::Bind(e.clone(), bind),
        _ => Guest::For(e.clone()),
    })
}

/// The user's image table, if any.
pub fn user_images() -> Vec<(String, String)> {
    let Some(home) = std::env::var_os("HOME") else {
        return vec![];
    };
    let cfg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(home).join(".config"));
    std::fs::read_to_string(cfg.join("marionnet/kathara-images.conf"))
        .map(|t| {
            t.lines()
                .filter(|l| !l.trim().starts_with('#'))
                .filter_map(|l| l.split_once('='))
                .map(|(a, b)| (a.trim().to_string(), b.trim().to_string()))
                .collect()
        })
        .unwrap_or_default()
}

/// A script of the lab, as its device gets it.
fn script_text(file: &Path) -> String {
    if !file.is_file() {
        return String::new();
    }
    let content = files::as_on_linux(std::fs::read(file).unwrap_or_default());
    String::from_utf8_lossy(&content).into_owned() + "\n"
}

/// What a device's commands need of the kernel that Marionnet's UML kernels (6.12.95, i386
/// and x86_64) are built without: (what, the missing option).
fn kernel_needs(commands: &[String]) -> Vec<(&'static str, &'static str)> {
    let mut out = vec![];
    let any = |f: &dyn Fn(&[&str]) -> bool| {
        commands.iter().any(|c| {
            let t: Vec<&str> = c.split_whitespace().collect();
            f(&t)
        })
    };
    let after = |t: &[&str], k: &str| -> Option<String> {
        t.iter()
            .position(|x| *x == k)
            .and_then(|i| t.get(i + 1))
            .map(|x| x.to_ascii_lowercase())
    };
    let is_ip = |t: &[&str]| t.first().is_some_and(|c| *c == "ip" || c.ends_with("/ip"));
    if any(&|t| {
        is_ip(t)
            && (after(t, "mode").is_some_and(|m| ["ipip", "gre", "ip6ip6"].contains(&m.as_str()))
                || after(t, "type")
                    .is_some_and(|m| ["ipip", "gre", "gretap", "erspan"].contains(&m.as_str())))
    }) {
        out.push((
            "IP-in-IP or GRE tunnels",
            "CONFIG_NET_IPIP, CONFIG_NET_IPGRE",
        ));
    }
    if any(&|t| is_ip(t) && after(t, "type").is_some_and(|m| m == "vxlan")) {
        out.push(("VXLAN", "CONFIG_VXLAN"));
    }
    if any(&|t| {
        is_ip(t) && t.contains(&"route") && t.iter().filter(|x| **x == "nexthop").count() > 1
    }) {
        out.push(("multipath routes", "CONFIG_IP_ROUTE_MULTIPATH"));
    }
    if any(&|t| is_ip(t) && t.get(1).is_some_and(|x| *x == "rule")) {
        out.push(("policy routing (ip rule)", "CONFIG_IP_MULTIPLE_TABLES"));
    }
    out
}

/// The plan of the project for `lab`, which is in `source`.
pub fn plan(lab: &Lab, source: &Source, inv: &Inventory, opts: &Options) -> Result<Plan, String> {
    let lab_dir = &source.lab;
    let lab_name = lab.name.clone().unwrap_or_else(|| {
        std::fs::canonicalize(lab_dir)
            .ok()
            .and_then(|p| p.file_name().map(|f| f.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "lab".into())
    });
    // it goes into comments of the startup script (a folder's name may hold a newline)
    let lab_name: String = lab_name
        .chars()
        .map(|c| if c.is_control() { '_' } else { c })
        .collect();
    let mut p = Plan {
        report: Report {
            lab: lab_name.clone(),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut names = Names::default();
    let fallback = inv.machine.default_filesystem.clone();
    let fetch = |image: &str| {
        format!(
            "`{} images fetch {image}` installs the image itself, as a container",
            crate::doctor::command_name()
        )
    };
    let mut kernels_of_its_own = false;
    let (min, max) = (*MEMORY.start(), *MEMORY.end());

    // devices first: their names are the ones a student types. A name Marionnet accepts is
    // kept; the others are renamed after, so a renamed device never takes a kept one's name
    let valid = |n: &str| {
        n.starts_with(|c: char| c.is_ascii_alphabetic())
            && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    for (_, d) in &lab.devices.0 {
        if valid(&d.name) {
            names.take(&d.name);
        }
    }
    let mut machine_of: Vec<(String, String)> = vec![];
    for (key, d) in &lab.devices.0 {
        let n = if valid(&d.name) {
            d.name.clone()
        } else {
            let n = names.take(&d.name);
            p.report.renamed.push((d.name.clone(), n.clone()));
            n
        };
        machine_of.push((key.clone(), n));
    }
    let machine = |key: &str| -> &str {
        machine_of
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, m)| m.as_str())
            .unwrap()
    };

    let bridged: Vec<&String> = lab
        .devices
        .0
        .iter()
        .filter(|(_, d)| d.meta.other.get("bridged") == Some(&serde_json::Value::Bool(true)))
        .map(|(k, _)| k)
        .collect();

    for (key, d) in &lab.devices.0 {
        let m = machine(key);
        let is_bridged = bridged.contains(&key);
        let ports = d.interfaces.len() + usize::from(is_bridged);
        if ports > MAX_INTERFACES {
            return Err(format!(
                "device {} has {ports} interfaces: a Marionnet machine has at most \
                 {MAX_INTERFACES}",
                d.name
            ));
        }
        // image and memory
        let image = d
            .meta
            .other
            .get("image")
            .and_then(|v| v.as_str())
            .unwrap_or("kathara/base");
        let guest = guest_for(image, inv, opts);
        if guest.is_none() && UNSUPPORTED_IMAGES.iter().any(|u| image.starts_with(u)) {
            return Err(format!(
                "device {} runs {image}, which needs what no Marionnet guest has ({})",
                d.name,
                fetch(image)
            ));
        }
        let (level, detail, epithet) = match guest {
            Some(Guest::Same(e)) => (
                Level::Translated,
                format!("{image} -> {e}, the image itself"),
                Some(e),
            ),
            Some(Guest::Version(e, i)) => (
                Level::Approximated,
                format!("{image} -> {e}, which is {i}; {}", fetch(image)),
                Some(e),
            ),
            Some(Guest::For(e)) => (Level::Translated, format!("{image} -> {e}"), Some(e)),
            Some(Guest::Bind(e, version)) => (
                Level::Approximated,
                format!(
                    "{image} -> {e}, whose BIND is {version}: a name server with settings that \
                     are gone since (dnssec-enable, dnssec-lookaside...) does not start; {}",
                    fetch(image)
                ),
                Some(e),
            ),
            None => (
                Level::Approximated,
                format!(
                    "no installed guest stands for {image}: the default one ({}); {}",
                    fallback.as_deref().unwrap_or("none installed"),
                    fetch(image)
                ),
                fallback.clone(),
            ),
        };
        p.report.add(level, Some(&d.name), "image", detail);
        let container = epithet
            .as_deref()
            .is_some_and(|e| inv.machine.is_container(e));
        kernels_of_its_own |= !container;
        let suggested = epithet
            .as_deref()
            .and_then(|e| inv.machine.memory_suggested_of(e))
            .unwrap_or(0);
        // (an image may suggest more than a machine can have)
        let least = suggested.clamp(min, max);
        let mem = match d.meta.other.get("mem").and_then(|v| v.as_str()) {
            None => None,
            Some(v) => match mem_mib(v) {
                Some(x) if container => {
                    p.report.add(
                        Level::Approximated,
                        Some(&d.name),
                        "mem",
                        format!("{v}: a machine that is a container takes the memory it needs, without a limit"),
                    );
                    Some(x.clamp(min, max))
                }
                Some(x) if (least..=max).contains(&x) => Some(x),
                Some(x) => {
                    let y = x.clamp(least, max);
                    let image = match suggested {
                        ..=0 => String::new(),
                        s => format!(", and this image suggests {s}"),
                    };
                    p.report.add(
                        Level::Approximated,
                        Some(&d.name),
                        "mem",
                        format!(
                            "{v} ({x} MiB) is {y} MiB: a machine has {min} to {max} MiB{image}"
                        ),
                    );
                    Some(y)
                }
                None => {
                    p.report.add(
                        Level::Unsupported,
                        Some(&d.name),
                        "mem",
                        format!("`{v}` is not a size: the default memory"),
                    );
                    None
                }
            },
        };
        let mut v = format!("add machine {m} --ports={}", ports.max(1));
        if let Some(x) = mem {
            v.push_str(&format!(" --memory={x}"));
        }
        p.verbs.push(v);
        if let Some(e) = &epithet {
            p.verbs.push(format!("set {m} distrib {e}"));
            if let Some(k) = inv.machine.default_kernel_of(e) {
                p.verbs.push(format!("set {m} kernel {k}"));
            }
        }
        for i in &d.interfaces {
            if let Some(mac) = &i.mac {
                p.verbs.push(format!(
                    "ifconfig-set {m} eth{} mac-address {}",
                    i.num,
                    mac.to_ascii_lowercase()
                ));
            }
        }
        // what the startup script carries, and what it cannot
        for (k, v) in &d.meta.other.0 {
            let v = v
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| v.to_string());
            match k.as_str() {
                "image" | "mem" | "bridged" | "ipv6" => {}
                "cpus" | "shell" | "num_terms" | "entrypoint" | "args" | "privileged" => {
                    p.report.add(
                        Level::Unsupported,
                        Some(&d.name),
                        k,
                        format!("`{v}`: no Marionnet equivalent"),
                    )
                }
                _ => p.report.add(
                    Level::Unsupported,
                    Some(&d.name),
                    k,
                    format!("`{v}`: an option Kathará keeps but does not use"),
                ),
            }
        }
        for (what, n) in [
            ("port", d.meta.ports.len()),
            ("ulimit", d.meta.ulimits.0.len()),
            ("volume", d.meta.volumes.0.len()),
        ] {
            if n > 0 {
                p.report.add(
                    Level::Unsupported,
                    Some(&d.name),
                    what,
                    "no Marionnet equivalent",
                );
            }
        }
        if !d.meta.envs.0.is_empty() {
            p.report.add(
                Level::Approximated,
                Some(&d.name),
                "env",
                "exported to the lab's scripts and written to /etc/environment",
            );
        }
        // systemctl and service on an image without systemd (guignol, wheezy): the shim
        // (Kathará's own images have theirs)
        let scripts = script_text(&lab_dir.join(format!("{}.startup", d.name)))
            + &script_text(&lab_dir.join("shared.startup"));
        let asks_services = scripts
            .lines()
            .map(str::trim_start)
            .filter(|l| !l.starts_with('#'))
            .any(|l| l.contains("systemctl ") || l.contains("service "));
        if asks_services && !container && epithet.as_deref().is_some_and(|e| !e.contains("trixie"))
        {
            p.report.add(
                Level::Approximated,
                Some(&d.name),
                "systemctl",
                format!(
                    "{} has no systemd: systemctl and service are answered by a small script \
                     (Quagga started as Debian does, from /etc/quagga/daemons; other services \
                     by their /etc/init.d script)",
                    epithet.as_deref().unwrap_or("this guest")
                ),
            );
        }
        // what the lab's commands ask of the kernel, and Marionnet's UML kernels lack (a
        // container has this computer's, as in Kathará)
        let commands: Vec<String> = scripts
            .lines()
            .chain(d.meta.exec_commands.iter().map(String::as_str))
            .map(|l| l.trim().to_string())
            .filter(|l| !l.starts_with('#'))
            .collect();
        let needs = if container {
            vec![]
        } else {
            kernel_needs(&commands)
        };
        for (what, missing) in needs {
            p.report.add(
                Level::Unsupported,
                Some(&d.name),
                "kernel",
                format!(
                    "the lab's scripts use {what}, which the kernel of Marionnet's guests does \
                     not have ({missing}): those commands fail"
                ),
            );
        }
        let ipv6 = d
            .meta
            .other
            .get("ipv6")
            .and_then(|v| v.as_str())
            .and_then(|v| super::py::strtobool(v).ok())
            .unwrap_or(false);
        if ipv6 && container && !crate::container::has_ipv6() {
            p.report.add(
                Level::Unsupported,
                Some(&d.name),
                "ipv6",
                "turned off in the kernel of this computer, which is also the machine's: it has none",
            );
        }
        let packed = files::pack(lab_dir, &d.name, PAYLOAD_MAX, source.unpacked_in.as_deref())?;
        for (level, what, why) in packed.notes {
            p.report.add(level, Some(&d.name), &what, why);
        }
        if lab_dir.join("shared").is_dir() {
            p.report.add(
                Level::Approximated,
                Some(&d.name),
                "shared/",
                "copied into /shared of each device at boot: not a folder they share while running",
            );
        }
        let hosts = lab_dir.join(&d.name).join("etc/hosts").metadata();
        let dev = script::Device {
            kathara_name: &d.name,
            lab_name: &lab_name,
            interfaces: d.interfaces.len(),
            bridged: is_bridged.then_some(d.interfaces.len()),
            ipv6,
            sysctls: d
                .meta
                .sysctls
                .0
                .iter()
                .map(|(k, v)| {
                    format!(
                        "{k}={}",
                        v.as_str()
                            .map(String::from)
                            .unwrap_or_else(|| v.to_string())
                    )
                })
                .collect(),
            envs: d.meta.envs.0.clone(),
            exec_commands: d.meta.exec_commands.clone(),
            payload_base64: base64::engine::general_purpose::STANDARD.encode(&packed.tar_gz),
            has_hosts: hosts.is_ok_and(|m| m.is_file() && m.len() > 0),
        };
        p.scripts.push((m.to_string(), script::rc_script(&dev)));
    }

    // the collision domains: a cable for two members, a hub otherwise
    let mut cable = 0;
    let mut next_cable = |names: &mut Names| {
        cable += 1;
        names.take(&format!("c{cable}"))
    };
    for (_, cd) in &lab.collision_domains.0 {
        let ends: Vec<(String, String)> = lab
            .devices
            .0
            .iter()
            .flat_map(|(key, d)| {
                d.interfaces
                    .iter()
                    .filter(|i| i.cd == cd.name)
                    .map(move |i| (machine(key).to_string(), format!("eth{}", i.num)))
            })
            .collect();
        let hub_wanted = cd.ctype.as_deref() == Some("hub") || ends.len() != 2;
        match cd.ctype.as_deref() {
            Some("bridge") => p.report.add(
                Level::Approximated,
                None,
                &format!("collision domain {}", cd.name),
                "type bridge (a learning Linux bridge) becomes a hub, which floods",
            ),
            _ => p.report.add(
                Level::Translated,
                None,
                &format!("collision domain {}", cd.name),
                if hub_wanted { "a hub" } else { "a cable" },
            ),
        }
        if cd.ageing_time.is_some() || cd.group_fwd_mask.is_some() {
            p.report.add(
                Level::Unsupported,
                None,
                &format!("collision domain {}", cd.name),
                "ageing_time and group_fwd_mask: no Marionnet equivalent",
            );
        }
        if !cd.external.is_empty() {
            p.report.add(
                Level::Unsupported,
                None,
                &format!("collision domain {}", cd.name),
                "external host interfaces (lab.ext / lab.links): left out",
            );
        }
        if !hub_wanted {
            let c = next_cable(&mut names);
            // two machines: the same polarity (MDI), so a crossover cable
            p.verbs.push(format!(
                "connect {c} {}:{} {}:{} --crossover",
                ends[0].0, ends[0].1, ends[1].0, ends[1].1
            ));
            continue;
        }
        // hubs in a chain: each holds up to 14 members, its last port leads to the next one
        let base = names.take(&format!("cd_{}", cd.name));
        let per_hub = HUB_PORTS_MAX - 2;
        let chunks: Vec<&[(String, String)]> = if ends.is_empty() {
            vec![&[]]
        } else {
            ends.chunks(per_hub).collect()
        };
        let mut prev: Option<String> = None;
        for (k, chunk) in chunks.iter().enumerate() {
            let h = if k == 0 {
                base.clone()
            } else {
                names.take(&format!("{base}_{}", k + 1))
            };
            let chained = k + 1 < chunks.len();
            let ports = if chained || prev.is_some() {
                HUB_PORTS_MAX
            } else {
                chunk.len().max(Kind::Hub.port_bounds().0 as usize)
            };
            p.verbs.push(format!("add hub {h} --ports={ports}"));
            for (j, (m, port)) in chunk.iter().enumerate() {
                let c = next_cable(&mut names);
                p.verbs
                    .push(format!("connect {c} {m}:{port} {h}:port{}", j + 1));
            }
            if let Some(ph) = &prev {
                // two hubs: the same polarity (MDI-X), so a crossover cable
                let c = next_cable(&mut names);
                p.verbs.push(format!(
                    "connect {c} {ph}:port{HUB_PORTS_MAX} {h}:port{} --crossover",
                    HUB_PORTS_MAX - 1
                ));
            }
            prev = Some(h);
        }
    }

    // the bridged devices share one world gateway, as they share Docker's network in Kathará
    if !bridged.is_empty() {
        if bridged.len() > HUB_PORTS_MAX {
            return Err(format!(
                "{} bridged devices: a world gateway has {HUB_PORTS_MAX} ports",
                bridged.len()
            ));
        }
        let g = names.take("kathara_bridged");
        p.verbs.push(format!(
            "add world_gateway {g} --ports={}",
            bridged
                .len()
                .clamp(Kind::WorldGateway.port_bounds().0 as usize, HUB_PORTS_MAX)
        ));
        for (j, key) in bridged.iter().enumerate() {
            let d = lab.devices.get(key).unwrap();
            let c = next_cable(&mut names);
            p.verbs.push(format!(
                "connect {c} {}:eth{} {g}:port{}",
                machine(key),
                d.interfaces.len(),
                j + 1
            ));
        }
        p.report.add(
            Level::Approximated,
            None,
            "bridged",
            "the devices reach the host's network through a world gateway (its own addresses and \
             DHCP), not Docker's",
        );
    }

    if kernels_of_its_own {
        p.report.add(
            Level::Approximated,
            None,
            "eth42",
            "Marionnet's interface towards the host loses its address at boot, as a Kathará \
             device has none (the lab's routing would announce its network): programs of the \
             guests cannot open windows on the host's display",
        );
    }
    if lab.dependencies.as_ref().is_some_and(|d| !d.is_empty()) {
        p.report.add(
            Level::Approximated,
            None,
            "lab.dep",
            "the boot order is not enforced: the devices start together",
        );
    }
    Ok(p)
}

/// Build the project `out` (an absolute .mar path) on `server`, from `plan`; `policy` is for
/// the project open before, `work` a folder of ours.
pub fn run(
    server: &crate::control::Server,
    plan: &Plan,
    out: &Path,
    work: &Path,
    readme: &str,
    policy: Option<bool>,
    keep_open: bool,
) -> Result<(), String> {
    let done = |what: &str, r: crate::control::Reply| -> Result<(), String> {
        if r.is_ok() {
            return Ok(());
        }
        let v = r.to_value();
        let why = v.get("detail").and_then(|d| d.as_str());
        Err(format!("`{what}`: {}", why.unwrap_or("refused")))
    };
    let call = |line: &str| done(line, server.dispatch(line).0);
    done("new", server.new_project(out, policy))?;
    let result = (|| {
        for v in &plan.verbs {
            call(v)?;
        }
        for (m, text) in &plan.scripts {
            done(
                &format!("rc-set {m}"),
                server.write_script(m, None, text.clone(), true),
            )?;
        }
        let doc = work.join("kathara-lab.txt");
        std::fs::write(&doc, readme).map_err(|e| e.to_string())?;
        crate::api::import_document(&mut server.lock(), &doc)?;
        call("save")
    })();
    if !keep_open || result.is_err() {
        let _ = server.dispatch("close --no-save");
    }
    result
}

/// A lab on the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// the folder of its lab.conf
    pub lab: PathBuf,
    /// where its archive was unpacked, if it came in one
    pub unpacked_in: Option<PathBuf>,
}

/// The lab in `src`: a folder, or a .zip (the official labs are distributed so), unpacked under
/// `scratch`. In it the lab is the one folder with a lab.conf. Without any, with `force_lab`, it
/// is the folder of the devices' folders: the only one of the archive, or the archive itself.
pub fn source(src: &Path, scratch: &Path, force_lab: bool) -> Result<Source, String> {
    if src.is_dir() {
        return Ok(Source {
            lab: src.to_path_buf(),
            unpacked_in: None,
        });
    }
    if !src.exists() {
        return Err(format!("{} does not exist", src.display()));
    }
    let is_zip = src
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    if !is_zip || !src.is_file() {
        return Err(format!(
            "{} is neither a lab's folder nor a .zip of one",
            src.display()
        ));
    }
    // a lab at the root of the archive takes its name from the folder it is in
    let name = src
        .file_stem()
        .filter(|n| !["", ".", ".."].map(OsStr::new).contains(n))
        .unwrap_or(OsStr::new("lab"));
    let dest = scratch.join("unpacked").join(name);
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    // -o: of a name that is there twice, the last; no question to who is not at a terminal
    let out = std::process::Command::new("unzip")
        .args(["-q", "-o"])
        .arg(std::path::absolute(src).unwrap_or_else(|_| src.to_path_buf()))
        .arg("-d")
        .arg(&dest)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot run unzip (install it to import a .zip): {e}"))?;
    // 1 is a warning, and everything unpacked: the \ of Windows between folders, for one
    if !matches!(out.status.code(), Some(0 | 1)) {
        return Err(format!(
            "cannot unpack {}: {}",
            src.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let mut found = vec![];
    let mut stack = vec![dest.clone()];
    while let Some(d) = stack.pop() {
        if d.join("lab.conf").is_file() {
            found.push(d.clone());
        }
        stack.extend(folders_in(&d));
    }
    let lab = match found.len() {
        1 => found.remove(0),
        0 if force_lab => match &folders_in(&dest)[..] {
            [one] if !is_a_device(one) => one.clone(),
            _ => dest.clone(),
        },
        0 => return Err(format!("{} holds no lab.conf", src.display())),
        n => {
            return Err(format!(
                "{} holds {n} labs: unpack it and import the folder of one",
                src.display()
            ))
        }
    };
    Ok(Source {
        lab,
        unpacked_in: Some(dest),
    })
}

/// The folders in an unpacked one, but for links and for what a Mac adds.
fn folders_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return vec![];
    };
    entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| {
            e.file_name() != "__MACOSX" && !e.file_name().to_string_lossy().starts_with('.')
        })
        .map(|e| e.path())
        .collect()
}

/// Is this folder a device's: does it hold those of a root?
fn is_a_device(dir: &Path) -> bool {
    ["etc", "root", "home", "var", "usr", "opt", "srv", "tmp"]
        .iter()
        .any(|d| dir.join(d).is_dir())
}

/// Import the lab in `src` (a folder, or a .zip of one) as the project `out` (absolute), in a
/// session of its own (the command line).
pub fn import(src: &Path, out: &Path, opts: &Options) -> Result<Report, String> {
    if !out.is_absolute() {
        return Err(format!("{} is not an absolute path", out.display()));
    }
    let inv = std::sync::Arc::new(Inventory::discover());
    let server = crate::control::Server::new(crate::project::State::new(inv.clone()))
        .map_err(|e| format!("cannot start a session: {e}"))?;
    import_into(&server, &inv, src, out, opts, None, false)
}

/// Import into `server`: `policy` as for `new`; with `keep_open` the imported project stays open
/// (the control verb `import-kathara`), else it is closed once saved. A failed import leaves
/// no project open and no `out` behind (unless `out` was there before).
pub fn import_into(
    server: &crate::control::Server,
    inv: &std::sync::Arc<Inventory>,
    src: &Path,
    out: &Path,
    opts: &Options,
    policy: Option<bool>,
    keep_open: bool,
) -> Result<Report, String> {
    // a fresh directory of ours (random name, mode 0700), removed when dropped: on a shared
    // computer nobody else can prepare it in advance
    let scratch_dir = tempfile::Builder::new()
        .prefix("marionnet-kathara-")
        .tempdir_in(crate::model::temporary_directory())
        .map_err(|e| format!("cannot make a temporary directory: {e}"))?;
    let scratch = scratch_dir.path().to_path_buf();
    let existed = out.exists();
    let result = (|| {
        let source = source(src, &scratch, opts.force_lab)?;
        let loaded = super::load(&source.lab, opts.force_lab);
        let lab = loaded.lab.map_err(|e| {
            format!(
                "Kathará would refuse this lab too ({}): {}",
                e.class, e.message
            )
        })?;
        // every device becomes a machine, which needs a guest image (else the first `add
        // machine` fails with the model's terse "no filesystem is installed")
        if !lab.devices.0.is_empty() && inv.machine.epithets().is_empty() {
            return Err(format!(
                "no guest image is installed, so the lab's devices cannot become machines: \
                 run `{} images fetch` first",
                crate::doctor::command_name()
            ));
        }
        let plan = plan(&lab, &source, inv, opts)?;
        let mut readme = plan.report.text();
        readme.push_str("\nFrom the lab's lab.conf:\n");
        for (k, v) in [
            ("description", &lab.description),
            ("version", &lab.version),
            ("author", &lab.author),
            ("email", &lab.email),
            ("web", &lab.web),
        ] {
            if let Some(v) = v {
                readme.push_str(&format!("  {k}: {v}\n"));
            }
        }
        for w in &loaded.warnings {
            readme.push_str(&format!("  Kathará's warning: {w}\n"));
        }
        run(server, &plan, out, &scratch, &readme, policy, keep_open)?;
        Ok(plan.report)
    })();
    drop(scratch_dir);
    if result.is_err() && !existed {
        let _ = std::fs::remove_file(out);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_gets_its_own_image_or_the_guest_that_stands_for_it() {
        use crate::inventory::Filesystem;
        let d = tempfile::tempdir().unwrap();
        let guest = |epithet: &str, image: Option<&str>| {
            let path = d.path().join(epithet);
            std::fs::write(&path, image.unwrap_or_default()).unwrap();
            let kernel = image.map_or("6.12.95", |_| crate::container::KERNEL);
            Filesystem {
                epithet: epithet.into(),
                path,
                supported_kernels: vec![kernel.into()],
                ..Default::default()
            }
        };
        let inventory = |guests: Vec<Filesystem>| {
            let mut inv = Inventory::default();
            inv.machine.filesystems = guests;
            inv
        };
        let uml = || vec![guest("trixie-1", None), guest("guignol-1", None)];
        let containers = || {
            vec![
                guest("kathara-base", Some("docker.io/kathara/base:latest")),
                guest("kathara-frr", Some("docker.io/kathara/frr:9")),
                guest("kathara-quagga", Some("docker.io/kathara/quagga:latest")),
                guest("kathara-p4", Some("docker.io/kathara/p4:latest")),
            ]
        };
        let opts = Options::default();
        let found = |i: &str, inv: &Inventory| guest_for(i, inv, &opts);
        let stands = |e: &str| Some(Guest::For(e.to_string()));

        let inv = inventory(uml());
        assert_eq!(found("kathara/frr:9", &inv), stands("trixie-1"));
        assert_eq!(found("kathara/quagga@sha256:0", &inv), stands("guignol-1"));
        assert_eq!(found("kathara/p4", &inv), None);
        assert_eq!(
            found("kathara/bind:9.11.5", &inv),
            Some(Guest::Bind("trixie-1".into(), "9.20"))
        );

        let inv = inventory(uml().into_iter().chain(containers()).collect());
        assert_eq!(
            found("kathara/frr:9", &inv),
            Some(Guest::Same("kathara-frr".into()))
        );
        assert_eq!(
            found("kathara/frr", &inv),
            Some(Guest::Version("kathara-frr".into(), "kathara/frr:9".into()))
        );
        // (once it is fetched, as the report says)
        let latest = guest("kathara-frr-latest", Some("docker.io/kathara/frr:latest"));
        let both = inventory(containers().into_iter().chain([latest]).collect());
        for (image, epithet) in [
            ("kathara/frr:9", "kathara-frr"),
            ("kathara/frr", "kathara-frr-latest"),
        ] {
            assert_eq!(found(image, &both), Some(Guest::Same(epithet.into())));
        }
        assert_eq!(
            found("kathara/p4", &inv),
            Some(Guest::Same("kathara-p4".into()))
        );
        assert_eq!(found("kathara/core", &inv), stands("trixie-1"));

        let inv = inventory(containers());
        assert_eq!(found("kathara/core", &inv), stands("kathara-base"));
        assert_eq!(found("kathara/bind", &inv), stands("kathara-base"));
        assert_eq!(found("kathara/bind:9.18", &inv), stands("kathara-base"));
        assert_eq!(
            found("kathara/bind:9.11.5", &inv),
            Some(Guest::Bind("kathara-base".into(), "9.18"))
        );
        assert_eq!(found("debian:13", &inv), None);
        let mine = |entry: &str, image: &str| {
            let opts = Options {
                images: vec![(entry.into(), "kathara-frr".into())],
                ..Default::default()
            };
            guest_for(image, &inv, &opts) == stands("kathara-frr")
        };
        for entry in ["kathara/core", "docker.io/kathara/core"] {
            for image in ["kathara/core", "kathara/core:2", "docker.io/kathara/core"] {
                assert!(mine(entry, image), "{entry} for {image}");
            }
        }
        assert!(mine("kathara/core:2", "docker.io/kathara/core:2"));
        assert!(!mine("kathara/core:2", "kathara/core"));
        assert!(!mine("ghcr.io/kathara/core", "kathara/core"));
    }

    #[test]
    fn a_container_asked_for_ipv6_is_reported_where_this_computer_has_none() {
        let d = tempfile::tempdir().unwrap();
        let conf = "pc1[0]=\"A\"\npc1[image]=\"kathara/base\"\npc1[ipv6]=\"True\"\n\
                    pc2[0]=\"A\"\npc2[image]=\"kathara/base\"\n";
        std::fs::write(d.path().join("lab.conf"), conf).unwrap();
        let image = d.path().join("machine-kathara-base");
        std::fs::write(&image, "docker.io/kathara/base:latest").unwrap();
        let mut inv = Inventory::default();
        inv.machine.filesystems = vec![crate::inventory::Filesystem {
            epithet: "kathara-base".into(),
            path: image,
            supported_kernels: vec![crate::container::KERNEL.into()],
            ..Default::default()
        }];
        let lab = super::super::load(d.path(), false).lab.unwrap();
        let here = Source {
            lab: d.path().into(),
            unpacked_in: None,
        };
        let p = plan(&lab, &here, &inv, &Options::default()).unwrap();
        let told: Vec<_> = p.report.items.iter().filter(|i| i.what == "ipv6").collect();
        if crate::container::has_ipv6() {
            assert!(told.is_empty());
        } else {
            assert_eq!(told.len(), 1);
            assert_eq!(told[0].device.as_deref(), Some("pc1"));
        }
        let script = |m: &str| &p.scripts.iter().find(|(n, _)| n == m).unwrap().1;
        assert!(script("pc1").contains("net.ipv6.conf.eth0.forwarding=1"));
        assert!(script("pc2").contains("net.ipv6.conf.eth0.disable_ipv6=1"));
    }

    /// What is not a file is not waited for: a pipe has something to say only when somebody
    /// writes in it.
    #[test]
    fn a_pipe_is_not_a_lab() {
        let d = tempfile::tempdir().unwrap();
        let pipe = |name: &str| {
            let p = d.path().join(name);
            let made = std::process::Command::new("mkfifo").arg(&p).status();
            assert!(made.unwrap().success());
            p
        };
        let refused = source(&pipe("lab.zip"), d.path(), false).unwrap_err();
        assert!(refused.contains("neither a lab's folder nor a .zip"));
        pipe("lab.conf");
        let refused = super::super::load(d.path(), false).lab.unwrap_err();
        assert_eq!(refused.message, "Cannot open lab.conf file.");
    }

    #[test]
    fn what_the_guests_kernel_lacks_is_found_in_the_commands() {
        let c = |v: &[&str]| -> Vec<&'static str> {
            kernel_needs(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>())
                .into_iter()
                .map(|(w, _)| w)
                .collect()
        };
        assert_eq!(
            c(&["ip tunnel add r1r2 mode ipip remote 2.2.2.2 local 1.1.1.1 ttl 10"]),
            ["IP-in-IP or GRE tunnels"]
        );
        assert_eq!(
            c(&["ip link add vx0 type vxlan id 10 dstport 4789"]),
            ["VXLAN"]
        );
        assert_eq!(
            c(&["ip route add 10.0.0.0/8 nexthop via 1.1.1.1 nexthop via 2.2.2.2"]),
            ["multipath routes"]
        );
        assert_eq!(
            c(&["ip rule add from 10.0.0.0/8 table 10"]),
            ["policy routing (ip rule)"]
        );
        assert!(c(&[
            "ip tunnel add t0 mode sit remote 1.1.1.1",
            "ip route add default via 10.0.0.1",
            "ip address add 10.0.0.2/24 dev eth0"
        ])
        .is_empty());
    }

    #[test]
    fn a_huge_memory_size_is_capped_not_overflowed() {
        assert_eq!(mem_mib("99999999999g"), Some(99999999999 * 1024));
        assert_eq!(mem_mib("99999999999999999999999999999g"), Some(i64::MAX));
        assert_eq!(mem_mib("9".repeat(60).as_str()), None);
        assert_eq!(mem_mib("1b"), Some(1));
    }

    #[test]
    fn the_memory_is_what_a_machine_can_have_whatever_its_image_suggests() {
        let d = tempfile::tempdir().unwrap();
        let here = Source {
            lab: d.path().into(),
            unpacked_in: None,
        };
        for (asked, suggested, given, told) in [
            ("256m", 192, 256, None),
            (
                "64m",
                192,
                192,
                Some("8 to 1024 MiB, and this image suggests 192"),
            ),
            ("2g", 192, 1024, Some("2g (2048 MiB) is 1024 MiB")),
            ("4m", 0, 8, Some("a machine has 8 to 1024 MiB")),
            ("64m", 2048, 1024, Some("this image suggests 2048")),
            ("4g", 2048, 1024, Some("this image suggests 2048")),
            ("1g", 2048, 1024, None),
        ] {
            let conf = format!("pc1[0]=\"A\"\npc1[mem]=\"{asked}\"\n");
            std::fs::write(d.path().join("lab.conf"), conf).unwrap();
            let mut inv = Inventory::default();
            inv.machine.filesystems = vec![crate::inventory::Filesystem {
                epithet: "debian-trixie-1".into(),
                supported_kernels: vec!["6.12.95".into()],
                memory_suggested: Some(suggested),
                ..Default::default()
            }];
            let lab = super::super::load(d.path(), false).lab.unwrap();
            let p = plan(&lab, &here, &inv, &Options::default()).unwrap();
            let add = format!("add machine pc1 --ports=1 --memory={given}");
            assert!(
                p.verbs.contains(&add),
                "{asked}, {suggested}: {:?}",
                p.verbs
            );
            let mut items = p.report.items.iter().filter(|i| i.what == "mem");
            let said = items.next().map(|i| i.detail.as_str());
            assert_eq!(said.is_some(), told.is_some(), "{said:?}");
            assert!(
                said.unwrap_or_default().contains(told.unwrap_or_default()),
                "{said:?}"
            );
        }
    }

    #[test]
    fn names_are_made_valid_and_unique() {
        let mut n = Names::default();
        assert_eq!(n.take("pc1"), "pc1");
        assert_eq!(n.take("1r"), "k1r");
        assert_eq!(n.take("_y"), "k_y");
        assert_eq!(n.take("pc1"), "pc1_2");
        assert_eq!(n.take("cd_città"), "cd_citt_");
    }

    #[test]
    fn memory_sizes() {
        assert_eq!(mem_mib("128m"), Some(128));
        assert_eq!(mem_mib("1g"), Some(1024));
        assert_eq!(mem_mib("1536k"), Some(2));
        assert_eq!(mem_mib("x"), None);
        assert_eq!(mem_mib("12t"), None);
    }
}
