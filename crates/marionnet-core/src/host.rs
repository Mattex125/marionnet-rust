// The privileged boundary: the oracle's own gate scripts, called as they are.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Ported from `nat_bridge_host.ml`, `lan_bridge_host.ml` and `privileges.ml` (decision 6
//! of Phase 1: the gates are reused, not rewritten). Each gate answers one JSON object on
//! stdout and writes its human trace on stderr; the symbolic code of a failure (`error`) is
//! the contract, the exit status only corroborates it.
//!
//! What the oracle does through dialogs is done here through notifications, as the oracle
//! itself does in a driven session (`Script_mode`): an elevation that would need a password
//! is not attempted, since nobody is there to type it.

use crate::project::State;
use crate::uml::quote;
use serde_json::Value;
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::Mutex;

/// A failure reported by a gate: its symbolic code and its message.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct GateError {
    pub code: String,
    pub message: String,
}

fn internal(message: String) -> GateError {
    GateError {
        code: "E_INTERNAL".into(),
        message,
    }
}

/// `run_json`: `'<script>' '<arg>'… 2>'<tmp>'` through the shell; stdout must be one JSON
/// object, stderr is only logged (here: dropped).
fn run_json(script: &str, args: &[String]) -> Result<Value, GateError> {
    let stderr_path = temp_path(&format!(
        "marionnet-{}-",
        if script.contains("lanbridge") {
            "lanbridge"
        } else {
            "natbridge"
        }
    ));
    let command = format!(
        "{} {} 2>{}",
        quote(script),
        args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" "),
        quote(&stderr_path)
    );
    let out = Command::new("sh")
        .arg("-c")
        .arg(&command)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let _ = std::fs::remove_file(&stderr_path);
    let (output, success) = match out {
        Ok(o) => (
            String::from_utf8_lossy(&o.stdout).into_owned(),
            o.status.success(),
        ),
        Err(_) => (String::new(), false),
    };
    match serde_json::from_str::<Value>(output.trim()) {
        Ok(v) => Ok(v),
        Err(_) if !success => Err(internal(format!(
            "`{command}' failed and produced no report"
        ))),
        Err(_) => Err(internal(format!(
            "the report is not JSON: {}",
            output.trim()
        ))),
    }
}

/// `Filename.temp_file prefix ".stderr"`: a fresh file in `$TMPDIR` (default `/tmp`).
fn temp_path(prefix: &str) -> String {
    let dir = std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into());
    let mut rng = crate::ocaml::Rng::new();
    loop {
        let p = format!("{dir}/{prefix}{:06x}.stderr", rng.int(0xff_ffff));
        if let Ok(_f) = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&p)
        {
            return p;
        }
    }
}

fn is_ok(v: &Value) -> bool {
    v.get("ok") == Some(&Value::Bool(true))
}

fn str_member(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(String::from)
}

fn error_of_json(v: &Value) -> GateError {
    GateError {
        code: str_member(v, "error").unwrap_or_else(|| "E_INTERNAL".into()),
        message: str_member(v, "message")
            .unwrap_or_else(|| "the report says failure but carries no message".into()),
    }
}

/// `call`: run a sub-command; the report decides between success and failure.
fn call(script: &str, args: &[String]) -> Result<Value, GateError> {
    let v = run_json(script, args)?;
    if is_ok(&v) {
        Ok(v)
    } else {
        Err(error_of_json(&v))
    }
}

fn owner_pid() -> u32 {
    std::process::id()
}

fn owner_pid_arguments() -> Vec<String> {
    vec!["--owner-pid".into(), owner_pid().to_string()]
}

fn strings(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|s| s.to_string()).collect()
}

/// The network interfaces that a Marionnet makes have its pid in their names,
/// `<prefix><pid>-<n>`: this pid.
pub(crate) fn maker_of(interface: &str, prefix: &str) -> Option<i32> {
    let rest = interface.strip_prefix(prefix)?;
    rest.split('-').next()?.parse().ok().filter(|p| *p > 0)
}

/// The interfaces of the Marionnets that are dead, which were killed.
pub(crate) fn left_by_the_dead(prefix: &str) -> Vec<String> {
    let is_dead = |pid: i32| {
        let sent = unsafe { libc::kill(pid, 0) };
        sent != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    };
    std::fs::read_dir("/sys/class/net")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| maker_of(name, prefix).is_some_and(is_dead))
        .collect()
}

/// `Glib.Markup.escape_text`.
pub fn markup_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '\'' => o.push_str("&#39;"),
            '"' => o.push_str("&quot;"),
            c => o.push(c),
        }
    }
    o
}

// ---- the NAT bridge gate ----------------------------------------------------------------

/// A private bridge built by `marionnet-natbridge.sh up`.
#[derive(Debug, Clone, PartialEq)]
pub struct NatBridge {
    pub bridge: String,
    pub subnet: String,
    pub gateway: String,
    pub guest_range: String,
    pub owner_pid: i64,
    pub instance: Option<i64>,
    /// Has it an IPv6 network? Not where this computer has no IPv6 connection itself.
    pub ipv6: bool,
}

pub fn natbridge_script() -> String {
    crate::config::gate("marionnet-natbridge.sh", "MARIONNET_NATBRIDGE_SCRIPT")
}

fn nat_of_json(v: &Value) -> Result<NatBridge, GateError> {
    match (str_member(v, "bridge"), str_member(v, "subnet")) {
        (Some(bridge), Some(subnet)) => Ok(NatBridge {
            gateway: str_member(v, "gateway").unwrap_or_else(|| format!("{subnet}.1")),
            guest_range: str_member(v, "guest_range")
                .unwrap_or_else(|| format!("{subnet}.2-{subnet}.254")),
            owner_pid: v
                .get("owner_pid")
                .and_then(Value::as_i64)
                .unwrap_or(owner_pid() as i64),
            instance: v.get("instance").and_then(Value::as_i64),
            ipv6: v.get("ipv6") == Some(&Value::Bool(true)),
            bridge,
            subnet,
        }),
        _ => Err(internal(
            "the report is a success but names no bridge".into(),
        )),
    }
}

fn instance_arguments(instance: Option<i64>) -> Vec<String> {
    instance
        .map(|n| vec!["--instance".to_string(), n.to_string()])
        .unwrap_or_default()
}

/// What a NAT bridge asks for.
#[derive(Debug, Clone, Default)]
pub struct NatRequest {
    pub subnet: String,
    pub dhcp: bool,
    pub ipv6: Option<String>,
    pub radvd: bool,
}

fn nat_up(r: &NatRequest, instance: Option<i64>) -> Result<NatBridge, GateError> {
    let mut args = vec!["up".to_string()];
    args.extend(owner_pid_arguments());
    args.extend(instance_arguments(instance));
    args.extend(["--subnet".to_string(), r.subnet.clone()]);
    if r.dhcp {
        args.push("--dhcp".into());
    }
    if let Some(a) = &r.ipv6 {
        args.extend(["--ipv6".to_string(), a.clone()]);
        if r.radvd {
            args.push("--radvd".into());
        }
    }
    nat_of_json(&call(&natbridge_script(), &args)?)
}

/// Remove the NAT bridges of the Marionnet that were killed, with their rules and their DHCP
/// servers: the next one to ask for the same network would find it taken.
pub fn purge_orphan_bridges() {
    if !left_by_the_dead("mnbr").is_empty() {
        let _ = call(&natbridge_script(), &strings(&["gc"]));
    }
}

fn nat_down(instance: Option<i64>) -> Result<(), GateError> {
    let mut args = vec!["down".to_string()];
    args.extend(owner_pid_arguments());
    args.extend(instance_arguments(instance));
    call(&natbridge_script(), &args).map(|_| ())
}

fn nat_status() -> Result<Vec<NatBridge>, GateError> {
    let v = call(&natbridge_script(), &strings(&["status"]))?;
    Ok(v.get("bridges")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|e| nat_of_json(e).ok()).collect())
        .unwrap_or_default())
}

/// `Nat_bridge_host.has_ipv6_uplink`: an IPv6 address and a default route of this computer's own.
/// Asked again each time: a Wi-Fi network, a phone or a VPN changes the answer.
pub fn has_ipv6_uplink() -> bool {
    call(&natbridge_script(), &strings(&["check-ipv6"]))
        .is_ok_and(|v| v.get("uplink") == Some(&Value::Bool(true)))
}

static NAT_USABLE: Mutex<Option<bool>> = Mutex::new(None);

fn nat_is_usable() -> bool {
    let mut u = NAT_USABLE.lock().unwrap_or_else(|p| p.into_inner());
    *u.get_or_insert_with(|| {
        call(&natbridge_script(), &strings(&["check-privileges"]))
            .map(|v| v.get("privileged") == Some(&Value::Bool(true)))
            .unwrap_or(false)
    })
}

fn nat_forget_usability() {
    *NAT_USABLE.lock().unwrap_or_else(|p| p.into_inner()) = None;
}

/// The NAT bridges of this process, by instance number (`Nat_bridge_host.mine`); the lock
/// is also the allocation lock of `nat_bridge.ml` (reading the numbers in use and building
/// the bridge are one gesture).
static NAT_MINE: Mutex<Option<HashMap<i64, NatBridge>>> = Mutex::new(None);

/// `resolve_bridge_name` of a NAT bridge: allocate an instance number (the smallest one no
/// bridge of this process holds), then `ensure` the bridge.
pub fn nat_ensure(
    instance: Option<i64>,
    r: &NatRequest,
) -> (Option<i64>, Result<NatBridge, GateError>) {
    let mut mine = NAT_MINE.lock().unwrap_or_else(|p| p.into_inner());
    let mine = mine.get_or_insert_with(HashMap::new);
    let n = instance.unwrap_or_else(|| {
        let taken: Vec<i64> = match nat_status() {
            Ok(bs) => bs
                .into_iter()
                .filter(|b| b.owner_pid == owner_pid() as i64)
                .filter_map(|b| b.instance)
                .collect(),
            Err(_) => vec![],
        };
        (1..).find(|k| !taken.contains(k)).unwrap_or(1)
    });
    if let Some(b) = mine.get(&n) {
        return (Some(n), Ok(b.clone()));
    }
    purge_orphan_bridges();
    match nat_up(r, Some(n)) {
        Ok(b) => {
            mine.insert(n, b.clone());
            (Some(n), Ok(b))
        }
        Err(e) => (None, Err(e)),
    }
}

/// `release`: the bridge goes down; the entry leaves the table even when the removal failed.
pub fn nat_release(instance: i64) -> Result<(), GateError> {
    let mut mine = NAT_MINE.lock().unwrap_or_else(|p| p.into_inner());
    let outcome = nat_down(Some(instance));
    if let Some(m) = mine.as_mut() {
        m.remove(&instance);
    }
    outcome
}

/// `advice_of_error`: the gesture that repairs a symbolic code, when one is known.
pub fn nat_advice_of_error(e: &GateError) -> Option<String> {
    let missing = |command: &str| {
        Some(format!("The command `{command}' is missing on this host: install the package that provides it (the installation page of Marionnet lists what Marionnet needs)."))
    };
    match e.code.as_str() {
        "E_SUDO_DENIED" => {
            let command = format!("{} install --only --enable-natbridge", basename(&sudoers_script()));
            Some(format!("The administrator rights needed by the NAT bridge are not granted on this host: the sudoers rule is missing, or it was written by an older version of Marionnet and no longer covers every command. To grant them, run in a terminal:\n\n    {}", markup_escape(&command)))
        }
        "E_SUBNET_IN_USE" | "E_NO_FREE_SUBNET" | "E_BAD_SUBNET" | "E_ADDRESS6_IN_USE"
        | "E_BAD_ADDRESS6" => Some("The network of this component is already used by the host itself (or by another NAT bridge). Stop the component and choose another IPv4 address in its dialog.".into()),
        "E_NO_IPROUTE2" => missing("ip"),
        "E_NO_IPTABLES" => missing("iptables"),
        "E_NO_IP6TABLES" => missing("ip6tables"),
        "E_NO_SYSCTL" => missing("sysctl"),
        "E_NO_DNSMASQ" => missing("dnsmasq"),
        _ => None,
    }
}

// ---- the LAN bridge gate ----------------------------------------------------------------

pub fn lanbridge_script() -> String {
    crate::config::gate("marionnet-lanbridge.sh", "MARIONNET_LANBRIDGE_SCRIPT")
}

static LAN_USABLE: Mutex<Option<bool>> = Mutex::new(None);

fn lan_is_usable() -> bool {
    let mut u = LAN_USABLE.lock().unwrap_or_else(|p| p.into_inner());
    *u.get_or_insert_with(|| {
        call(&lanbridge_script(), &strings(&["check-privileges"]))
            .map(|v| v.get("privileged") == Some(&Value::Bool(true)))
            .unwrap_or(false)
    })
}

fn lan_forget_usability() {
    *LAN_USABLE.lock().unwrap_or_else(|p| p.into_inner()) = None;
}

/// The one LAN bridge of this host, built or adopted by this process (`Lan_bridge_host.mine`).
static LAN_MINE: Mutex<Option<String>> = Mutex::new(None);

/// `Lan_bridge_host.ensure`: the bridge name.
pub fn lan_ensure() -> Result<String, GateError> {
    let mut mine = LAN_MINE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(b) = mine.as_ref() {
        return Ok(b.clone());
    }
    let mut args = vec!["up".to_string()];
    args.extend(owner_pid_arguments());
    let v = call(&lanbridge_script(), &args)?;
    let b = str_member(&v, "bridge")
        .ok_or_else(|| internal("the report is a success but names no bridge".into()))?;
    *mine = Some(b.clone());
    Ok(b)
}

/// `Lan_bridge_host.release`: `down` (never `--force`); the memo is forgotten only when the
/// bridge was really removed (it is shared).
pub fn lan_release() -> Result<(), GateError> {
    let mut mine = LAN_MINE.lock().unwrap_or_else(|p| p.into_inner());
    if mine.is_none() {
        return Ok(());
    }
    let mut args = vec!["down".to_string()];
    args.extend(owner_pid_arguments());
    let v = call(&lanbridge_script(), &args)?;
    if v.get("removed") == Some(&Value::Bool(true)) {
        *mine = None;
    }
    Ok(())
}

/// `Global_options.ethernet_world_bridge_name`.
pub fn ethernet_world_bridge_name() -> String {
    crate::config::variable("MARIONNET_BRIDGE").unwrap_or_else(|| "br0".into())
}

/// `Global_options.explicit_world_bridge_name`: configured (environment or marionnet.conf),
/// not merely defaulted; an empty value counts as not configured.
pub fn explicit_world_bridge_name() -> Option<String> {
    crate::config::variable("MARIONNET_BRIDGE").filter(|s| !s.trim().is_empty())
}

// ---- process exit -------------------------------------------------------------------------

/// The `at_exit` of the two hosts: every bridge still held goes down (plain `down`).
pub fn at_exit() {
    let held: Vec<i64> = NAT_MINE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .map(|m| m.keys().copied().collect())
        .unwrap_or_default();
    for n in held {
        let _ = nat_release(n);
    }
    let _ = lan_release();
}

// ---- privileges (`privileges.ml`) ---------------------------------------------------------

pub fn sudoers_script() -> String {
    crate::config::gate("marionnet-sudoers.sh", "MARIONNET_SUDOERS_SCRIPT")
}

fn basename(p: &str) -> String {
    p.rsplit('/').next().unwrap_or(p).to_string()
}

/// `script_path`: sudo resolves names against its own secure_path, so it gets an absolute one.
fn sudoers_script_path() -> Result<String, String> {
    let name = sudoers_script();
    if name.contains('/') {
        if name.starts_with('/') {
            return Ok(name);
        }
        let cwd = std::env::current_dir().unwrap_or_default();
        return Ok(cwd.join(name).display().to_string());
    }
    let (out, ok) = crate::uml::run(&format!("command -v {}", quote(&name)));
    if ok && !out.trim().is_empty() {
        Ok(out.trim().to_string())
    } else {
        Err(format!("the command `{name}' cannot be found"))
    }
}

/// `policy_denial`: exit status 3 of `policy <selector>` is a veto, its stdout the reason.
fn policy_denial(script: &str, selector: &str) -> Option<String> {
    let out = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "{} policy {} 2>/dev/null",
            quote(script),
            quote(selector)
        ))
        .stdin(Stdio::null())
        .output()
        .ok()?;
    (out.status.code() == Some(3)).then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// `run_as_root` without a password: `sudo -n -- '<script>' <args> >trace 2>&1`.
fn run_as_root(args: &[&str], script: &str) -> bool {
    let trace = temp_path("marionnet-sudoers-");
    let command = format!(
        "sudo -n -- {} {} >{} 2>&1",
        quote(script),
        args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" "),
        quote(&trace)
    );
    let ok = crate::uml::system(&command);
    let _ = std::fs::remove_file(&trace);
    ok
}

/// Which sudoers block a bridge needs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Block {
    Nat,
    Lan,
}

/// What differs between the two sudoers blocks: the probe, the remembered refusal, the
/// selector of the policy, and the words.
struct BlockSpec {
    probe: fn() -> bool,
    forget: fn(),
    verdict: &'static Mutex<Option<String>>,
    selector: &'static str,
    arguments: [&'static str; 3],
    failure_title: &'static str,
    enable: &'static str,
    cancelled: &'static str,
}

fn spec_of(block: Block) -> BlockSpec {
    match block {
        Block::Nat => BlockSpec {
            probe: nat_is_usable,
            forget: nat_forget_usability,
            verdict: &NAT_VERDICT,
            selector: "--natbridge",
            arguments: ["install", "--only", "--enable-natbridge"],
            failure_title: "Cannot build the private NAT bridge",
            enable: "--enable-natbridge",
            cancelled: "no administrator rights were granted: the NAT bridge cannot be built",
        },
        Block::Lan => BlockSpec {
            probe: lan_is_usable,
            forget: lan_forget_usability,
            verdict: &LAN_VERDICT,
            selector: "--lanbridge",
            arguments: ["install", "--only", "--enable-lanbridge"],
            failure_title: "Cannot build the LAN bridge",
            enable: "--enable-lanbridge",
            cancelled: "no administrator rights were granted: the LAN bridge cannot be built",
        },
    }
}

static NAT_VERDICT: Mutex<Option<String>> = Mutex::new(None);
static LAN_VERDICT: Mutex<Option<String>> = Mutex::new(None);

/// `ensure_block`: the probe; a refusal remembered for the session; the administrator's
/// veto; an elevation with a live sudo ticket. A password is never asked for (nobody is
/// there to type it: the oracle's driven sessions behave the same way).
pub fn ensure_block(st: &mut State, block: Block) -> Result<(), String> {
    let BlockSpec {
        probe,
        forget,
        verdict,
        selector,
        arguments,
        failure_title,
        enable,
        cancelled,
    } = spec_of(block);
    if probe() {
        return Ok(());
    }
    if let Some(e) = verdict.lock().unwrap_or_else(|p| p.into_inner()).clone() {
        return Err(e);
    }
    let script = sudoers_script_path()?;
    if let Some(reason) = policy_denial(&script, selector) {
        let command = format!("{} allow {selector}", basename(&script));
        let body = format!("The administrator of this machine has disabled this feature.\n\nTo turn it back on, an administrator must run in a terminal:\n\n    {}", markup_escape(&command));
        st.notes.push("error", failure_title, &body, vec![]);
        *verdict.lock().unwrap_or_else(|p| p.into_inner()) = Some(reason.clone());
        return Err(reason);
    }
    let succeeded = || {
        forget();
        probe()
    };
    if run_as_root(&arguments, &script) && succeeded() {
        return Ok(());
    }
    // the password dialog, in a driven session: nobody is asked
    st.notes.push(
        "question",
        "Administrator rights required",
        "a password was requested but nobody was asked (driven session)",
        vec![],
    );
    let message = cancelled.to_string();
    *verdict.lock().unwrap_or_else(|p| p.into_inner()) = Some(message.clone());
    let body = format!("Marionnet could not obtain the administrator rights it needs: {message}.\n\nThe components attached to this bridge will start all the same, but with no access to the real network. To grant those rights later, run in a terminal:\n\n    {} install --only {enable}", basename(&script));
    st.notes.push("error", failure_title, &body, vec![]);
    Err(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_is_escaped_as_glib_does() {
        assert_eq!(markup_escape("a<b>&'\""), "a&lt;b&gt;&amp;&#39;&quot;");
    }

    #[test]
    fn a_nat_report_gets_the_defaults_of_the_oracle() {
        let v: Value = serde_json::from_str(
            r#"{"ok":true,"bridge":"mnbr1-1","subnet":"192.168.101","owner_pid":1,"instance":1}"#,
        )
        .unwrap();
        let b = nat_of_json(&v).unwrap();
        assert_eq!(b.gateway, "192.168.101.1");
        assert_eq!(b.guest_range, "192.168.101.2-192.168.101.254");
        assert_eq!(b.instance, Some(1));
        let v: Value = serde_json::from_str(r#"{"ok":true}"#).unwrap();
        assert_eq!(nat_of_json(&v).unwrap_err().code, "E_INTERNAL");
    }

    #[test]
    fn a_failure_without_words_is_still_an_error() {
        let v: Value = serde_json::from_str(r#"{"ok":false}"#).unwrap();
        let e = error_of_json(&v);
        assert_eq!(e.code, "E_INTERNAL");
        assert_eq!(e.message, "the report says failure but carries no message");
    }

    #[test]
    fn advice_is_given_for_measured_codes_only() {
        let e = |c: &str| GateError {
            code: c.into(),
            message: String::new(),
        };
        assert!(nat_advice_of_error(&e("E_NO_DNSMASQ"))
            .unwrap()
            .contains("`dnsmasq'"));
        assert!(nat_advice_of_error(&e("E_BAD_SUBNET")).is_some());
        assert!(nat_advice_of_error(&e("E_SOMETHING_UNKNOWN")).is_none());
    }
}
