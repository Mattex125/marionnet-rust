// Kathará network scenarios (labs): reading them exactly as Kathará 3.9.0 reads them.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
//! A Kathará lab is a folder: `lab.conf` (devices, their interfaces on collision domains,
//! their options), optionally `lab.dep` (boot order), `lab.links` (collision domain types
//! and options), `lab.ext` (host interfaces), and the devices' folders and scripts.
//!
//! This module reads one exactly as `kathara lstart` does, up to the integrity check of the
//! deploy: the same accepted inputs, the same warnings, the same errors (Python exception
//! class and message, line numbers included). That is checked by the K1 cases of the suite
//! against Kathará's own parsers (`crates/oracle-harness/kathara/dump_model.py`), whose
//! canonical JSON [`canonical`] reproduces. Python's own rules (`\w`, `int()`, `strip()`,
//! the UTF-8 errors) are in [`py`].

pub mod depgen;
pub mod files;
pub mod import;
pub mod py;
pub mod script;

use depgen::Dict;
use py::Nat;
use serde_json::{json, Map, Value};
use std::path::Path;

/// A Kathará error: the Python exception class, and its message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KError {
    pub class: &'static str,
    pub message: String,
}

fn err<T>(class: &'static str, message: impl Into<String>) -> Result<T, KError> {
    Err(KError {
        class,
        message: message.into(),
    })
}

#[derive(Debug, Clone)]
pub struct Interface {
    pub num: Nat,
    pub cd: String,
    pub mac: Option<String>,
}

/// A device's options, as Kathará's `Machine.meta`.
#[derive(Debug, Clone, Default)]
pub struct Meta {
    pub exec_commands: Vec<String>,
    /// net.* sysctls: an int when the value reads as one, else the text
    pub sysctls: Dict<Value>,
    pub envs: Dict<String>,
    /// (host port, protocol) -> guest port
    pub ports: Vec<((i128, String), i128)>,
    pub ulimits: Dict<(i128, i128)>,
    /// absolute host path -> (guest path, mode)
    pub volumes: Dict<(String, String)>,
    /// every other option: `privileged`/`bridged` as booleans, the rest as written
    pub other: Dict<Value>,
}

#[derive(Debug, Clone)]
pub struct Device {
    /// the name (the key it was created under, stripped)
    pub name: String,
    pub interfaces: Vec<Interface>,
    pub meta: Meta,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct External {
    pub interface: String,
    pub vlan: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct CollisionDomain {
    pub name: String,
    pub members: Vec<String>,
    /// bridge, hub or p2p; None is Kathará's default (its network plugin's: a VDE hub)
    pub ctype: Option<String>,
    pub external: Vec<External>,
    pub ageing_time: Option<u64>,
    pub group_fwd_mask: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct Lab {
    pub name: Option<String>,
    pub description: Option<String>,
    pub version: Option<String>,
    pub author: Option<String>,
    pub email: Option<String>,
    pub web: Option<String>,
    /// by the key they were created under, in creation order (lab.dep may reorder them)
    pub devices: Dict<Device>,
    pub collision_domains: Dict<CollisionDomain>,
    /// the boot order of lab.dep (flattened), if it gave one
    pub dependencies: Option<Vec<String>>,
}

pub const RESERVED_NAMES: &[&str] = &["shared", "_test"];
const LAB_METADATA: &[&str] = &[
    "LAB_NAME",
    "LAB_DESCRIPTION",
    "LAB_VERSION",
    "LAB_AUTHOR",
    "LAB_EMAIL",
    "LAB_WEB",
];
const VOLUME_MODES: &[&str] = &["ro", "rw", "rx"];

/// What reading a lab gives: the lab or the error, and the warnings logged on the way.
pub struct Outcome {
    pub lab: Result<Lab, KError>,
    pub warnings: Vec<String>,
}

/// Read the lab in `dir` as `kathara lstart` does (`force_lab`: lstart's `-F`, devices from
/// the folders when there is no lab.conf), with the integrity check of the deploy.
pub fn load(dir: &Path, force_lab: bool) -> Outcome {
    let mut warnings = vec![];
    let lab = load_inner(dir, force_lab, &mut warnings);
    Outcome { lab, warnings }
}

fn load_inner(dir: &Path, force_lab: bool, warn: &mut Vec<String>) -> Result<Lab, KError> {
    let mut lab = match parse_lab_conf(dir, warn) {
        Ok(l) => l,
        Err(e) if e.class == "OSError" && force_lab => parse_folders(dir)?,
        Err(e) => return Err(e),
    };
    if let Some(deps) = parse_lab_dep(dir, warn)? {
        lab.dependencies = Some(deps.clone());
        if !deps.is_empty() {
            apply_dependencies(&mut lab, &deps);
        }
    }
    if lab.devices.0.is_empty() {
        return err(
            "EmptyLabError",
            "No devices in the current network scenario.",
        );
    }
    let link_metas = parse_lab_links(dir, warn)?;
    // lab.links' options but `external`, which joins lab.ext's below
    for (name, metas) in &link_metas.0 {
        let Some(cd) = lab.collision_domains.0.iter_mut().find(|(k, _)| k == name) else {
            return err(
                "LinkNotFoundError",
                format!("Collision domain {name} not found in network scenario collision domains."),
            );
        };
        for m in &metas.0 {
            match m {
                (_, LinkMeta::External(_)) => {}
                (k, v) => link_add_meta(&mut cd.1, k, v)?,
            }
        }
    }
    let ext = match parse_lab_ext(dir, warn) {
        Ok(e) => {
            warn.push(
                "`lab.ext` is deprecated and will be removed in future versions. Migrate to \
                 `lab.links`."
                    .into(),
            );
            e
        }
        Err(e) if e.class == "FileNotFoundError" => Dict::default(),
        Err(e) => return Err(e),
    };
    let mut link_ext: Dict<Vec<External>> = Dict::default();
    for (name, metas) in &link_metas.0 {
        for (_, v) in &metas.0 {
            if let LinkMeta::External(x) = v {
                link_ext.set(name, x.clone());
            }
        }
    }
    let mut duplicated: Vec<&String> = link_ext
        .0
        .iter()
        .map(|(k, _)| k)
        .filter(|k| ext.get(k).is_some())
        .collect();
    if !duplicated.is_empty() {
        duplicated.sort();
        let names: Vec<String> = duplicated.iter().map(|k| format!("`{k}`")).collect();
        return err(
            "ValueError",
            format!(
                "Collision domains {} are defined in both `lab.links` and `lab.ext`.",
                names.join(", ")
            ),
        );
    }
    // {**ext, **link_ext}: lab.ext's order, then lab.links' new ones
    let mut externals = ext.clone();
    for (k, v) in link_ext.0 {
        externals.set(&k, v);
    }
    for (name, links) in &externals.0 {
        let Some(cd) = lab.collision_domains.0.iter_mut().find(|(k, _)| k == name) else {
            return err(
                "LinkNotFoundError",
                format!("Collision domain {name} not found in network scenario collision domains."),
            );
        };
        cd.1.external.extend(links.iter().cloned());
    }
    check_integrity(&mut lab, true)?;
    Ok(lab)
}

// ---- lab.conf -------------------------------------------------------------------------------

/// The parts of a `NAME[ARG]=VALUE` line (lab.conf, lab.links), as their regular expression
/// `^NAME\[(\w+)\]=(["']?)([^"']+)\2(\s+#.*)?$` matches it (fullmatch, on the stripped line).
/// `ascii_name`: lab.conf's `[A-Za-z0-9_]{1,30}`, else lab.links' `\w+`.
fn match_assignment(s: &str, ascii_name: bool) -> Option<(&str, &str, &str)> {
    let open = s.find('[')?;
    let name = &s[..open];
    let name_ok = if ascii_name {
        (1..=30).contains(&name.len())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    } else {
        !name.is_empty() && name.chars().all(py::is_word)
    };
    if !name_ok {
        return None;
    }
    let rest = &s[open + 1..];
    let close = rest.find(']')?;
    let arg = &rest[..close];
    if arg.is_empty() || !arg.chars().all(py::is_word) {
        return None;
    }
    let r = rest[close + 1..].strip_prefix('=')?;
    let is_quote = |c: char| c == '"' || c == '\'';
    let comment_ok = |t: &str| {
        // (\s+#.*)? then the end: nothing, or whitespace then `#` (`.` takes all but \n)
        if t.is_empty() {
            return true;
        }
        let after = t.trim_start_matches(py::is_space);
        after.len() < t.len() && after.starts_with('#') && !after.contains('\n')
    };
    let first = r.chars().next()?;
    if is_quote(first) {
        let body = &r[first.len_utf8()..];
        let end = body.find(is_quote)?;
        if end == 0 || !body[end..].starts_with(first) {
            return None;
        }
        let tail = &body[end + first.len_utf8()..];
        return comment_ok(tail).then_some((name, arg, &body[..end]));
    }
    // unquoted: the longest value with no quote after which the rest is a comment
    let limit = r.find(is_quote).unwrap_or(r.len());
    let mut cuts: Vec<usize> = r[..limit].char_indices().map(|(i, _)| i).skip(1).collect();
    cuts.push(limit);
    cuts.into_iter()
        .rev()
        .find(|&k| comment_ok(&r[k..]))
        .map(|k| (name, arg, &r[..k]))
}

fn read_file(dir: &Path, file: &str) -> Result<Option<Vec<u8>>, KError> {
    let p = dir.join(file);
    if !p.exists() {
        return Ok(None);
    }
    // (Kathará waits for what a pipe will say, and reads a device without end)
    let is_empty = || std::fs::canonicalize(&p).is_ok_and(|p| p == Path::new("/dev/null"));
    if !p.is_file() && !is_empty() {
        return err("OSError", format!("Cannot open {file} file."));
    }
    std::fs::read(&p)
        .map(Some)
        .or_else(|_| err("OSError", format!("Cannot open {file} file.")))
}

fn unicode_error(m: String) -> KError {
    KError {
        class: "UnicodeDecodeError",
        message: m,
    }
}

fn parse_lab_conf(dir: &Path, warn: &mut Vec<String>) -> Result<Lab, KError> {
    // relative volume paths are made absolute from the lab's folder (dump_model.py runs
    // there, as a student runs `kathara lstart`)
    let base = std::fs::canonicalize(dir)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| dir.display().to_string());
    let Some(bytes) = read_file(dir, "lab.conf")? else {
        return err("OSError", "No lab.conf in given directory.");
    };
    if bytes.is_empty() {
        return err("OSError", "lab.conf file is empty.");
    }
    let mut lab = Lab::default();
    for (i, raw) in py::lines(&bytes).into_iter().enumerate() {
        let n = i + 1;
        let line = py::decode(raw).map_err(unicode_error)?;
        let stripped = py::strip(line);
        if let Some((key, arg, value)) = match_assignment(stripped, true) {
            let key = py::strip(key);
            let arg = py::strip(arg);
            let is_device = key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            if !is_device {
                return err(
                    "SyntaxError",
                    format!(
                        "In lab.conf - Line {n}: Invalid device name `{key}`. Device names must \
                         contain 1 to 30 lowercase letters, digits, or underscores."
                    ),
                );
            }
            if RESERVED_NAMES.contains(&key) {
                return err(
                    "ValueError",
                    format!(
                        "In lab.conf - Line {n}: `{key}` is a reserved name, you can not use it \
                         for a device."
                    ),
                );
            }
            match py::nat(arg) {
                Some(num) => {
                    let (cd, mac) = parse_cd_mac(value).map_err(|m| KError {
                        class: "SyntaxError",
                        message: format!("In lab.conf - Line {n}: {m}"),
                    })?;
                    if cd.is_empty() || !cd.chars().all(py::is_word) {
                        return err(
                            "SyntaxError",
                            format!(
                                "In lab.conf - Line {n}: Collision domain `{value}` contains \
                                 non-alphanumeric characters."
                            ),
                        );
                    }
                    connect(&mut lab, key, cd, num, mac)?;
                }
                None => {
                    if add_meta(&mut lab, key, arg, value, &base)?.is_some() {
                        warn.push(format!(
                            "In lab.conf - Line {n}: Device `{key}` already has a value assigned \
                             to meta `{arg}`. Previous value has been overwritten with `{value}`."
                        ));
                    }
                }
            }
        } else if !line.starts_with('#') && !stripped.is_empty() {
            let Some(meta) = LAB_METADATA
                .iter()
                .find(|m| line.starts_with(&format!("{m}=")))
            else {
                return err("SyntaxError", format!("In lab.conf - Line {n}: `{line}`."));
            };
            let parts: Vec<&str> = line.split('=').collect();
            if parts.len() != 2 {
                return err("ValueError", "too many values to unpack (expected 2)");
            }
            let v = py::strip(&parts[1].replace(['"', '\''], "")).to_string();
            match *meta {
                "LAB_NAME" => lab.name = Some(v),
                "LAB_DESCRIPTION" => lab.description = Some(v),
                "LAB_VERSION" => lab.version = Some(v),
                "LAB_AUTHOR" => lab.author = Some(v),
                "LAB_EMAIL" => lab.email = Some(v),
                _ => lab.web = Some(v),
            }
        }
    }
    check_integrity(&mut lab, false)?;
    Ok(lab)
}

/// utils.parse_cd_mac_address: `CD` or `CD/MAC`.
fn parse_cd_mac(value: &str) -> Result<(&str, Option<&str>), String> {
    if !value.contains('/') {
        return Ok((value, None));
    }
    let parts: Vec<&str> = value.split('/').filter(|x| !x.is_empty()).collect();
    if parts.len() != 2 {
        return Err(format!("Invalid interface definition: `{value}`."));
    }
    Ok((parts[0], Some(parts[1])))
}

/// Lab.get_or_new_machine: a device's name is checked (stripped) when it is created.
fn device<'a>(lab: &'a mut Lab, key: &str) -> Result<&'a mut Device, KError> {
    if lab.devices.get(key).is_none() {
        let name = py::strip(key);
        let ok = (1..=30).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !ok {
            return err("SyntaxError", format!("Invalid device name `{name}`."));
        }
        lab.devices.set(
            key,
            Device {
                name: name.to_string(),
                interfaces: vec![],
                meta: Meta::default(),
            },
        );
    }
    Ok(lab
        .devices
        .0
        .iter_mut()
        .find(|(k, _)| k == key)
        .map(|(_, d)| d)
        .unwrap())
}

fn is_mac(m: &str) -> bool {
    let b = m.as_bytes();
    b.len() == 17
        && b.iter().enumerate().all(|(i, c)| {
            if i % 3 == 2 {
                *c == b':'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

/// Lab.connect_machine_to_link and Machine.add_interface.
fn connect(lab: &mut Lab, key: &str, cd: &str, num: Nat, mac: Option<&str>) -> Result<(), KError> {
    device(lab, key)?;
    if lab.collision_domains.get(cd).is_none() {
        lab.collision_domains.set(
            cd,
            CollisionDomain {
                name: cd.to_string(),
                ..Default::default()
            },
        );
    }
    let dev = lab.devices.get(key).unwrap();
    let name = dev.name.clone();
    if dev.interfaces.iter().any(|i| i.num == num) {
        return err(
            "MachineCollisionDomainError",
            format!("Interface {num} already set on device `{name}`."),
        );
    }
    let link = lab.collision_domains.get(cd).unwrap();
    if link.members.contains(&name) {
        return err(
            "MachineCollisionDomainError",
            format!("Device `{name}` is already connected to collision domain `{cd}`."),
        );
    }
    if link.ctype.as_deref() == Some("p2p") && link.members.len() >= 2 {
        return err(
            "MachineCollisionDomainError",
            format!(
                "Cannot connect device `{name}` to point-to-point collision domain `{cd}`, it \
                 already has two endpoints."
            ),
        );
    }
    if let Some(m) = mac {
        if !is_mac(m) {
            return err(
                "InterfaceMacAddressError",
                format!("MAC address {m} on interface `{num}` of device `{name}` is invalid."),
            );
        }
    }
    lab.devices
        .0
        .iter_mut()
        .find(|(k, _)| k == key)
        .unwrap()
        .1
        .interfaces
        .push(Interface {
            num,
            cd: cd.to_string(),
            mac: mac.map(String::from),
        });
    lab.collision_domains
        .0
        .iter_mut()
        .find(|(k, _)| k == cd)
        .unwrap()
        .1
        .members
        .push(name);
    Ok(())
}

fn option_error(m: String) -> KError {
    KError {
        class: "MachineOptionError",
        message: m,
    }
}

fn value_error(m: String) -> KError {
    KError {
        class: "ValueError",
        message: m,
    }
}

/// Machine.add_meta: the option, and whether it replaced a value (Kathará then warns).
fn add_meta(
    lab: &mut Lab,
    key: &str,
    name: &str,
    value: &str,
    base: &str,
) -> Result<Option<()>, KError> {
    let dev = device(lab, key)?;
    let dname = dev.name.clone();
    let m = &mut dev.meta;
    let was = |b: bool| if b { Some(()) } else { None };
    match name {
        "privileged" | "bridged" => {
            let b = py::strtobool(value).map_err(value_error)?;
            let old = m.other.get(name).is_some();
            m.other.set(name, Value::Bool(b));
            Ok(was(old))
        }
        "exec" => {
            m.exec_commands.push(value.to_string());
            Ok(None)
        }
        "sysctl" => {
            let Some((k, v)) = sysctl_parts(value) else {
                return Err(option_error(format!(
                    "Invalid sysctl value (`{value}`) on `{dname}`, missing `=` or value not in \
                     `net.` namespace."
                )));
            };
            let k = py::strip(k);
            let v = py::strip(v);
            let digits = py::lstrip_char(v, '-');
            let val = if !digits.is_empty() && digits.chars().all(py::is_numeric) {
                match py::int(v) {
                    Some((neg, n)) => {
                        let x: i64 = n
                            .as_u64()
                            .and_then(|u| i64::try_from(u).ok())
                            .ok_or_else(|| value_error(py::int_error(v)))?;
                        json!(if neg { -x } else { x })
                    }
                    None => return Err(value_error(py::int_error(v))),
                }
            } else {
                json!(v)
            };
            let old = m.sysctls.get(k).is_some();
            m.sysctls.set(k, val);
            Ok(was(old))
        }
        "env" => {
            let Some((k, v)) = value.split_once('=') else {
                return Err(option_error(format!(
                    "Invalid env value (`{value}`) on `{dname}`."
                )));
            };
            if k.is_empty() || !k.chars().all(py::is_word) || v.contains('\n') {
                return Err(option_error(format!(
                    "Invalid env value (`{value}`) on `{dname}`."
                )));
            }
            let old = m.envs.get(k).is_some();
            m.envs.set(py::strip(k), py::strip(v).to_string());
            Ok(was(old))
        }
        "ulimit" => {
            // the message names `name`, the option, not the device: Kathará's own slip
            let bad = || option_error(format!("Invalid ulimit value (`{value}`) on `{name}`."));
            let (k, nums) = value.split_once('=').ok_or_else(bad)?;
            if k.is_empty() || !k.chars().all(py::is_word) {
                return Err(bad());
            }
            let signed = |t: &str| -> Option<i128> {
                let (neg, d) = match t.strip_prefix('-') {
                    Some(d) => (true, d),
                    None => (false, t),
                };
                if d.is_empty() || !d.chars().all(py::is_decimal) {
                    return None;
                }
                let n: i128 = py::nat(d)?.to_string().parse().ok()?;
                Some(if neg { -n } else { n })
            };
            let (soft, hard) = match nums.split_once(':') {
                Some((s, h)) => (signed(s).ok_or_else(bad)?, signed(h).ok_or_else(bad)?),
                None => {
                    let s = signed(nums).ok_or_else(bad)?;
                    (s, s)
                }
            };
            if soft < -1 || hard < -1 {
                return Err(option_error(format!(
                    "Invalid ulimit value (`{value}`) on `{name}`. Values must be >= -1."
                )));
            }
            if soft == -1 && hard != -1 {
                return Err(option_error(format!(
                    "Invalid ulimit value (`{value}`) on `{name}`. Soft limit (-1) cannot be \
                     greater than hard limit ({hard})."
                )));
            }
            let soft = if soft != -1 && hard == -1 {
                soft
            } else {
                soft.min(hard)
            };
            let old = m.ulimits.get(k).is_some();
            m.ulimits.set(k, (soft, hard));
            Ok(was(old))
        }
        "port" => {
            let unpack = |parts: Vec<&str>| -> Result<(String, String), KError> {
                match parts.len() {
                    2 => Ok((parts[0].to_string(), parts[1].to_string())),
                    n if n > 2 => Err(value_error("too many values to unpack (expected 2)".into())),
                    n => Err(value_error(format!(
                        "not enough values to unpack (expected 2, got {n})"
                    ))),
                }
            };
            let (ports, protocol) = if value.contains('/') {
                unpack(value.split('/').collect())?
            } else {
                (value.to_string(), "tcp".to_string())
            };
            let (host, guest) = if ports.contains(':') {
                unpack(ports.split(':').collect())?
            } else {
                ("3000".to_string(), ports)
            };
            let protocol = py::lower(&protocol);
            if !["tcp", "udp", "sctp"].contains(&protocol.as_str()) {
                return Err(option_error(format!(
                    "Port protocol value not valid on `{dname}`."
                )));
            }
            let pint = |t: &str| -> Option<i128> {
                let (neg, n) = py::int(t)?;
                let n: i128 = n.to_string().parse().ok()?;
                Some(if neg { -n } else { n })
            };
            let not_valid = || option_error(format!("Port value not valid on `{dname}`."));
            let h = pint(&host).ok_or_else(not_valid)?;
            let key = (h, protocol);
            let old = m.ports.iter().any(|(k, _)| *k == key);
            let g = pint(&guest).ok_or_else(not_valid)?;
            match m.ports.iter_mut().find(|(k, _)| *k == key) {
                Some(e) => e.1 = g,
                None => m.ports.push((key, g)),
            }
            Ok(was(old))
        }
        "volume" => {
            let values: Vec<&str> = value.split('|').filter(|x| !x.is_empty()).collect();
            let (host, guest, mode) = match values.len() {
                3 => (values[0], values[1], values[2]),
                2 => (values[0], values[1], "ro"),
                _ => {
                    return Err(option_error(format!(
                        "The volume specified `{value}` is not in a valid format: \
                         <host_path>|<guest_path>|[<mode>]"
                    )))
                }
            };
            if !VOLUME_MODES.contains(&mode) {
                return Err(option_error(format!(
                    "Invalid volume mode `{mode}` on `{host}` mount. Allowed values are {}. ",
                    VOLUME_MODES.join(", ")
                )));
            }
            let k = py::abspath(host, base);
            let old = m.volumes.get(&k).is_some();
            m.volumes.set(&k, (guest.to_string(), mode.to_string()));
            Ok(was(old))
        }
        _ => {
            let old = m.other.get(name).is_some();
            m.other.set(name, json!(value));
            Ok(was(old))
        }
    }
}

/// `^(net\.([\w-]+\.)+[\w-]+)=([^=]*)$`
fn sysctl_parts(v: &str) -> Option<(&str, &str)> {
    let (k, val) = v.split_once('=')?;
    if val.contains('=') || val.contains('\n') {
        return None;
    }
    let rest = k.strip_prefix("net.")?;
    let segs: Vec<&str> = rest.split('.').collect();
    let seg_ok = |s: &&str| !s.is_empty() && s.chars().all(|c| py::is_word(c) || c == '-');
    (segs.len() >= 2 && segs.iter().all(seg_ok)).then_some((k, val))
}

/// Lab.check_integrity: interfaces numbered from 0 without gaps (and sorted), and the rules
/// of the collision domains (`strict`: exactly two ends for a p2p one).
fn check_integrity(lab: &mut Lab, strict: bool) -> Result<(), KError> {
    for (_, d) in lab.devices.0.iter_mut() {
        d.interfaces.sort_by(|a, b| a.num.cmp(&b.num));
        for (i, iface) in d.interfaces.iter().enumerate() {
            if iface.num != Nat::from_u64(i as u64) {
                return err(
                    "NonSequentialMachineInterfaceError",
                    format!("Interface `{i}` missing on device `{}`.", d.name),
                );
            }
        }
    }
    for (_, l) in &lab.collision_domains.0 {
        if l.ctype.as_deref() == Some("p2p") {
            if !l.external.is_empty() {
                return err(
                    "LinkInvalidError",
                    format!(
                        "Point-to-point collision domain `{}` cannot have external interfaces.",
                        l.name
                    ),
                );
            }
            if l.members.len() > 2 || (strict && l.members.len() != 2) {
                return err(
                    "LinkInvalidError",
                    format!(
                        "Point-to-point collision domain `{}` must have exactly two endpoints, \
                         found {}.",
                        l.name,
                        l.members.len()
                    ),
                );
            }
        }
        if l.ctype.as_deref() != Some("bridge")
            && (l.ageing_time.is_some() || l.group_fwd_mask.is_some())
        {
            return err(
                "LinkInvalidError",
                format!(
                    "`ageing_time` and `group_fwd_mask` can only be used on `bridge` collision \
                     domains, `{}` must explicitly declare `type=\"bridge\"`.",
                    l.name
                ),
            );
        }
    }
    Ok(())
}

// ---- the folders (lstart -F) ------------------------------------------------------------------

fn parse_folders(dir: &Path) -> Result<Lab, KError> {
    let mut lab = Lab::default();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.')
                || !e.path().is_dir()
                || RESERVED_NAMES.contains(&name.as_str())
            {
                continue;
            }
            device(&mut lab, &name)?;
        }
    }
    Ok(lab)
}

// ---- lab.dep ----------------------------------------------------------------------------------

fn parse_lab_dep(dir: &Path, warn: &mut Vec<String>) -> Result<Option<Vec<String>>, KError> {
    let Some(bytes) = read_file(dir, "lab.dep")? else {
        return Ok(None);
    };
    if bytes.is_empty() {
        warn.push("lab.dep file is empty. Ignoring...".into());
        return Ok(None);
    }
    let mut deps: Dict<Vec<String>> = Dict::default();
    for (i, raw) in py::lines(&bytes).into_iter().enumerate() {
        let line = py::strip(py::decode(raw).map_err(unicode_error)?);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match dep_line(line) {
            Some((k, v)) => deps.set(k, v),
            None => return err("SyntaxError", format!("In lab.dep - Line {}.", i + 1)),
        }
    }
    if depgen::has_loop(&deps) {
        return err(
            "MachineDependencyError",
            "Machines' dependency loop in lab.dep file.",
        );
    }
    Ok(Some(depgen::flatten(&deps)))
}

/// `^(\w+):\s?((\w+ ?)+)$`, the dependencies split on single spaces.
fn dep_line(line: &str) -> Option<(&str, Vec<String>)> {
    let (k, rest) = line.split_once(':')?;
    if k.is_empty() || !k.chars().all(py::is_word) {
        return None;
    }
    let rest = match rest.chars().next() {
        Some(c) if py::is_space(c) => &rest[c.len_utf8()..],
        _ => rest,
    };
    // (\w+ ?)+ : words separated by single spaces, possibly one trailing space
    let body = rest.strip_suffix(' ').unwrap_or(rest);
    let words: Vec<&str> = body.split(' ').collect();
    if body.is_empty()
        || words
            .iter()
            .any(|w| w.is_empty() || !w.chars().all(py::is_word))
    {
        return None;
    }
    Some((
        k,
        rest.split(' ').map(|w| py::strip(w).to_string()).collect(),
    ))
}

/// Lab.apply_dependencies: a stable sort, the devices lab.dep does not name first.
fn apply_dependencies(lab: &mut Lab, deps: &[String]) {
    let rank = |k: &str| deps.iter().position(|d| d == k).map(|p| p + 1).unwrap_or(0);
    lab.devices.0.sort_by_key(|(k, _)| rank(k));
}

// ---- lab.links and lab.ext ----------------------------------------------------------------------

#[derive(Debug, Clone)]
enum LinkMeta {
    Type(String),
    External(Vec<External>),
    Raw(String),
}

const CD_TYPES: &[&str] = &["bridge", "hub", "p2p"];

fn cd_type(v: &str) -> Result<String, String> {
    if CD_TYPES.contains(&v) {
        Ok(v.to_string())
    } else {
        Err(format!(
            "Invalid collision domain type `{v}`. Supported types are `bridge`, `hub`, `p2p`."
        ))
    }
}

/// `^(\w+)(\.\d+)?$` and ExternalLink's checks.
fn external(s: &str) -> Option<Result<External, String>> {
    let (iface, vlan) = match s.split_once('.') {
        Some((i, v)) => (i, Some(v)),
        None => (s, None),
    };
    if iface.is_empty() || !iface.chars().all(py::is_word) {
        return None;
    }
    let vlan = match vlan {
        None => None,
        Some(v) if !v.is_empty() && v.chars().all(py::is_decimal) => {
            let n = py::nat(v)?;
            Some(n.as_u64().unwrap_or(u64::MAX))
        }
        Some(_) => return None,
    };
    if let Some(v) = vlan {
        if !(1..=4094).contains(&v) {
            return Some(Err("VLAN ID must be in range [1, 4094].".into()));
        }
    }
    Some(Ok(External {
        interface: iface.to_string(),
        vlan,
    }))
}

fn parse_lab_links(dir: &Path, warn: &mut Vec<String>) -> Result<Dict<Dict<LinkMeta>>, KError> {
    let mut metas: Dict<Dict<LinkMeta>> = Dict::default();
    let Some(bytes) = read_file(dir, "lab.links")? else {
        return Ok(metas);
    };
    if bytes.is_empty() {
        warn.push("lab.links file is empty. Ignoring...".into());
        return Ok(metas);
    }
    for (i, raw) in py::lines(&bytes).into_iter().enumerate() {
        let n = i + 1;
        let line = py::decode(raw).map_err(unicode_error)?;
        let stripped = py::strip(line);
        let Some((name, arg, value)) = match_assignment(stripped, false) else {
            if !line.starts_with('#') && !stripped.is_empty() {
                return err("SyntaxError", format!("In file lab.links - Line {n}."));
            }
            continue;
        };
        let mut m = metas.get(name).cloned();
        match arg {
            "type" => {
                let t = cd_type(value).map_err(|e| KError {
                    class: "SyntaxError",
                    message: format!("In lab.links - Line {n}: {e}"),
                })?;
                let mm = m.get_or_insert_with(Dict::default);
                if matches!(mm.get("type"), Some(LinkMeta::Type(x)) if *x != t) {
                    warn.push(format!(
                        "In lab.links - Line {n}: Collision domain `{name}` already has a type \
                         assigned. Previous value has been overwritten with `{value}`."
                    ));
                }
                mm.set("type", LinkMeta::Type(t));
            }
            "external" => {
                let e = match external(py::strip(value)) {
                    None => return err("SyntaxError", format!("In file lab.links - Line {n}.")),
                    Some(Err(e)) => {
                        return err("ValueError", format!("In file lab.links, line {n}: {e}"))
                    }
                    Some(Ok(e)) => e,
                };
                let mm = m.get_or_insert_with(Dict::default);
                let mut list = match mm.get("external") {
                    Some(LinkMeta::External(l)) => l.clone(),
                    _ => vec![],
                };
                list.push(e);
                mm.set("external", LinkMeta::External(list));
            }
            "ageing_time" | "group_fwd_mask" => {
                let mm = m.get_or_insert_with(Dict::default);
                if matches!(mm.get(arg), Some(LinkMeta::Raw(x)) if x != value) {
                    warn.push(format!(
                        "In lab.links - Line {n}: Collision domain `{name}` already has `{arg}` \
                         assigned. Previous value has been overwritten with `{value}`."
                    ));
                }
                mm.set(arg, LinkMeta::Raw(value.to_string()));
            }
            _ => {
                return err(
                    "SyntaxError",
                    format!(
                        "In lab.links - Line {n}: Invalid argument `{arg}`. Supported arguments \
                         are ageing_time, external, group_fwd_mask, type."
                    ),
                )
            }
        }
        if let Some(m) = m {
            metas.set(name, m);
        }
    }
    Ok(metas)
}

/// utils.parse_uint
fn parse_uint(v: &str, bits: u32) -> Result<u64, String> {
    let s = py::strip(v);
    let n = if s.to_ascii_lowercase().starts_with("0x") {
        let h = &s[2..];
        let digits: String = h.chars().filter(|c| *c != '_').collect();
        if h.is_empty()
            || h.starts_with('_')
            || h.ends_with('_')
            || h.contains("__")
            || !digits.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Err(format!("`{v}` is not an integer."));
        }
        u128::from_str_radix(&digits, 16).map_err(|_| {
            format!(
                "`{v}` is out of range, it must be between 0 and {}.",
                (1u128 << bits) - 1
            )
        })?
    } else {
        match py::int(s) {
            Some((true, n)) if n.to_string() != "0" => {
                return Err(format!(
                    "`{v}` is out of range, it must be between 0 and {}.",
                    (1u128 << bits) - 1
                ))
            }
            Some((_, n)) => n.to_string().parse::<u128>().unwrap_or(u128::MAX),
            None => return Err(format!("`{v}` is not an integer.")),
        }
    };
    let max = (1u128 << bits) - 1;
    if n > max {
        return Err(format!(
            "`{v}` is out of range, it must be between 0 and {max}."
        ));
    }
    Ok(n as u64)
}

/// Link.add_meta
fn link_add_meta(cd: &mut CollisionDomain, k: &str, v: &LinkMeta) -> Result<(), KError> {
    let option_error = |m: String| KError {
        class: "LinkOptionError",
        message: m,
    };
    match (k, v) {
        ("type", LinkMeta::Type(t)) => cd.ctype = Some(t.clone()),
        ("ageing_time", LinkMeta::Raw(r)) => {
            cd.ageing_time = Some(parse_uint(r, 32).map_err(|e| {
                option_error(format!(
                    "Invalid `ageing_time` (centiseconds) on collision domain `{}`: {e}",
                    cd.name
                ))
            })?)
        }
        ("group_fwd_mask", LinkMeta::Raw(r)) => {
            let m = parse_uint(r, 16).map_err(|e| {
                option_error(format!(
                    "Invalid `group_fwd_mask` on collision domain `{}`: {e}",
                    cd.name
                ))
            })?;
            if m & 7 != 0 {
                return Err(option_error(format!(
                    "Invalid `group_fwd_mask` on collision domain `{}`: bits 0-2 cannot be set, \
                     they are rejected by the Linux kernel.",
                    cd.name
                )));
            }
            cd.group_fwd_mask = Some(m);
        }
        _ => {}
    }
    Ok(())
}

fn parse_lab_ext(dir: &Path, warn: &mut Vec<String>) -> Result<Dict<Vec<External>>, KError> {
    let Some(bytes) = read_file(dir, "lab.ext")? else {
        return err("FileNotFoundError", "lab.ext file does not exist.");
    };
    let mut out: Dict<Vec<External>> = Dict::default();
    if bytes.is_empty() {
        warn.push("lab.ext file is empty. Ignoring...".into());
        return Ok(out);
    }
    for (i, raw) in py::lines(&bytes).into_iter().enumerate() {
        let n = i + 1;
        let line = py::decode(raw).map_err(unicode_error)?;
        let stripped = py::strip(line);
        // ^(\w+)\s+(\w+)(\.\d+)?$
        let parsed = stripped.find(py::is_space).and_then(|at| {
            let (link, rest) = stripped.split_at(at);
            let rest = rest.trim_start_matches(py::is_space);
            (!link.is_empty() && link.chars().all(py::is_word))
                .then_some(())
                .and_then(|_| external(rest).map(|e| (link, e)))
        });
        match parsed {
            Some((link, Ok(e))) => {
                let mut l = out.get(link).cloned().unwrap_or_default();
                l.push(e);
                out.set(link, l);
            }
            Some((_, Err(e))) => {
                return err("ValueError", format!("In file lab.ext, line {n}: {e}"))
            }
            None if !line.starts_with('#') && !stripped.is_empty() => {
                return err("SyntaxError", format!("In file lab.ext - Line {n}."))
            }
            None => {}
        }
    }
    Ok(out)
}

// ---- the canonical JSON (the K1 observation) -------------------------------------------------

/// `str(key)` of the ports' tuple keys, which orders them in Kathará's dump.
fn port_key_repr(h: i128, proto: &str) -> String {
    format!("({h}, {})", py::repr(proto))
}

fn meta_json(m: &Meta) -> Value {
    let mut entries: Vec<(String, Value)> = vec![];
    let sorted = |d: &Dict<Value>| {
        let mut v = d.0.clone();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        Value::Object(v.into_iter().collect::<Map<String, Value>>())
    };
    entries.push(("exec_commands".into(), json!(m.exec_commands)));
    entries.push(("sysctls".into(), sorted(&m.sysctls)));
    let envs = Dict(
        m.envs
            .0
            .iter()
            .map(|(k, v)| (k.clone(), json!(v)))
            .collect(),
    );
    entries.push(("envs".into(), sorted(&envs)));
    let mut ports = m.ports.clone();
    ports.sort_by_key(|a| port_key_repr(a.0 .0, &a.0 .1));
    let ports: Map<String, Value> = ports
        .into_iter()
        .map(|((h, p), g)| (format!("{h}|{p}"), json!(g)))
        .collect();
    entries.push(("ports".into(), Value::Object(ports)));
    let ul = Dict(
        m.ulimits
            .0
            .iter()
            .map(|(k, (s, h))| (k.clone(), json!({"hard": h, "soft": s})))
            .collect(),
    );
    entries.push(("ulimits".into(), sorted(&ul)));
    let vols = Dict(
        m.volumes
            .0
            .iter()
            .map(|(k, (g, mo))| (k.clone(), json!({"guest_path": g, "mode": mo})))
            .collect(),
    );
    entries.push(("volumes".into(), sorted(&vols)));
    for (k, v) in &m.other.0 {
        entries.push((k.clone(), v.clone()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Value::Object(entries.into_iter().collect())
}

/// The canonical JSON of `dump_model.py`: what K1 compares.
pub fn canonical(o: &Outcome) -> Value {
    let mut out = Map::new();
    match &o.lab {
        Ok(lab) => {
            out.insert("ok".into(), json!(true));
            out.insert(
                "lab".into(),
                json!({
                    "name": lab.name, "description": lab.description, "version": lab.version,
                    "author": lab.author, "email": lab.email, "web": lab.web,
                }),
            );
            let devices: Vec<Value> = lab
                .devices
                .0
                .iter()
                .map(|(_, d)| {
                    json!({
                        "name": d.name,
                        "interfaces": d.interfaces.iter().map(|i| json!({
                            "num": i.num.as_u64(), "cd": i.cd, "mac": i.mac,
                        })).collect::<Vec<_>>(),
                        "meta": meta_json(&d.meta),
                    })
                })
                .collect();
            out.insert("devices".into(), json!(devices));
            let cds: Vec<Value> = lab
                .collision_domains
                .0
                .iter()
                .map(|(_, l)| {
                    let mut meta = Map::new();
                    if let Some(a) = l.ageing_time {
                        meta.insert("ageing_time".into(), json!(a));
                    }
                    if let Some(g) = l.group_fwd_mask {
                        meta.insert("group_fwd_mask".into(), json!(g));
                    }
                    json!({
                        "name": l.name,
                        "members": l.members,
                        "type": l.ctype,
                        "external": l.external.iter().map(|e| json!({
                            "interface": e.interface, "vlan": e.vlan,
                        })).collect::<Vec<_>>(),
                        "meta": meta,
                    })
                })
                .collect();
            out.insert("collision_domains".into(), json!(cds));
            out.insert("dependencies".into(), json!(lab.dependencies));
        }
        Err(e) => {
            out.insert("ok".into(), json!(false));
            out.insert(
                "error".into(),
                json!({"class": e.class, "message": e.message}),
            );
        }
    }
    out.insert("warnings".into(), json!(o.warnings));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assignment_lines_as_the_regex_reads_them() {
        let m = |s| match_assignment(s, true);
        assert_eq!(m(r#"pc1[0]="A""#), Some(("pc1", "0", "A")));
        assert_eq!(m("pc1[0]=A"), Some(("pc1", "0", "A")));
        assert_eq!(
            m("pc1[image]='kathara/frr'  # x"),
            Some(("pc1", "image", "kathara/frr"))
        );
        // unquoted: the comment is part of the value...
        assert_eq!(m("pc1[0]=A # c"), Some(("pc1", "0", "A # c")));
        // ...unless a quote follows, which only a comment can hold
        assert_eq!(m("pc1[0]=A #it's"), Some(("pc1", "0", "A")));
        assert_eq!(m("pc1[0]=A#x"), Some(("pc1", "0", "A#x")));
        for bad in [
            r#"pc1[0]="A'"#,
            r#"pc1[0]="A"x"#,
            r#"pc1[0]="""#,
            "pc1[]=A",
            "pc1[0]=",
            "pc1 [0]=A",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa[0]=A",
            "pc1[0]A",
            r#"pc1[0]="A"#,
        ] {
            assert_eq!(m(bad), None, "{bad}");
        }
    }
}
