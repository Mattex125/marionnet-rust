// Level 2 — command spying.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// What a backend RUNS on the host, at equal topology: every long-lived spawn (seen through the
// `setpriv --pdeathsig KILL --` prefix of the oracle's spawner, intercepted on PATH), every
// helper command (sudo + gates, tar, dd, mkswap, cp, rm, xhost, date), what the UML kernel is
// given (argv, boot_parameters, hostfs) and what is said to it on mconsole. VDE programs run for
// real (pass-through: no privilege needed); UML kernels are `mrn-fake-uml`; the ghost taps are
// simulated (fixtures/stubs/sudo), so that L2 cases can run in parallel.

use super::common::*;
use crate::ensure;
use crate::session::{Backend, Kernels, LaunchOpts, Session};
use crate::spy::{self, Call};
use crate::suite::{fail, skip, Case, Ctx, Fault, Level, Need, R};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn stub(name: &str) -> PathBuf {
    crate::env::harness_dir().join("fixtures/stubs").join(name)
}

pub fn l2_opts() -> LaunchOpts {
    let mut o = LaunchOpts::default();
    o.spy = true;
    o.kernels = Kernels::Fake(vec!["linux-6.12.95".into(), "linux-6.12.95-i386".into()]);
    o.stubs.insert("sudo".into(), stub("sudo"));
    o
}

fn launch_l2(ctx: &Ctx) -> Result<Session, Fault> {
    ctx.launch(&l2_opts())
}

/// Microsecond timestamp of the last record (actions after it are "new").
fn mark(s: &Session) -> u128 {
    spy::read(&s.spy_log())
        .iter()
        .filter_map(|c| c.raw.get("ts").and_then(Value::as_u64))
        .max()
        .unwrap_or(0) as u128
}

fn since(s: &Session, t: u128) -> Vec<Call> {
    spy::read(&s.spy_log())
        .into_iter()
        .filter(|c| {
            c.raw
                .get("ts")
                .and_then(Value::as_u64)
                .map(|x| x as u128 > t)
                .unwrap_or(true)
        })
        .collect()
}

/// Tools whose calls depend on GUI refresh timing, not on the simulation: excluded.
const NOISE: &[&str] = &["dot", "which", "xauth", "xset"];

/// The comparable view of a trace: one entry per significant event, in order.
fn summarize(calls: &[Call]) -> Vec<Value> {
    let mut out = vec![];
    for c in calls {
        if NOISE.contains(&c.tool.as_str()) {
            continue;
        }
        match c.tool.as_str() {
            "setpriv" => {
                let (p, a) = c.program();
                if p == "true" {
                    continue;
                }
                let mut v = vec![json!(format!("spawn:{p}"))];
                v.extend(a.into_iter().map(Value::String));
                out.push(Value::Array(v));
            }
            "uml" => out.push(json!({"uml.boot_parameters": c.raw["boot_parameters"], "uml.hostfs": c.raw["hostfs_listing"]})),
            "mconsole" => out.push(json!(["mconsole", c.raw["umid"], c.raw["command"], c.raw["packet_len"], c.raw["magic_ok"], c.raw["version"]])),
            "guest-exec" => out.push(json!(["guest-exec", c.raw["umid"], c.raw["command"]])),
            "guest-report" => out.push(json!(["guest-report", c.raw["umid"]])),
            "lanbridge" | "natbridge-stub" => {
                let mut v = vec![json!(c.tool.clone())];
                v.extend(c.argv.iter().cloned().map(Value::String));
                out.push(Value::Array(v));
            }
            _ => {
                let mut v = vec![json!(c.tool.clone())];
                v.extend(c.argv.iter().cloned().map(Value::String));
                out.push(Value::Array(v));
            }
        }
    }
    out
}

/// Normalized summary of everything recorded after `t`; `extra_noise` drops more tools.
///
/// The result is a CANONICAL MULTISET: records are sorted by their shape (tokens masked)
/// before the alpha-renaming, because the global order of a trace is not deterministic —
/// processes forked 1 ms apart may log in either order, and some come from different threads
/// of the oracle (e.g. `xhost' from the machine's thread, the cable's wirefilter from
/// another). Orders that DO matter are asserted explicitly by the cases.
fn trace_since(s: &Session, t: u128, extra_noise: &[&str]) -> Value {
    let calls: Vec<Call> = since(s, t)
        .into_iter()
        .filter(|c| !extra_noise.contains(&c.tool.as_str()))
        .collect();
    canonical(s, summarize(&calls))
}

fn canonical(s: &Session, records: Vec<Value>) -> Value {
    // The owner pid passed to the bridge scripts is the session's pid.
    let records: Vec<Value> = records
        .into_iter()
        .map(|r| match r {
            Value::Array(a) => {
                let mut out = Vec::with_capacity(a.len());
                let mut after_owner = false;
                for x in a {
                    out.push(if after_owner {
                        json!("<pid>")
                    } else {
                        x.clone()
                    });
                    after_owner = x == "--owner-pid";
                }
                Value::Array(out)
            }
            other => other,
        })
        .collect();
    let mut keyed: Vec<(String, Value)> = records
        .into_iter()
        .map(|r| {
            let mut m = crate::norm::Normalizer::masking();
            for (f, t) in normalizer(s).literals.iter() {
                m = m.with_literal(f.clone(), t.clone());
            }
            (m.json(&r).to_string(), r)
        })
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    let mut n = normalizer(s);
    Value::Array(keyed.into_iter().map(|(_, r)| n.json(&r)).collect())
}

fn wait_state(s: &Session, name: &str, state: &str, secs: u32) -> R {
    let r = s.ctl(&format!("wait {name} --state={state} --timeout={secs}"))?;
    ensure!(r.ok(), "{name} did not reach {state}: {}", r.raw);
    Ok(())
}

/// Start, wait on, record.
fn start(s: &Session, name: &str) -> R {
    s.ok(&format!("start {name}"))?;
    wait_state(s, name, "on", 60)
}
fn stop(s: &Session, name: &str) -> R {
    s.ok(&format!("stop {name}"))?;
    wait_state(s, name, "off", 120)
}

/// Let the clock go to its next second: the goldens tell the dates apart, which have no less.
fn next_second() {
    let now = || std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_secs());
    let this = now();
    while now() == this {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Let asynchronous follow-ups (cables spawned after a node, deferred kills) land.
fn settle() {
    std::thread::sleep(Duration::from_millis(1500));
}

/// Count spawns of a program in a trace.
fn count_spawns(calls: &[Call], program: &str) -> usize {
    spy::spawns_of(calls, program).len()
}

// ------------------------------------------------------------------------------------------
// L2-01 — switch: vde_switch argv, hublets, internal wirefilters, rcfile, fstp, terminal.
fn l2_01(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "sw.mar")?;
    play(
        &s,
        "add switch s1 --ports=4\nadd switch s2 --ports=16\nadd switch s3 --ports=5",
    )?;
    s.ok("set s2 activate_fstp true")?;
    s.ok("rc-set s3 vlan/create 10 --enable")?;
    s.ok("set s3 show_vde_terminal true")?;
    let mut obs = serde_json::Map::new();
    for sw in ["s1", "s2", "s3"] {
        let t = mark(&s);
        start(&s, sw)?;
        settle();
        let calls = since(&s, t);
        let ports = s.ok(&format!("get {sw} port_no"))?.json["fields"]["port_no"]
            .as_str()
            .unwrap_or("0")
            .parse::<usize>()
            .unwrap_or(0);
        ensure!(
            count_spawns(&calls, "vde_switch") == ports + 1,
            "{sw}: expected {} vde_switch, got {}",
            ports + 1,
            count_spawns(&calls, "vde_switch")
        );
        ensure!(
            count_spawns(&calls, "wirefilter") == ports,
            "{sw}: expected {ports} internal wirefilters"
        );
        obs.insert(sw.into(), trace_since(&s, t, &[]));
    }
    ctx.golden("switch-starts", &Value::Object(obs))?;
    Ok(())
}

// L2-02 — hub.
fn l2_02(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "hub.mar")?;
    play(&s, "add hub h1 --ports=4\nadd hub h2 --ports=12")?;
    let mut obs = serde_json::Map::new();
    for h in ["h1", "h2"] {
        let t = mark(&s);
        start(&s, h)?;
        settle();
        obs.insert(h.into(), trace_since(&s, t, &[]));
        let t = mark(&s);
        stop(&s, h)?;
        settle();
        obs.insert(format!("{h}-stop"), trace_since(&s, t, &[]));
    }
    ctx.golden("hub", &Value::Object(obs))?;
    Ok(())
}

// L2-03 — cables between running nodes: straight, crossover, incorrect (never started).
fn l2_03(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "cab.mar")?;
    play(&s, "add switch s1\nadd hub h1\nadd switch s2\nadd hub h2")?;
    for n in ["s1", "h1", "s2", "h2"] {
        start(&s, n)?;
    }
    settle();
    let mut obs = serde_json::Map::new();
    for (line, label, correct) in [
        (
            "connect c1 s1:port1 h1:port1 --crossover",
            "switch-hub-crossover",
            true,
        ),
        (
            "connect c2 s1:port2 s2:port1",
            "switch-switch-straight-incorrect",
            false,
        ),
        (
            "connect c3 h1:port2 h2:port1 --crossover",
            "hub-hub-crossover",
            true,
        ),
        (
            "connect c4 s2:port2 h2:port2",
            "switch-hub-straight-incorrect",
            false,
        ),
    ] {
        let t = mark(&s);
        let r = s.ok(line)?;
        ensure!(
            r.json["correct"] == json!(correct),
            "{label}: correct={} expected {correct}",
            r.json["correct"]
        );
        settle();
        let calls = since(&s, t);
        let wf = count_spawns(&calls, "wirefilter");
        ensure!(
            wf == usize::from(correct),
            "{label}: {wf} wirefilter spawned, expected {}",
            usize::from(correct)
        );
        obs.insert(
            label.into(),
            json!({"reply": normalizer(&s).json(&r.json), "trace": trace_since(&s, t, &[])}),
        );
    }
    ctx.golden("cables", &Value::Object(obs))?;
    Ok(())
}

// L2-04 — defects: wirefilter option formatting, port and cable, restart on change.
fn l2_04(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "def.mar")?;
    play(
        &s,
        "add switch s1\nadd hub h1\nconnect c1 s1:port1 h1:port1 --crossover",
    )?;
    for c in [
        "defects-set s1 port1 inward loss 12.5",
        "defects-set s1 port1 outward duplication 3",
        "defects-set s1 port1 outward flipped-bits 0.001",
        "defects-set s1 port1 inward minimum-delay-ms 10",
        "defects-set s1 port1 inward maximum-delay-ms 40",
        "defects-set c1 leftward loss 50",
        "defects-set c1 rightward maximum-delay-ms 250",
        "defects-set c1 rightward flipped-bits 1",
    ] {
        s.ok(c)?;
    }
    let t = mark(&s);
    start(&s, "s1")?;
    start(&s, "h1")?;
    settle();
    let started = trace_since(&s, t, &[]);
    let t = mark(&s);
    // A cable takes no --restart: it is reconnected right away (contract of the channel).
    let r = s.ok("defects-set c1 leftward loss 5")?;
    settle();
    let changed_cable = trace_since(&s, t, &[]);
    let t = mark(&s);
    let r2 = s.ctl("defects-set s1 port2 inward loss 7 --restart")?;
    settle();
    let changed_port = trace_since(&s, t, &[]);
    let mut n = normalizer(&s);
    ctx.golden(
        "defects",
        &json!({
            "start": started, "cable_change": {"reply": n.json(&r.json), "trace": changed_cable},
            "port_change": {"reply": n.json(&r2.json), "trace": changed_port}
        }),
    )?;
    Ok(())
}

// L2-05 — cloud.
fn l2_05(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "cloud.mar")?;
    play(&s, "add cloud k1\ndefects-set k1 port0 inward loss 20\ndefects-set k1 port1 outward maximum-delay-ms 100")?;
    let t = mark(&s);
    start(&s, "k1")?;
    settle();
    let calls = since(&s, t);
    ensure!(
        count_spawns(&calls, "wirefilter") == 1,
        "cloud: one internal wirefilter expected"
    );
    let on = trace_since(&s, t, &[]);
    let t = mark(&s);
    stop(&s, "k1")?;
    ctx.golden(
        "cloud",
        &json!({"start": on, "stop": trace_since(&s, t, &[])}),
    )?;
    Ok(())
}

// L2-06 — world gateway (slirpvde): arguments re-read at every start.
fn l2_06(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "gw.mar")?;
    play(&s, "add world_gateway g1")?;
    let t = mark(&s);
    start(&s, "g1")?;
    settle();
    let first = trace_since(&s, t, &[]);
    stop(&s, "g1")?;
    s.ok("set g1 network_address 10.7.0.0")?;
    s.ok("set g1 dhcp_enabled false")?;
    let t = mark(&s);
    start(&s, "g1")?;
    settle();
    let calls = since(&s, t);
    let slirp = spy::spawns_of(&calls, "slirpvde");
    ensure!(
        slirp.len() == 1,
        "one slirpvde expected after restart, got {}",
        slirp.len()
    );
    ensure!(
        slirp[0].iter().any(|a| a == "10.7.0.0") && !slirp[0].iter().any(|a| a == "--dhcp"),
        "restart did not honour the model: {:?}",
        slirp[0]
    );
    ctx.golden(
        "gateway",
        &json!({"first": first, "after_change": trace_since(&s, t, &[])}),
    )?;
    Ok(())
}

// L2-07 — machines: the UML command line, boot_parameters and hostfs for a matrix of cases.
fn machine_matrix(ctx: &mut Ctx, extra_args: &[&str], label: &str) -> Result<Value, Fault> {
    let mut o = l2_opts();
    o.extra_args = extra_args.iter().map(|s| s.to_string()).collect();
    let s = ctx.launch(&o)?;
    new_project(&s, &format!("{label}.mar"))?;
    play(&s, "add machine m1\nadd machine m2 --ports=3\nadd machine w1 --distrib=debian-wheezy-08367\nadd machine g1 --distrib=guignol-18474 --ports=2\nadd switch s1")?;
    play(&s, "set m2 console_no 3\nset m2 memory 256\nconnect c1 m2:eth0 s1:port1\nconnect c2 m2:eth2 s1:port2\nconnect c3 g1:eth1 s1:port3")?;
    play(&s, "ifconfig-set m2 eth0 ipv4-address 10.0.0.2/24\nifconfig-set m2 eth0 ipv4-gateway 10.0.0.254\nifconfig-set m2 eth2 ipv6-address fc00::2/64\nifconfig-set m2 eth2 mtu 1400\nifconfig-set g1 eth1 ipv4-address 192.168.1.5")?;
    play(&s, "rc-set m1 echo hello from rc --enable")?;
    start(&s, "s1")?;
    let mut obs = serde_json::Map::new();
    for m in ["m1", "m2", "w1", "g1"] {
        let t = mark(&s);
        start(&s, m)?;
        settle();
        obs.insert(m.into(), trace_since(&s, t, &[]));
    }
    Ok(Value::Object(obs))
}

fn l2_07(ctx: &mut Ctx) -> R {
    let plain = machine_matrix(ctx, &[], "plain")?;
    ctx.golden("plain", &plain)?;
    for (args, label) in [
        (&["--exam"][..], "exam"),
        (&["--debug"][..], "debug"),
        (&["--console-log"][..], "console-log"),
        (&["--terminal-log"][..], "terminal-log"),
    ] {
        let v = machine_matrix(ctx, args, label)?;
        ctx.golden(label, &v)?;
    }
    Ok(())
}

// L2-08 — a machine started from a saved state of its history (COW duplication).
fn l2_08(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "hist.mar")?;
    play(&s, "add machine m1")?;
    start(&s, "m1")?;
    stop(&s, "m1")?;
    // The fake kernel writes nothing into the COW: give it a content the copy must carry.
    let hist = s.ok("history m1")?;
    // The root row is a fictive state (no file): the most recent state is the deepest last child.
    let mut row = hist.json["rows"]
        .as_array()
        .and_then(|a| a.last())
        .cloned()
        .ok_or(Fault::Fail("no history row".into()))?;
    while let Some(c) = row["children"].as_array().and_then(|a| a.last()).cloned() {
        row = c;
    }
    let cow = row["fields"]["File name"]
        .as_str()
        .unwrap_or("")
        .to_string();
    next_second();
    let t = mark(&s);
    let r = s.ctl(&format!("history-start {cow}"))?;
    wait_state(&s, "m1", "on", 60)?;
    settle();
    let calls = since(&s, t);
    let cps: Vec<&Call> = spy::of_tool(&calls, "cp");
    let mut n = normalizer(&s);
    ctx.golden("history-start", &json!({"reply": n.json(&r.json), "trace": trace_since(&s, t, &[]), "history": n.json(&s.ok("history m1")?.json)}))?;
    ensure!(r.ok(), "history-start refused: {}", r.raw);
    ensure!(
        cps.iter()
            .any(|c| c.argv.iter().any(|a| a == "--sparse=always")),
        "no sparse COW copy: {:?}",
        cps.iter().map(|c| &c.argv).collect::<Vec<_>>()
    );
    Ok(())
}

// L2-09 — router: guestkind, port 0 default address, Quagga files deposited in the hostfs.
fn l2_09(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "rt.mar")?;
    play(&s, "add router r1 --ports=4\nadd switch s1\nconnect c1 r1:port1 s1:port1\nifconfig-set r1 port1 ipv4-address 10.1.0.1/16")?;
    s.ok("rc-set r1 router rip --field=quagga_rip --enable")?;
    s.ok("rc-set r1 --field=quagga_rip --terminal")?;
    start(&s, "s1")?;
    let t = mark(&s);
    start(&s, "r1")?;
    settle();
    let calls = since(&s, t);
    let uml = spy::of_tool(&calls, "uml");
    ensure!(uml.len() == 1, "one router kernel expected");
    ensure!(
        uml[0].argv.iter().any(|a| a == "guestkind=router"),
        "guestkind=router missing"
    );
    let bp = uml[0].raw["boot_parameters"].as_str().unwrap_or("");
    ensure!(
        bp.contains("ipv4_address_eth0='192.168.1.254'"),
        "port0 default address missing from boot_parameters:\n{bp}"
    );
    // where telnet is installed, the original's marionnet_telnet.sh goes on, and uses rm
    ctx.golden("router-start", &trace_since(&s, t, &["rm"]))?;
    let t = mark(&s);
    stop(&s, "r1")?;
    settle();
    ctx.golden("router-stop", &trace_since(&s, t, &[]))?;
    // The rc file the relay runs in the guest, whole: where the Quagga files go (`cat >` for a
    // selected service, `mv -f … .backup` for one which is not). Added after Step 3.7 found a
    // port writing them relative to the relay's directory, which only real guests noticed.
    play(&s, "add router r2")?;
    s.ok("rc-set r2 router rip --field=quagga_rip --enable")?;
    s.ok("rc-set r2 --field=quagga_bgp --unselect")?;
    start(&s, "r2")?;
    let rcfile = find_file(&s.dir, "marionnet-relay.rcfile", "/r2/")
        .and_then(|p| std::fs::read_to_string(p).ok())
        .ok_or(Fault::Fail(
            "no marionnet-relay.rcfile in the hostfs of r2".into(),
        ))?;
    ctx.golden("router-rcfile", &json!(rcfile.lines().collect::<Vec<_>>()))?;
    Ok(())
}

/// The first file named `name` under `dir` whose path contains `within`.
fn find_file(dir: &std::path::Path, name: &str, within: &str) -> Option<std::path::PathBuf> {
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(f) = find_file(&p, name, within) {
                return Some(f);
            }
        } else if p.file_name().map(|n| n == name).unwrap_or(false)
            && p.display().to_string().contains(within)
        {
            return Some(p);
        }
    }
    None
}

fn proc_state(pid: u32) -> char {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|s| {
            s.rsplit(')')
                .next()
                .map(|x| x.trim_start().chars().next().unwrap_or('?'))
        })
        .unwrap_or('-')
}

fn spawned_pids(calls: &[Call], program: &str) -> Vec<u32> {
    calls
        .iter()
        .filter(|c| c.tool == "setpriv" && c.program().0 == program)
        .filter_map(|c| c.raw.get("pid").and_then(Value::as_u64).map(|p| p as u32))
        .collect()
}

// L2-10 — suspend / resume: SIGSTOP/SIGCONT of the right process; a cable is disconnected.
fn l2_10(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "susp.mar")?;
    play(
        &s,
        "add machine m1\nadd switch s1\nconnect c1 m1:eth0 s1:port1",
    )?;
    start(&s, "s1")?;
    let t0 = mark(&s);
    start(&s, "m1")?;
    settle();
    let calls = since(&s, t0);
    let uml_pid = *spawned_pids(&calls, "linux-6.12.95")
        .first()
        .ok_or(Fault::Fail("no kernel pid".into()))?;
    let cable_wf: Vec<u32> = calls
        .iter()
        .filter(|c| {
            c.tool == "setpriv"
                && c.program().0 == "wirefilter"
                && c.argv.iter().any(|a| a == "--blink")
        })
        .filter_map(|c| c.raw.get("pid").and_then(Value::as_u64).map(|p| p as u32))
        .collect();
    let mut steps = vec![];
    let can_s1 = s.ok("can s1")?.json;
    // the state changes when the signal is sent; on a loaded computer it is received a bit later
    let becomes = |stopped: bool| {
        wait_until(Duration::from_secs(5), || {
            (proc_state(uml_pid) == 'T') == stopped
        })
    };
    s.ok("suspend m1")?;
    wait_state(&s, "m1", "sleeping", 30)?;
    let suspended = becomes(true);
    s.ok("resume m1")?;
    wait_state(&s, "m1", "on", 30)?;
    let resumed = becomes(false);
    ensure!(
        suspended && resumed,
        "the kernel's process: suspended={suspended} resumed={resumed}, now {}",
        proc_state(uml_pid)
    );
    steps.push(json!({"machine": {"suspended": "T", "resumed": "running"}}));
    let t = mark(&s);
    s.ok("suspend c1")?;
    settle();
    let gone = cable_wf.iter().all(|p| !crate::session::pid_alive(*p));
    ensure!(gone, "suspending the cable did not stop its wirefilter");
    let susp_trace = trace_since(&s, t, &[]);
    let t = mark(&s);
    s.ok("resume c1")?;
    settle();
    let res_calls = since(&s, t);
    ensure!(
        count_spawns(&res_calls, "wirefilter") == 1,
        "resuming the cable should spawn one wirefilter"
    );
    let mut n = normalizer(&s);
    ctx.golden("suspend-resume", &json!({"can_s1": n.json(&can_s1), "steps": steps, "cable_suspend": susp_trace, "cable_resume": trace_since(&s, t, &[])}))?;
    Ok(())
}

// L2-11 — stop / poweroff / restart: the mconsole conversation and the kill policy.
fn l2_11(ctx: &mut Ctx) -> R {
    let mut obs = serde_json::Map::new();
    // a cooperative guest
    {
        let s = launch_l2(ctx)?;
        new_project(&s, "stop.mar")?;
        play(&s, "add machine m1\nadd machine m2\nadd machine m3")?;
        for m in ["m1", "m2", "m3"] {
            start(&s, m)?;
        }
        let t = mark(&s);
        stop(&s, "m1")?;
        settle();
        obs.insert("stop".into(), trace_since(&s, t, &[]));
        let t = mark(&s);
        s.ok("poweroff m2")?;
        wait_state(&s, "m2", "off", 60)?;
        settle();
        obs.insert("poweroff".into(), trace_since(&s, t, &[]));
        let t = mark(&s);
        s.ok("restart m3")?;
        settle();
        wait_state(&s, "m3", "on", 60)?;
        settle();
        obs.insert("restart".into(), trace_since(&s, t, &[]));
    }
    // A guest that ACCEPTS `cad' but never stops: one cad (it was accepted), the component
    // is off for the model, and the deferred hierarchy kill (75 s) removes the process.
    {
        let mut o = l2_opts();
        o.extra_env
            .push(("MRN_FAKE_UML_IGNORE".into(), "cad".into()));
        let s = ctx.launch(&o)?;
        new_project(&s, "stubborn.mar")?;
        play(&s, "add machine m1")?;
        let t0 = mark(&s);
        start(&s, "m1")?;
        let pid = *spawned_pids(&since(&s, t0), "linux-6.12.95")
            .first()
            .ok_or(Fault::Fail("no kernel pid".into()))?;
        let t = mark(&s);
        let t_stop = std::time::Instant::now();
        s.ok("stop m1")?;
        wait_state(&s, "m1", "off", 120)?;
        let died = wait_until(Duration::from_secs(150), || !crate::session::pid_alive(pid));
        let after = t_stop.elapsed().as_secs();
        let calls = since(&s, t);
        let cmds: Vec<String> = spy::of_tool(&calls, "mconsole")
            .iter()
            .filter_map(|c| c.str("command").map(String::from))
            .collect();
        ensure!(
            cmds == vec!["cad".to_string()],
            "accepted cad: expected one cad, got {cmds:?}"
        );
        ensure!(
            died && (60..=110).contains(&after),
            "stubborn guest: killed={died} after {after}s (deferred kill is 75 s)"
        );
        obs.insert(
            "guest-accepts-cad-but-stays".into(),
            json!({"mconsole": cmds, "killed_within_deadline": true}),
        );
    }
    // A guest that REFUSES `cad' (mconsole error): 5 cad, then halt.
    {
        let mut o = l2_opts();
        o.extra_env
            .push(("MRN_FAKE_UML_REFUSE".into(), "cad".into()));
        let s = ctx.launch(&o)?;
        new_project(&s, "refusing.mar")?;
        play(&s, "add machine m1")?;
        start(&s, "m1")?;
        let t = mark(&s);
        s.ok("stop m1")?;
        wait_state(&s, "m1", "off", 120)?;
        settle();
        let calls = since(&s, t);
        let cmds: Vec<String> = spy::of_tool(&calls, "mconsole")
            .iter()
            .filter_map(|c| c.str("command").map(String::from))
            .collect();
        ensure!(
            cmds.iter().filter(|c| *c == "cad").count() == 5
                && cmds.last().map(String::as_str) == Some("halt"),
            "refused cad: expected 5×cad then halt, got {cmds:?}"
        );
        obs.insert("guest-refuses-cad".into(), trace_since(&s, t, &[]));
    }
    ctx.golden("stop-poweroff-restart", &Value::Object(obs))?;
    Ok(())
}

// L2-12 — collective actions: start-all (sequential), shutdown-all, poweroff-all.
fn l2_12(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "all.mar")?;
    play(&s, "add machine m1\nadd machine m2\nadd switch s1\nadd hub h1\nadd cloud k1\nadd world_gateway g1")?;
    play(&s, "connect c1 m1:eth0 s1:port1\nconnect c2 m2:eth0 h1:port1\nconnect c3 h1:port2 s1:port2 --crossover\nconnect c4 k1:port0 s1:port3\nconnect c5 k1:port1 g1:port1")?;
    let t = mark(&s);
    s.ok("start-all")?;
    let r = s.ctl("wait-all --state=on --timeout=120")?;
    ensure!(r.ok(), "start-all: {}", r.raw);
    settle();
    let start_calls = since(&s, t);
    let order: Vec<String> = spy::all_spawned_programs(&start_calls);
    let t = mark(&s);
    s.ok("shutdown-all")?;
    let r = s.ctl("wait-all --state=off --timeout=180")?;
    ensure!(r.ok(), "shutdown-all: {}", r.raw);
    settle();
    // parallel shutdown: compare as a sorted multiset
    let mut down: Vec<String> = trace_since(&s, t, &[])
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.to_string())
        .collect();
    down.sort();
    s.ok("start-all")?;
    s.ctl("wait-all --state=on --timeout=120")?;
    settle();
    let t = mark(&s);
    s.ok("poweroff-all")?;
    let r = s.ctl("wait-all --state=off --timeout=120")?;
    ensure!(r.ok(), "poweroff-all: {}", r.raw);
    settle();
    let mut poff: Vec<String> = trace_since(&s, t, &[])
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.to_string())
        .collect();
    poff.sort();
    let mut counts = serde_json::Map::new();
    for p in &order {
        *counts.entry(p.clone()).or_insert(json!(0)) =
            json!(counts.get(p).and_then(Value::as_u64).unwrap_or(0) + 1);
    }
    ctx.golden(
        "collective",
        &json!({"start_all_spawn_counts": counts, "shutdown_all": down, "poweroff_all": poff}),
    )?;
    Ok(())
}

// L2-13 — save and open: tar command lines, exclusions computed from the history.
fn l2_13(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    let p = new_project(&s, "tarred.mar")?;
    play(
        &s,
        "add machine m1\nadd switch s1\nconnect c1 m1:eth0 s1:port1",
    )?;
    start(&s, "m1")?;
    stop(&s, "m1")?;
    start(&s, "m1")?;
    stop(&s, "m1")?;
    let t = mark(&s);
    save(&s)?;
    settle();
    let save_trace = trace_since(&s, t, &[]);
    s.ok("close --no-save")?;
    let t = mark(&s);
    s.ok(&format!("open {} --timeout=60", p.display()))?;
    settle();
    let open_trace = trace_since(&s, t, &[]);
    let t = mark(&s);
    s.ok("close --no-save")?;
    settle();
    ctx.golden(
        "save-open-close",
        &json!({"save": save_trace, "open": open_trace, "close": trace_since(&s, t, &[])}),
    )?;
    Ok(())
}

// L2-14 — NAT bridge, real gate: the privileged verbs, in order, start and stop.
fn l2_14(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "nat.mar")?;
    play(&s, "add nat_bridge nb1\nset nb1 network_address 192.168.211.0\nadd machine m1\nconnect c1 m1:eth0 nb1:port1")?;
    let t = mark(&s);
    let r = s.ctl("start nb1")?;
    let w = s.ctl("wait nb1 --state=on --timeout=60")?;
    settle();
    let started = trace_since(&s, t, &[]);
    let notif = s.ok("notifications")?.json;
    ensure!(
        r.ok() && w.ok(),
        "nat bridge did not start: {} / {} / {}",
        r.raw,
        w.raw,
        notif
    );
    let ipt = sh("iptables-save | grep -c marionnet-natbridge || true")?;
    let t = mark(&s);
    stop(&s, "nb1")?;
    settle();
    let stopped = trace_since(&s, t, &[]);
    let left = sh("iptables-save | grep -c 'marionnet-natbridge.*192.168.211' || true")?;
    ensure!(left.trim() == "0", "iptables rules left after stop: {left}");
    ensure!(
        ipt.trim() != "0",
        "no iptables rule tagged while the bridge ran"
    );
    ctx.golden("nat-bridge", &json!({"start": started, "stop": stopped}))?;
    Ok(())
}

// L2-15 — LAN bridge (world_bridge) with a stubbed host script and a test bridge.
fn l2_15(ctx: &mut Ctx) -> R {
    let br = format!("mrnbrt{}", rand_u32() % 10000);
    sh(&format!(
        "ip link add {br} type bridge && ip link set {br} up"
    ))?;
    let res = (|| -> R {
        let mut o = l2_opts();
        o.extra_env.push((
            "MARIONNET_LANBRIDGE_SCRIPT".into(),
            stub("fake-lanbridge.sh").display().to_string(),
        ));
        o.extra_env.push(("MRN_TEST_BRIDGE".into(), br.clone()));
        let s = ctx.launch(&o)?;
        new_project(&s, "lan.mar")?;
        play(
            &s,
            "add world_bridge wb1\nadd machine m1\nconnect c1 m1:eth0 wb1:port1",
        )?;
        let t = mark(&s);
        s.ok("start wb1")?;
        let w = s.ctl("wait wb1 --state=on --timeout=60")?;
        settle();
        let started = trace_since(&s, t, &[]);
        ensure!(
            w.ok(),
            "LAN bridge did not start: {} {}",
            w.raw,
            s.ok("notifications")?.raw
        );
        let enslaved = sh(&format!("ip -o link show master {br} | wc -l"))?;
        ensure!(
            enslaved.trim() == "1",
            "the tap is not enslaved to the test bridge"
        );
        let t = mark(&s);
        stop(&s, "wb1")?;
        settle();
        let mut n = Normalizer::new().with_literal(br.clone(), "<TESTBRIDGE>");
        let stopped = trace_since(&s, t, &[]);
        ctx.golden(
            "lan-bridge",
            &n.json(&json!({"start": started, "stop": stopped})),
        )?;
        Ok(())
    })();
    let _ = sh(&format!("ip link del {br}"));
    res
}
use crate::norm::Normalizer;

// L2-16 — what a session does at startup, and the purge of orphan taps.
fn l2_16(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    let calls = spy::read(&s.spy_log());
    let mut tools: Vec<String> = calls.iter().map(|c| c.tool.clone()).collect();
    tools.dedup();
    let summary = trace_since(&s, 0, &["dot"]);
    let mut n = normalizer(&s);
    let probes: Vec<Value> = calls
        .iter()
        .filter(|c| c.tool == "sudo" || c.tool == "which")
        .map(|c| n.json(&json!([c.tool, c.argv])))
        .collect();
    ensure!(
        probes
            .iter()
            .any(|p| p[1] == json!(["-n", "marionnet-tap.sh", "probe"])),
        "no tap probe at startup: {probes:?}"
    );
    for d in ["vde_switch", "slirpvde", "dot"] {
        ensure!(
            probes.iter().any(|p| p[0] == "which" && p[1] == json!([d])),
            "no dependency check for {d}"
        );
    }
    ctx.golden("startup", &json!({"probes": probes, "trace": summary}))?;
    Ok(())
}

// L2-17 — unexpected deaths: a hublet of a running switch, the wirefilter of a cable.
fn l2_17(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "death.mar")?;
    play(
        &s,
        "add switch s1\nadd hub h1\nconnect c1 s1:port1 h1:port1 --crossover",
    )?;
    let t0 = mark(&s);
    start(&s, "s1")?;
    start(&s, "h1")?;
    settle();
    let calls = since(&s, t0);
    // the cable's wirefilter: the one joining two hublets with --blink
    let cable_pid = calls
        .iter()
        .filter(|c| {
            c.tool == "setpriv"
                && c.program().0 == "wirefilter"
                && c.argv.iter().any(|a| a == "--blink")
        })
        .filter_map(|c| c.raw.get("pid").and_then(Value::as_u64))
        .next_back()
        .ok_or(Fault::Fail("no cable wirefilter".into()))? as u32;
    let t = mark(&s);
    unsafe { libc::kill(cable_pid as i32, libc::SIGKILL) };
    std::thread::sleep(Duration::from_secs(4));
    let after_cable = since(&s, t);
    let respawned = count_spawns(&after_cable, "wirefilter");
    let ls1 = s.ok("ls")?.json;
    let said_of_cable = said_of(&s, cable_pid)?;
    // a hublet of the switch: the first vde_switch -x -n 3 of the trace
    let hub_pid = calls
        .iter()
        .filter(|c| {
            c.tool == "setpriv"
                && c.program().0 == "vde_switch"
                && c.argv.iter().any(|a| a.contains("hublet-"))
        })
        .filter_map(|c| c.raw.get("pid").and_then(Value::as_u64))
        .next()
        .ok_or(Fault::Fail("no hublet".into()))? as u32;
    let t = mark(&s);
    unsafe { libc::kill(hub_pid as i32, libc::SIGKILL) };
    std::thread::sleep(Duration::from_secs(5));
    let ls2 = s.ok("ls")?.json;
    let trace = trace_since(&s, t, &[]);
    let said_of_hublet = said_of(&s, hub_pid)?;
    let mut n = normalizer(&s);
    ctx.golden("deaths", &n.json(&json!({
        "cable_killed": {"respawned_wirefilters": respawned, "ls": ls1, "trace": trace, "said": said_of_cable},
        "hublet_killed": {"ls": ls2, "said": said_of_hublet},
    })))?;
    ensure!(
        respawned == 1,
        "the cable's wirefilter was not restarted ({respawned})"
    );
    match ctx.backend {
        Backend::Oracle => Ok(()),
        _ => a_cable_that_never_runs(ctx),
    }
}

/// What the user is told of the death of `pid` (the original takes some seconds).
fn said_of(s: &Session, pid: u32) -> Result<Value, Fault> {
    let of_it = format!("pid {pid} ");
    let t0 = Instant::now();
    loop {
        let notes = s.ok("notifications")?.json["notifications"].clone();
        let note = notes.as_array().into_iter().flatten().find(|n| {
            let body = n["body"].as_str().unwrap_or_default();
            body.contains(&of_it)
        });
        if let Some(n) = note {
            let body = n["body"].as_str().unwrap_or_default();
            return Ok(json!([n["title"], body.replace(&of_it, "pid <pid> ")]));
        }
        if t0.elapsed() > Duration::from_secs(30) {
            return Ok(json!("nothing"));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// In place of `wirefilter`: while there is a file `broken` beside it, that of a cable ends as
/// soon as it starts.
const BROKEN_WIREFILTER: &str = r#"#!/bin/bash
case "$*" in *--blink*)
  echo "$$" >> "${0%/*}/started"
  [[ ! -e ${0%/*}/broken ]] || exit 1
esac
exec wirefilter "$@"
"#;

/// The program of the cables ends as soon as it starts, every time (a broken installation). The
/// original starts it again every two seconds, for ever; the port three times in all, then when
/// it is asked to.
fn a_cable_that_never_runs(ctx: &Ctx) -> R {
    let programs = ctx.env.scratch.join("broken-programs");
    std::fs::create_dir_all(&programs)?;
    let real = sh("command -v vde_switch")?;
    let _ = std::os::unix::fs::symlink(real.trim(), programs.join("vde_switch"));
    let ours = |name: &str| programs.join(name);
    std::fs::write(ours("wirefilter"), BROKEN_WIREFILTER)?;
    for file in ["started", "broken"] {
        std::fs::write(ours(file), "")?;
    }
    sh(&format!(
        "chmod 777 '{0}' '{0}/wirefilter' '{0}/started'",
        programs.display()
    ))?;
    let mut o = l2_opts();
    let prefix = format!("{}/", programs.display());
    o.extra_env.push(("MARIONNET_VDE_PREFIX".into(), prefix));
    let s = ctx.launch(&o)?;
    let starts = || std::fs::read_to_string(ours("started")).map_or(0, |t| t.lines().count());
    let last_words = || -> Result<String, Fault> {
        let notes = s.ok("notifications")?.json["notifications"].clone();
        let last = notes.as_array().and_then(|n| n.last());
        let body = last.and_then(|n| n["body"].as_str());
        Ok(body.unwrap_or_default().to_string())
    };
    new_project(&s, "broken.mar")?;
    play(
        &s,
        "add switch s1\nadd hub h1\nconnect c1 s1:port1 h1:port1 --crossover",
    )?;
    start(&s, "s1")?;
    start(&s, "h1")?;
    wait_until(Duration::from_secs(10), || starts() >= 3);
    std::thread::sleep(Duration::from_secs(2));
    let (tries, said) = (starts(), last_words()?);
    ensure!(
        tries == 3 && said.contains("\"c1\" carries nothing now"),
        "a cable that ends at once was started {tries} times: {said}"
    );
    std::fs::remove_file(ours("broken"))?;
    s.ok("suspend c1")?;
    let unplugged = || s.ctl("can c1").is_ok_and(|r| r.raw.contains("\"resume\""));
    wait_until(Duration::from_secs(10), unplugged);
    s.ok("resume c1")?;
    wait_until(Duration::from_secs(10), || starts() > 3);
    std::thread::sleep(Duration::from_secs(1));
    let (tries, said_then) = (starts(), last_words()?);
    ensure!(
        tries == 4 && said_then == said,
        "when it was asked for: {tries} starts, {said_then}"
    );
    Ok(())
}

// L2-18 — the mconsole packets themselves: size, magic, version, for every verb used.
fn l2_18(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "mc.mar")?;
    play(&s, "add machine m1\nadd machine m2")?;
    start(&s, "m1")?;
    start(&s, "m2")?;
    stop(&s, "m1")?;
    s.ok("poweroff m2")?;
    wait_state(&s, "m2", "off", 60)?;
    settle();
    let calls = spy::read(&s.spy_log());
    let packets: Vec<Value> = spy::of_tool(&calls, "mconsole")
        .iter()
        .map(|c| json!({"umid": c.raw["umid"], "command": c.raw["command"], "len": c.raw["packet_len"], "magic_ok": c.raw["magic_ok"], "version": c.raw["version"]}))
        .collect();
    ensure!(!packets.is_empty(), "no mconsole packet observed");
    for p in &packets {
        ensure!(
            p["len"] == 524 && p["magic_ok"] == true && p["version"] == 2,
            "bad packet {p}"
        );
    }
    ctx.golden("packets", &Value::Array(packets))?;
    Ok(())
}

// L2-19 — exec / report / log through the hostfs file protocol (guest side = fake kernel).
fn l2_19(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "exec.mar")?;
    play(&s, "add machine m1")?;
    start(&s, "m1")?;
    let mut n = normalizer(&s);
    let mut out = vec![];
    for line in [
        "exec m1 ip -br addr --timeout=20",
        "exec m1 echo two words --timeout=20",
        "report m1 --timeout=20",
        "log m1 exec",
        "log m1 report",
        "log m1 nosuchlog",
        "exec nosuch true",
    ] {
        let r = s.ctl(line)?;
        out.push(n.json(&json!({"request": line, "reply": r.json})));
    }
    let calls = spy::read(&s.spy_log());
    let execs: Vec<Value> = spy::of_tool(&calls, "guest-exec")
        .iter()
        .map(|c| n.json(&json!([c.raw["head"], c.raw["command"]])))
        .collect();
    ensure!(
        execs.len() == 2,
        "the guest saw {} exec requests, expected 2",
        execs.len()
    );
    ctx.golden(
        "exec-report",
        &json!({"replies": out, "guest_requests": execs}),
    )?;
    Ok(())
}

/// What a live vde_switch reports that depends on timing: packet counters (BPDUs, ARP),
/// MAC ages, endpoint ids (order of connection) and the pids in endpoint descriptions.
fn scrub_switch_info(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, x)| {
                    let x = if ["in_pkts", "in_bytes", "out_pkts", "out_bytes", "age", "id"]
                        .contains(&k.as_str())
                        && x.is_number()
                    {
                        json!("<volatile>")
                    } else {
                        scrub_switch_info(x)
                    };
                    (k.clone(), x)
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(scrub_switch_info).collect()),
        Value::String(t) => {
            // the raw lines of the tables repeat the volatile numbers
            let t = regex::Regex::new(r"(?i)pid=[0-9]+")
                .unwrap()
                .replace_all(t, "pid=<pid>");
            let t = regex::Regex::new(r"\bage [0-9]+")
                .unwrap()
                .replace_all(&t, "age <n>");
            // vde_switch right-aligns the counters: the padding grows with the number of
            // digits, which follows the traffic, so it goes with the number
            let t = regex::Regex::new(r"\b(pkts|bytes|endpoint ID) +[0-9]+")
                .unwrap()
                .replace_all(&t, "$1 <n>");
            Value::String(t.to_string())
        }
        x => x.clone(),
    }
}

// L2-20 — switch-info against a real vde_switch (management socket).
fn l2_20(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "si.mar")?;
    play(
        &s,
        "add switch s1 --ports=6\nadd hub h1\nconnect c1 s1:port2 h1:port1 --crossover",
    )?;
    s.ok("rc-set s1 vlan/create 20 --enable")?;
    s.ok("set s1 activate_fstp true")?;
    start(&s, "s1")?;
    start(&s, "h1")?;
    settle();
    let mut n = normalizer(&s);
    let mut out = vec![];
    for line in [
        "switch-info s1",
        "switch-info s1 ports",
        "switch-info s1 vlans",
        "switch-info s1 fstp",
        "switch-info s1 macs",
        "switch-info s1 bogus",
        "switch-info h1",
    ] {
        out.push(n.json(&json!({"request": line, "reply": scrub_switch_info(&s.ctl(line)?.json)})));
    }
    ctx.golden("switch-info", &Value::Array(out))?;
    Ok(())
}

// L2-21 — errors on the privileged boundary: each symbolic code of the NAT bridge script.
fn l2_21(ctx: &mut Ctx) -> R {
    let mut obs = serde_json::Map::new();
    for code in [
        "E_SUDO_DENIED",
        "E_SUBNET_IN_USE",
        "E_NO_DNSMASQ",
        "E_NO_IPROUTE2",
        "E_SOMETHING_UNKNOWN",
    ] {
        let mut o = l2_opts();
        o.extra_env.push((
            "MARIONNET_NATBRIDGE_SCRIPT".into(),
            stub("fake-natbridge.sh").display().to_string(),
        ));
        o.extra_env.push(("MRN_NATBRIDGE_CODE".into(), code.into()));
        let s = ctx.launch(&o)?;
        new_project(&s, "nbe.mar")?;
        play(&s, "add nat_bridge nb1")?;
        let r = s.ctl("start nb1")?;
        std::thread::sleep(Duration::from_secs(3));
        let ls = s.ok("ls")?.json;
        let notes = s.ok("notifications")?.json;
        let mut n = normalizer(&s);
        obs.insert(
            code.into(),
            n.json(&json!({"start": r.json, "ls": ls, "notifications": notes["notifications"]})),
        );
    }
    ctx.golden("natbridge-errors", &Value::Object(obs))?;
    Ok(())
}

// L2-22 — the drawing: the DOT text the oracle writes to `tmp/sketch.dot` (and renders with
// `dot`), compared with the port of its generator (`marionnet_core::dot`) on the archive the
// session saved. Every kind, labels (node, cable, a gateway's and a NAT bridge's address),
// straight, crossover and incorrect cables, and tuned drawing options (direction, curves,
// spacing, label distance, icon size, a shuffled order, a reversed cable). Added for Phase 4
// (docs/FASE4-PLAN.md, B5): the GUI places the components of an oracle project with it.
const DOT_TOPOLOGY: &str = "add machine m1 --label=web
add machine m2
add router r1
add switch s1 --label=core
add hub h1
add cloud k1
add world_gateway g1
add nat_bridge nb1 --label=internet
add world_bridge wb1
connect c1 m1:eth0 s1:port1
connect c2 r1:port0 s1:port2
connect c3 s1:port3 h1:port1 --crossover
connect c4 h1:port2 k1:port0
connect c5 k1:port1 g1:port1
connect c6 nb1:port1 s1:port4
connect c7 wb1:port1 r1:port1
connect c8 m2:eth0 r1:port2
set c3 label uplink";

/// The images directory of a drawing, whatever the installation.
fn normalize_dot(text: &str) -> Vec<String> {
    let re = regex::Regex::new(r#"SRC="[^"]*/ico\."#).unwrap();
    text.lines()
        .map(|l| re.replace_all(l, "SRC=\"<IMAGES>/ico.").into_owned())
        .collect()
}

/// The DOT the core makes of an archive (with the session's images installed).
fn core_sketch(s: &Session, archive: &std::path::Path) -> Result<String, Fault> {
    use marionnet_core::{inventory::Inventory, project::State};
    let inv = Inventory::from_dirs(&[s.env().kernels_dir()], &[s.env().filesystems_dir()]);
    let mut st = State::new(std::sync::Arc::new(inv));
    st.open_project(archive);
    if !st.active() {
        return fail(format!("the core cannot open {}", archive.display()));
    }
    let text = marionnet_core::dot::sketch(&st.net, "<IMAGES>/");
    st.close();
    Ok(text)
}

/// The oracle's `tmp/sketch.dot`, once it has stopped changing.
fn oracle_sketch(s: &Session, root: &str) -> Result<String, Fault> {
    let within = format!("/{root}/tmp/");
    let t0 = std::time::Instant::now();
    let mut last: Option<(std::time::SystemTime, String)> = None;
    while t0.elapsed() < Duration::from_secs(30) {
        if let Some(p) = find_file(&s.dir, "sketch.dot", &within) {
            if let (Ok(m), Ok(t)) = (
                std::fs::metadata(&p).and_then(|m| m.modified()),
                std::fs::read_to_string(&p),
            ) {
                if t.contains("END of digraph") {
                    if let Some((lm, lt)) = &last {
                        if *lm == m && *lt == t {
                            return Ok(t);
                        }
                    }
                    last = Some((m, t));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(1500));
    }
    fail("the oracle wrote no stable tmp/sketch.dot")
}

fn l2_22(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    let built = new_project(&s, "dot.mar")?;
    play(&s, DOT_TOPOLOGY)?;
    save(&s)?;
    s.ok("close --no-save")?;
    let tuned = mar_path(&s, "dottuned.mar");
    rewrite_mar(&s, &built, &tuned, |root| {
        edit_json(&root.join("netmodel/dotoptions.json"), |doc| {
            if let Some(attrs) = doc["roots"][0]["attrs"].as_array_mut() {
                for a in attrs.iter_mut() {
                    let v = match a[0].as_str().unwrap_or("") {
                        "rankdir" => "LR",
                        "curved_lines" => "true",
                        "nodesep" => "0.8",
                        "labeldistance" => "2.",
                        "iconsize" => "small",
                        "inverted_cable_names" => "c2",
                        "shuffler_indexes" => "1 0 2 3 4 5 6 7 8",
                        _ => continue,
                    };
                    a[1] = json!(v);
                }
            }
        })
    })?;
    let r = s.ctl(&format!("open {} --timeout=60", tuned.display()))?;
    ensure!(r.ok(), "open refused: {}", r.raw);
    save(&s)?;
    let core = normalize_dot(&core_sketch(&s, &tuned)?);
    if ctx.backend == crate::session::Backend::Oracle {
        let oracle = normalize_dot(&oracle_sketch(&s, "dot")?); // the root inside the archive
        if oracle != core {
            let first = oracle
                .iter()
                .zip(core.iter())
                .position(|(a, b)| a != b)
                .unwrap_or(oracle.len().min(core.len()));
            return fail(format!(
                "the core's DOT differs from the oracle's at line {}: oracle {:?} / core {:?}",
                first + 1,
                oracle.get(first),
                core.get(first)
            ));
        }
        ctx.golden("sketch", &json!(oracle))?;
    } else {
        ctx.golden("sketch", &json!(core))?;
    }
    Ok(())
}

// L2-24 — `wait --ready`: the guest says it is ready by writing <hostfs>/marionnet-guest-ready
// (a scenario writes it from its startup script; here the test writes it, the fake kernel
// boots nothing). Counted only on a running component, and only if newer than the current
// boot_parameters. Added for Phase 4 (the core never answered `ready`).
fn ready_answer(r: &crate::ctl::Reply) -> Value {
    let num = regex::Regex::new(r"[0-9]+\.[0-9]s").expect("regex");
    json!({
        "ok": r.json["ok"],
        "error": r.json["error"],
        "ready": r.json["ready"],
        "line": r.json["line"],
        "detail": r.json["detail"].as_str().map(|d| num.replace_all(d, "<t>s").to_string()),
    })
}

fn l2_24(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "ready.mar")?;
    play(&s, "add machine m1\nadd switch s1")?;
    let hostfs = PathBuf::from(
        s.ok("rc-get m1")?.json["hostfs"]
            .as_str()
            .ok_or(Fault::Fail("no hostfs in rc-get".into()))?,
    );
    let w = |t: &str| s.ctl(&format!("wait m1 --ready --timeout={t}"));
    let never = w("1")?;
    start(&s, "m1")?;
    let no_marker = w("1")?;
    let marker = hostfs.join("marionnet-guest-ready");
    std::fs::write(&marker, "step 3 done\nand more\n")?;
    crate::session::chown_tree(&marker, s.env());
    let ready = w("5")?;
    stop(&s, "m1")?;
    let stopped = w("1")?;
    std::thread::sleep(Duration::from_millis(1100));
    start(&s, "m1")?;
    let stale = w("1")?;
    let switch = s.ctl("wait s1 --ready --timeout=1")?;
    let ghost = s.ctl("wait ghost --ready --timeout=1")?;
    ctx.golden(
        "wait-ready",
        &json!({
            "never_started": ready_answer(&never),
            "no_marker": ready_answer(&no_marker),
            "ready": ready_answer(&ready),
            "stopped": ready_answer(&stopped),
            "stale_marker": ready_answer(&stale),
            "switch": ready_answer(&switch),
            "unknown": ready_answer(&ghost),
        }),
    )?;
    ensure!(ready.ok(), "the marker was not seen: {}", ready.raw);
    Ok(())
}

// L2-23 — deleting snapshots: `history-del` of one state, and `--except` (every state of the
// component but this one and its root, `treeview_history.ml`, delete_states_except_this);
// the children of a deleted state are lifted up (`Forest.filter`). Added for Phase 4 (the
// GUI's snapshot menu is these verbs).
fn history_chain(s: &Session) -> Result<Vec<(usize, String)>, Fault> {
    fn walk(rows: &Value, depth: usize, out: &mut Vec<(usize, String)>) {
        for r in rows.as_array().into_iter().flatten() {
            out.push((
                depth,
                r["fields"]["File name"].as_str().unwrap_or("").to_string(),
            ));
            walk(&r["children"], depth + 1, out);
        }
    }
    let mut v = vec![];
    walk(&s.ok("history m1")?.json["rows"], 0, &mut v);
    Ok(v)
}

fn l2_23(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "snap.mar")?;
    play(&s, "add machine m1")?;
    for _ in 0..3 {
        next_second();
        start(&s, "m1")?;
        stop(&s, "m1")?;
    }
    let chain = history_chain(&s)?;
    ensure!(
        chain.len() >= 4,
        "three runs leave at least four states: {chain:?}"
    );
    let mut n = normalizer(&s);
    let before = n.json(&s.ok("history m1")?.json);
    // one state in the middle of the chain
    let middle = chain[2].1.clone();
    let del = s.ctl(&format!("history-del {middle}"))?;
    let after_del = n.json(&s.ok("history m1")?.json);
    // two more runs, then all but one (in the middle again) and the root
    for _ in 0..2 {
        next_second();
        start(&s, "m1")?;
        stop(&s, "m1")?;
    }
    let chain = history_chain(&s)?;
    let middle = chain[2].1.clone();
    let except = s.ctl(&format!("history-del {middle} --except"))?;
    let after_except = n.json(&s.ok("history m1")?.json);
    // a single state left: refused
    let last = history_chain(&s)?;
    let lone = match last.as_slice() {
        [_, (_, c)] => Some(n.json(&s.ctl(&format!("history-del {c}"))?.json)),
        _ => None,
    };
    // `removed` is sorted by file name on both sides, and the names are drawn at random: a set
    let as_set = |mut v: Value| {
        if let Some(a) = v.get_mut("removed").and_then(Value::as_array_mut) {
            a.sort_by_key(|x| x.to_string());
        }
        v
    };
    ctx.golden(
        "history-del",
        &json!({
            "before": before,
            "del": as_set(n.json(&del.json)), "after_del": after_del,
            "except": as_set(n.json(&except.json)), "after_except": after_except,
            "lone": lone.map(as_set),
        }),
    )?;
    ensure!(
        del.ok() && except.ok(),
        "history-del refused: {} / {}",
        del.raw,
        except.raw
    );
    Ok(())
}

// L2-25 — what a component accepts, and how it refuses, in each of its states: the same
// requests with no project open, then while a machine and a switch are off, on and sleeping, and
// off again after a run. The verbs are exercised one by one elsewhere; here each one meets each
// state (added after a review found that the export of a running machine's disk was accepted,
// and that `ifconfig-set` never restarted the machine it was asked to restart).
fn l2_25(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    let copy = mar_path(&s, "copy.mar").display().to_string();
    let missing = mar_path(&s, "missing.mar").display().to_string();
    let seconds = regex::Regex::new(r"\b[0-9]+\.[0-9]s\b").expect("a valid expression");
    let mut all = serde_json::Map::new();
    for state in ["closed", "off", "on", "sleeping", "off-again"] {
        match state {
            "off" => {
                new_project(&s, "every.mar")?;
                play(&s, "add machine m1 --ports=2\nadd machine m2\nadd switch s1\nconnect c1 m1:eth0 s1:port1")?;
                save(&s)?;
            }
            "on" => {
                start(&s, "m1")?;
                next_second();
                start(&s, "s1")?;
            }
            "sleeping" => {
                for c in ["m1", "s1"] {
                    s.ok(&format!("suspend {c}"))?;
                    wait_state(&s, c, "sleeping", 60)?;
                }
            }
            "off-again" => {
                for c in ["m1", "s1"] {
                    s.ok(&format!("resume {c}"))?;
                    wait_state(&s, c, "on", 60)?;
                    stop(&s, c)?;
                }
            }
            _ => {}
        }
        // its last disk state, and the first one
        let chain = match state {
            "closed" => vec![],
            _ => history_chain(&s)?,
        };
        let last = chain.last().map_or("LAST".into(), |(_, c)| c.clone());
        let first = chain.first().map_or("FIRST".into(), |(_, c)| c.clone());
        let mut lines: Vec<String> = r#"
            status
            ls
            ls --can=start
            ls --can=stop
            ls --can=suspend
            ls --can=resume
            can
            can m1
            can m2
            can s1
            can c1
            get m1
            get s1
            get c1
            set m1 memory 96
            set m1 port_no 9
            set m1 distrib debian-wheezy-08367
            set m1 kernel linux-6.12.95
            set m1 variant none
            set m1 console_no 2
            set m1 console_no 1
            set m1 label ciao
            set s1 port_no 6
            set s1 port_no 4
            set s1 activate_fstp true
            set s1 activate_fstp false
            set c1 label ciao
            rename m1 m9
            rename m9 m1
            rename s1 s9
            rename s9 s1
            rename c1 c9
            rename c9 c1
            rc-set m1 echo ciao --enable
            rc-get m1
            rc-set m1 --disable
            rc-set s1 vlan/create 5 --enable
            rc-set s1 --disable
            ifconfig-set m1 eth0 mtu 1400
            ifconfig-set m1 eth0 mtu 1500 --no-restart
            ifconfig-set m1 eth0 mtu 1501 --no-restart
            ifconfig-set m1 eth0 mtu 1500 --no-restart
            ifconfig m1
            defects-set m1 eth0 inward loss 10
            defects-set m1 eth0 inward loss 11 --no-restart
            defects-set m1 eth0 inward loss 0 --no-restart
            defects-set s1 port1 outward loss 10 --no-restart
            defects-set s1 port1 outward loss 0 --no-restart
            defects m1
            connect c2 m1:eth1 s1:port2
            get c2
            suspend c2
            suspend c2
            resume c2
            resume c2
            start c2
            stop c2
            poweroff c2
            restart c2
            del c2
            connect c3 m1:eth0 s1:port3
            log m1 boot
            log m1 nothing
            log s1
            switch-info s1 ports
            report s1
            report m1 --timeout=1
            exec s1 true
            exec m1 true --timeout=1
            wait m1 --ready --timeout=1
            wait m2 --state=on --timeout=1
            wait-all --state=sleeping --timeout=1
            documents
            history m1
            history-set LAST comment ciao
            history-export LAST v1
            history-export LAST v1
            history-export LAST v1 --force
            history-export LAST 9bad
            history-export FIRST v0
            add machine m9 --distrib=debian-wheezy-08367 --variant=v1
            get m9 variant
            del m9
            open MISSING
            close
        "#
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
        // what this state refuses (accepted, it would leave the state: L2-26)
        lines.extend(
            match state {
                "on" => "start m1\nstart s1\nresume m1\nresume s1\ndel m1\ndel s1",
                "sleeping" => "start m1\nstart s1\nsuspend m1\nsuspend s1\ndel m1\ndel s1",
                _ => "stop m1\nsuspend m1\nresume m1\nrestart m1\npoweroff m1\nstop s1\nsuspend s1\nresume s1\nrestart s1\npoweroff s1",
            }
            .lines()
            .map(String::from),
        );
        if !state.starts_with("off") {
            lines.extend(["save", "save-as COPY", "history-start LAST"].map(String::from));
        }
        if state == "closed" {
            // the original looks for the log of a project that is not there, and says where its
            // own code stumbled
            lines.retain(|l| !l.starts_with("log "));
        }
        let mut n = normalizer(&s)
            .with_literal(last.clone(), "<LAST>")
            .with_literal(first.clone(), "<FIRST>");
        let mut replies = vec![];
        for asked in &lines {
            let line = asked
                .replace("LAST", &last)
                .replace("FIRST", &first)
                .replace("MISSING", &missing)
                .replace("COPY", &copy);
            let r = s.ctl(&line)?;
            // the transitions of a cable are tasks: each one ends before the next is asked
            if r.ok()
                && matches!(
                    asked.as_str(),
                    "suspend c2" | "resume c2" | "connect c2 m1:eth1 s1:port2"
                )
            {
                let connected = asked != "suspend c2";
                cable_is(
                    &s,
                    "c2",
                    connected,
                    connected && matches!(state, "on" | "sleeping"),
                )?;
            }
            let reply = match asked.as_str() {
                // the numbers of its endpoints depend on the order the cables came up in
                "switch-info s1 ports" => {
                    json!({ "ok": r.ok(), "error": r.json["error"], "detail": r.json["detail"] })
                }
                _ => n.json(&r.json),
            };
            let reply: Value =
                serde_json::from_str(&seconds.replace_all(&reply.to_string(), "<SECONDS>s"))?;
            replies.push(json!({ "request": asked, "reply": reply }));
        }
        all.insert(state.into(), Value::Array(replies));
    }
    ctx.golden("states", &Value::Object(all))
}

/// Wait until a cable is connected, or no longer is (`can` offers the opposite transition),
/// and its process is there, or gone.
fn cable_is(s: &Session, name: &str, connected: bool, running: bool) -> R {
    let state = if running { "on" } else { "off" };
    let t0 = std::time::Instant::now();
    loop {
        let r = s.ok(&format!("can {name}"))?;
        let can = r.json["can"].to_string();
        if can.contains("suspend") == connected && r.json["state"] == state {
            return Ok(());
        }
        ensure!(
            t0.elapsed() < Duration::from_secs(30),
            "{name} is not {} and {state}: {}",
            if connected {
                "connected"
            } else {
                "disconnected"
            },
            r.raw
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

// L2-26 — every transition asked in every state: the reply, and the state it leads to. One hub
// for each pair, so that none waits for another.
fn l2_26(ctx: &mut Ctx) -> R {
    const VERBS: [&str; 6] = ["start", "stop", "suspend", "resume", "poweroff", "restart"];
    let name = |from: &str, verb: &str| format!("h_{from}_{verb}");
    let s = launch_l2(ctx)?;
    new_project(&s, "transitions.mar")?;
    let pairs: Vec<(&str, &str)> = ["off", "on", "sleeping"]
        .iter()
        .flat_map(|from| VERBS.iter().map(move |verb| (*from, *verb)))
        .collect();
    for (from, verb) in &pairs {
        s.ok(&format!("add hub {}", name(from, verb)))?;
    }
    for (from, verb) in pairs.iter().filter(|(from, _)| *from != "off") {
        start(&s, &name(from, verb))?;
    }
    for (from, verb) in pairs.iter().filter(|(from, _)| *from == "sleeping") {
        let h = name(from, verb);
        s.ok(&format!("suspend {h}"))?;
        wait_state(&s, &h, "sleeping", 60)?;
    }
    let mut n = normalizer(&s);
    let mut table = serde_json::Map::new();
    for (from, verb) in &pairs {
        let h = name(from, verb);
        let r = s.ctl(&format!("{verb} {h}"))?;
        table.insert(h, json!({ "reply": n.json(&r.json) }));
    }
    for (from, verb) in &pairs {
        let h = name(from, verb);
        let end = match (*from, *verb) {
            ("off", "start") | ("on" | "sleeping", "restart") => "on",
            ("on", "start" | "resume") | ("sleeping", "resume") => "on",
            ("on", "suspend") | ("sleeping", "start" | "suspend") => "sleeping",
            _ => "off",
        };
        wait_state(&s, &h, end, 120)?;
        if let Some(o) = table.get_mut(&h).and_then(Value::as_object_mut) {
            o.insert("leads_to".into(), json!(end));
        }
    }
    ctx.golden("transitions", &Value::Object(table))?;
    changed_and_restarted(ctx, &s)
}

/// A guest sees a change of its interfaces, or of their defects, when it starts again: with
/// `--restart` that is now, whatever it was doing.
fn changed_and_restarted(ctx: &mut Ctx, s: &Session) -> R {
    let asked = [
        ("ip", "ifconfig-set", "ipv4-address 10.0.0.9/24"),
        ("loss", "defects-set", "inward loss 5"),
    ];
    let guests: Vec<(String, &str, String)> = ["off", "on", "sleeping"]
        .iter()
        .flat_map(|from| {
            asked.iter().map(move |(what, verb, change)| {
                let g = format!("m_{from}_{what}");
                let line = format!("{verb} {g} eth0 {change} --restart");
                (g, *from, line)
            })
        })
        .collect();
    for (g, from, _) in &guests {
        s.ok(&format!("add machine {g}"))?;
        if *from != "off" {
            start(s, g)?;
        }
        if *from == "sleeping" {
            s.ok(&format!("suspend {g}"))?;
            wait_state(s, g, "sleeping", 60)?;
        }
    }
    settle();
    let t = mark(s);
    let mut n = normalizer(s);
    let mut table = serde_json::Map::new();
    for (g, _, line) in &guests {
        let r = s.ctl(line)?;
        table.insert(
            g.clone(),
            json!({ "request": line, "reply": n.json(&r.json) }),
        );
    }
    // each guest's new kernel, once nothing has been started for a while
    let boots = || -> Vec<Call> {
        since(s, t)
            .into_iter()
            .filter(|c| c.tool == "uml")
            .collect()
    };
    let (mut seen, mut quiet) = (0, std::time::Instant::now());
    let t0 = std::time::Instant::now();
    while quiet.elapsed() < Duration::from_secs(12) && t0.elapsed() < Duration::from_secs(90) {
        std::thread::sleep(Duration::from_millis(300));
        let now = boots().len();
        if now != seen {
            (seen, quiet) = (now, std::time::Instant::now());
        }
    }
    let boots = boots();
    for (g, _, _) in &guests {
        let umid = format!("umid={g}");
        let of_g = |c: &&Call| c.raw["argv"].to_string().contains(&umid);
        let new: Vec<bool> = boots
            .iter()
            .filter(of_g)
            .map(|c| c.raw["boot_parameters"].to_string().contains("10.0.0.9"))
            .collect();
        let state = s.ok(&format!("can {g}"))?.json["state"].clone();
        if let Some(o) = table.get_mut(g).and_then(Value::as_object_mut) {
            o.insert("started_again".into(), json!(new.len()));
            o.insert("with_the_new_address".into(), json!(new));
            o.insert("leads_to".into(), state);
        }
    }
    ctx.golden("changed-and-restarted", &Value::Object(table))
}

/// L2-27 — what is installed here. An installation with several kernels, of which some old, is
/// what an original Marionnet that has been kept for years looks like: which one a new machine
/// gets decides whether it boots. The user's own images (`~/.marionnet`) come first.
fn l2_27(ctx: &mut Ctx) -> R {
    let at = ctx
        .env
        .scratch
        .join(format!("installed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&at);
    let system = at.join("filesystems");
    let own = at.join("home/.marionnet");
    let file = |p: PathBuf, content: &str| -> std::io::Result<()> {
        std::fs::create_dir_all(p.parent().unwrap_or(&at))?;
        std::fs::write(&p, content)
    };
    for (name, conf) in [
        // as the images of wheezy and guignol say it
        (
            "machine-old-1",
            Some("SUPPORTED_KERNELS='/3.2.[6-9]/ /-i386$/'\nMEMORY_SUGGESTED_SIZE=96\n"),
        ),
        (
            "machine-new-2",
            Some("SUPPORTED_KERNELS='[4.4.302] con0=xterm /^6[.]/ con=null'\n"),
        ),
        ("machine-any-3", None),
        ("machine-none-4", Some("SUPPORTED_KERNELS='[9.9.9]'\n")),
        (
            "machine-bad-5",
            Some("SUPPORTED_KERNELS='con=null [6.9.1]'\n"),
        ),
        // as the original's own builder of images (pupisto) writes it: the regular expressions
        // are those of OCaml's Str, where a group is \(…\) and a bare parenthesis is itself
        (
            "machine-built-7",
            Some("SUPPORTED_KERNELS='/6.12.95\\(-ghost\\)?$/'\n"),
        ),
        (
            "machine-either-8",
            Some("SUPPORTED_KERNELS=\"/^\\(5\\|3\\)[.]/\"  # two families\n"),
        ),
        ("machine-bare-9", Some("SUPPORTED_KERNELS='/^(5|3)[.]/'\n")),
        ("machine-unclosed-10", Some("SUPPORTED_KERNELS='/[6/'\n")),
        ("machine-silent-11", Some("MEMORY_SUGGESTED_SIZE=64\n")),
        (
            "router-old-1",
            Some("SUPPORTED_KERNELS='/3.2.[6-9]/ /-i386$/'\n"),
        ),
        ("router-new-2", None),
    ] {
        file(system.join(name), "an image\n")?;
        if let Some(c) = conf {
            file(system.join(format!("{name}.conf")), c)?;
        }
    }
    for v in ["v1", "v2", "v2.conf"] {
        file(system.join("machine-old-1_variants").join(v), "a variant\n")?;
    }
    for v in ["u1", "v1"] {
        file(
            own.join("filesystems/machine-old-1_variants").join(v),
            "the user's\n",
        )?;
    }
    for f in ["machine-any-3", "machine-mine-6"] {
        file(own.join("filesystems").join(f), "the user's\n")?;
    }
    std::fs::create_dir_all(own.join("kernels"))?;
    for k in ["linux-5.0.0", "linux-6.9.1"] {
        std::fs::copy(ctx.env.helper("mrn-fake-uml"), own.join("kernels").join(k))?;
    }
    // a second name of an image shares its variants; a name that leads nowhere is not one
    std::os::unix::fs::symlink("machine-old-1", system.join("machine-twin-12"))?;
    file(system.join("machine-twin-12_variants/t1"), "a variant\n")?;
    std::os::unix::fs::symlink("router-old-1", system.join("router-default"))?;
    std::os::unix::fs::symlink("nowhere", system.join("machine-lost-13"))?;
    std::os::unix::fs::symlink("nowhere", own.join("kernels/linux-7.0.0"))?;
    sh(&format!(
        "chown -R {}: '{}'",
        ctx.env.run_user,
        at.display()
    ))?;

    let mut o = l2_opts();
    o.kernels = Kernels::Fake(
        [
            "3.2.64-ghost",
            "4.4.302",
            "6.9.1",
            "6.12.95",
            "6.12.95-i386",
            "mine",
        ]
        .map(|k| format!("linux-{k}"))
        .to_vec(),
    );
    for (k, v) in [
        ("HOME", at.join("home")),
        ("MARIONNET_FILESYSTEMS_PATH", system.clone()),
    ] {
        o.extra_env.push((k.into(), v.display().to_string()));
    }
    let s = ctx.launch(&o)?;
    new_project(&s, "installed.mar")?;
    let mut n = normalizer(&s)
        .with_literal(system.display().to_string(), "<SYSTEM>")
        .with_literal(own.display().to_string(), "<OWN>");
    let mut replies = vec![];
    let mut ask = |line: &str| -> R {
        let r = s.ctl(line)?;
        replies.push(json!({ "request": line, "reply": n.json(&r.json) }));
        Ok(())
    };
    ask("add machine d0")?;
    ask("set d0 distrib nothing")?;
    const IMAGES: [&str; 13] = [
        "old-1",
        "new-2",
        "any-3",
        "none-4",
        "bad-5",
        "mine-6",
        "built-7",
        "either-8",
        "bare-9",
        "unclosed-10",
        "silent-11",
        "twin-12",
        "lost-13",
    ];
    for (i, e) in IMAGES.iter().enumerate() {
        ask(&format!("add machine m{i} --distrib={e}"))?;
        ask(&format!("set m{i} kernel nothing"))?;
        ask(&format!("set m{i} variant nothing"))?;
    }
    ask("add router r0")?;
    ask("set r0 distrib nothing")?;
    ask("set r0 kernel nothing")?;
    ask("add router r1 --distrib=old-1")?;
    ask("set m0 variant v1")?;
    ask("set m1 kernel 4.4.302")?;
    ask("set m2 kernel 6.9.1")?;
    ask("set m11 variant u1")?;
    ctx.golden("catalogue", &Value::Array(replies))?;

    // the files these machines are made of
    let t = mark(&s);
    for m in ["m0", "m1", "m2", "m5", "m11"] {
        start(&s, m)?;
    }
    settle();
    let calls = since(&s, t);
    let files: Vec<Value> = spy::of_tool(&calls, "uml")
        .iter()
        .map(|c| {
            let ubda = c
                .argv
                .iter()
                .find_map(|a| a.strip_prefix("ubda="))
                .unwrap_or("");
            json!({
                "umid": c.argv.iter().find(|a| a.starts_with("umid=")),
                "kernel": n.string(c.raw["argv0"].as_str().unwrap_or("")),
                "image": n.string(ubda.rsplit(',').next().unwrap_or("")),
                "console": c.argv.iter().filter(|a| a.starts_with("con")).collect::<Vec<_>>(),
            })
        })
        .collect();
    let copies: Vec<Value> = spy::of_tool(&calls, "cp")
        .iter()
        .map(|c| {
            json!(c
                .argv
                .iter()
                .filter(|a| a.contains("_variants"))
                .map(|a| n.string(a))
                .collect::<Vec<_>>())
        })
        .collect();
    ctx.golden("files", &json!({ "guests": files, "variants": copies }))?;
    drop(s);
    let _ = std::fs::remove_dir_all(&at);
    Ok(())
}

// L2-28 — "start everything" on a network just drawn: it is saved first, for from then on
// something may go wrong. Not when something has already run, nor when it is saved.
fn l2_28(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    let p = new_project(&s, "drawn.mar")?;
    play(&s, "add hub h1\nadd hub h2")?;
    let mut n = normalizer(&s);
    let mut told = vec![];
    for (step, before) in [
        ("never saved, never run", ""),
        ("changed, but it has run", "add hub h3"),
        ("saved", "save"),
        ("opened again", "close --save"),
        ("opened again and changed", "add hub h4"),
    ] {
        if step == "opened again" {
            s.ok(before)?;
            s.ok(&format!("open {}", p.display()))?;
        } else if !before.is_empty() {
            s.ok(before)?;
        }
        let was = s.ok("status")?.json["saved"].clone();
        let t = mark(&s);
        let r = s.ok("start-all")?;
        s.ok("wait-all --state=on --timeout=60")?;
        settle();
        told.push(json!({
            "when": step,
            "saved_before": was,
            "reply": n.json(&r.json),
            "archives": spy::of_tool(&since(&s, t), "tar").len(),
            "saved_after": s.ok("status")?.json["saved"],
        }));
        s.ok("poweroff-all")?;
        s.ok("wait-all --state=off --timeout=60")?;
    }
    ctx.golden("starts", &Value::Array(told))
}

// L2-29 — the end of a guest. Told to shut down, it writes its disk last of all: a project
// closed meanwhile holds what it wrote. A kernel that ends as soon as it is started (this
// computer cannot run it) leaves its component off, and that is said.
fn l2_29(ctx: &mut Ctx) -> R {
    let with = |variable: &str, value: &str| {
        let mut o = l2_opts();
        o.extra_env.push((variable.into(), value.into()));
        o
    };
    let s = ctx.launch(&with("MRN_FAKE_UML_LAST_WORDS", "3"))?;
    let p = new_project(&s, "late.mar")?;
    play(&s, "add machine m1\nadd machine m2\nadd router r1")?;
    let mut n = normalizer(&s);
    let mut closed = vec![];
    for (on, before) in [
        // nobody but m1 is waited for, and nothing says that it is on for long
        (&["m1"][..], &["stop m1"][..]),
        (&["m2", "r1"], &[]),
        (&["m1", "m2"], &["shutdown-all"]),
    ] {
        for g in on {
            start(&s, g)?;
        }
        for l in before {
            s.ok(l)?;
            std::thread::sleep(Duration::from_secs(1)); // under way, and not over
        }
        let reply = n.json(&s.ok("close --save")?.json);
        let disks = sh(&format!(
            "tar -xOzf '{}' --wildcards '*/states/*.cow'",
            p.display()
        ))?;
        let disks: Vec<&str> = disks.lines().collect();
        closed.push(json!({"on": on, "before": before, "reply": reply, "disks": disks}));
        s.ok(&format!("open {}", p.display()))?;
    }
    ctx.golden("closed", &Value::Array(closed))?;
    drop(s);

    let s = ctx.launch(&with("MRN_FAKE_UML_DIES", "1"))?;
    new_project(&s, "dead.mar")?;
    play(&s, "add machine m1\nadd router r1")?;
    let mut ended = vec![];
    for g in ["m1", "r1"] {
        s.ok(&format!("start {g}"))?;
        let mut told = String::new();
        wait_until(Duration::from_secs(40), || {
            if let Ok(r) = s.ctl("notifications --clear") {
                let body = r.json["notifications"][0]["body"].as_str();
                told = body.unwrap_or_default().to_string();
            }
            !told.is_empty()
        });
        ensure!(!told.is_empty(), "{g} ended at once, and nobody said it");
        // (a 64-bit kernel, as this one is, on a processor with AMX: the port says the reason)
        let (told, why) = told.split_once(" The reason: ").unwrap_or((&told, ""));
        let port = !matches!(ctx.backend, Backend::Oracle);
        ensure!(
            why.contains("AMX") == (port && crate::suite::host_has_amx()),
            "the reason why {g} ended: {why:?}"
        );
        // (the number of a process)
        let words: Vec<&str> = told
            .split(' ')
            .map(|w| w.parse::<u32>().map_or(w, |_| "<pid>"))
            .collect();
        ended.push(json!({"component": g, "told": words.join(" ")}));
        wait_state(&s, g, "off", 30)?;
    }
    ctx.golden("ended-at-once", &Value::Array(ended))
}

// L2-30 — where the control channel is served: the paths that are refused, at once and with
// what words (who drives a session waits for its socket, or for the end of the process); after
// `quit` the socket is gone.
fn l2_30(ctx: &mut Ctx) -> R {
    let mut s = ctx.launch_default()?;
    let work = s.work().display().to_string();
    std::fs::write(s.work().join("file"), "")?;
    sh(&format!("install -d -m 777 '{work}/open'"))?;
    let mut n = normalizer(&s);
    let mut refusals = vec![];
    for (what, path) in [
        ("relative", "relative.sock".to_string()),
        ("108 bytes", format!("/{:s>107}", "/x.sock")),
        ("served", s.socket.display().to_string()),
        ("in a file", format!("{work}/file/x.sock")),
        ("in no folder", format!("{work}/no/where/x.sock")),
        ("in everybody's folder", format!("{work}/open/x.sock")),
    ] {
        let out = s.once_more(&["--control-socket", &path])?;
        let err = String::from_utf8_lossy(&out.stderr);
        // the program's name, then the refusal
        let said = err
            .lines()
            .find_map(|l| l.split_once(": --control-socket: "));
        // (why a folder cannot be made is said in the words of each language)
        let said = said.and_then(|(_, r)| r.split_inclusive("\": ").next());
        refusals.push(json!({
            "path": what,
            "status": out.status.code(),
            "refusal": said.map(|r| n.string(r)),
        }));
    }
    ctx.golden("refusals", &Value::Array(refusals))?;

    ensure!(s.socket.exists(), "no {}", s.socket.display());
    let _ = s.ctl("quit");
    let left = wait_until(Duration::from_secs(30), || !s.is_alive());
    let gone = !s.socket.exists();
    s.quit();
    ensure!(
        left && gone,
        "after quit: ended {left}, its socket removed {gone}"
    );
    Ok(())
}

// L2-31 — a NAT bridge asked for IPv6 on a computer that has none: in a network of its own, with
// not even a way out. It starts with IPv4 only. The original leaves that in its log; the port
// tells the user, once for each start.
fn l2_31(ctx: &mut Ctx) -> R {
    let home = format!("mrnalone{}", rand_u32() % 10000);
    sh(&format!(
        "ip netns add {home} && ip -n {home} link set lo up"
    ))?;
    let res = (|| -> R {
        let mut o = l2_opts();
        o.netns = Some(home.clone());
        let s = ctx.launch(&o)?;
        new_project(&s, "alone.mar")?;
        play(
            &s,
            "add nat_bridge nb1\nset nb1 network_address 192.168.215.0\nset nb1 ipv6_enabled true",
        )?;
        let mut obs = serde_json::Map::new();
        for round in ["first", "again"] {
            s.ok("notifications --clear")?;
            let t = mark(&s);
            start(&s, "nb1")?;
            settle();
            let privileged: Vec<Value> = trace_since(&s, t, &[])
                .as_array()
                .into_iter()
                .flatten()
                .filter(|c| c[0] == "sudo")
                .cloned()
                .collect();
            let told = s.ok("notifications")?.json["notifications"].clone();
            if !matches!(ctx.backend, Backend::Oracle) {
                ensure!(
                    told.as_array().is_some_and(|a| a.len() == 1)
                        && told[0]["title"] == "NAT bridge \"nb1\": no IPv6",
                    "the bridge has no IPv6, and this is what was said: {told}"
                );
            }
            stop(&s, "nb1")?;
            obs.insert(round.into(), Value::Array(privileged));
        }
        ctx.golden("privileged", &Value::Object(obs))
    })();
    let _ = sh(&format!("ip netns del {home}"));
    res
}

pub static CASES: &[Case] = &[
    Case {
        id: "L2-01",
        level: Level::L2,
        title: "switch start: vde_switch, hublets, internal wirefilters, rcfile, fstp, terminal",
        needs: &[],
        timeout: Duration::from_secs(300),
        run: l2_01,
    },
    Case {
        id: "L2-02",
        level: Level::L2,
        title: "hub start/stop",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l2_02,
    },
    Case {
        id: "L2-03",
        level: Level::L2,
        title: "cables between running nodes: straight, crossover, incorrect",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l2_03,
    },
    Case {
        id: "L2-04",
        level: Level::L2,
        title: "defects: wirefilter options, port and cable, restart on change",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l2_04,
    },
    Case {
        id: "L2-05",
        level: Level::L2,
        title: "cloud: internal wirefilter",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l2_05,
    },
    Case {
        id: "L2-06",
        level: Level::L2,
        title: "world gateway: slirpvde arguments re-read at start",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l2_06,
    },
    Case {
        id: "L2-07",
        level: Level::L2,
        title: "machines: UML argv, boot_parameters, hostfs (4 images × 5 launch modes)",
        needs: &[Need::Images],
        timeout: Duration::from_secs(600),
        run: l2_07,
    },
    Case {
        id: "L2-08",
        level: Level::L2,
        title: "machine started from a history state: sparse COW copy",
        needs: &[Need::Images],
        timeout: Duration::from_secs(240),
        run: l2_08,
    },
    Case {
        id: "L2-09",
        level: Level::L2,
        title: "router: guestkind, port0 default address, Quagga files",
        needs: &[Need::Images],
        timeout: Duration::from_secs(240),
        run: l2_09,
    },
    Case {
        id: "L2-10",
        level: Level::L2,
        title: "suspend/resume: SIGSTOP/SIGCONT, cable disconnection",
        needs: &[Need::Images],
        timeout: Duration::from_secs(240),
        run: l2_10,
    },
    Case {
        id: "L2-11",
        level: Level::L2,
        title: "stop/poweroff/restart: mconsole conversation and kill policy",
        needs: &[Need::Images],
        timeout: Duration::from_secs(400),
        run: l2_11,
    },
    Case {
        id: "L2-12",
        level: Level::L2,
        title: "start-all / shutdown-all / poweroff-all",
        needs: &[Need::Images],
        timeout: Duration::from_secs(500),
        run: l2_12,
    },
    Case {
        id: "L2-13",
        level: Level::L2,
        title: "save/open/close: tar command lines and exclusions",
        needs: &[Need::Images],
        timeout: Duration::from_secs(300),
        run: l2_13,
    },
    Case {
        id: "L2-14",
        level: Level::L2,
        title: "NAT bridge with the real gate: privileged verbs, cleanup",
        needs: &[Need::NetAdmin],
        timeout: Duration::from_secs(240),
        run: l2_14,
    },
    Case {
        id: "L2-15",
        level: Level::L2,
        title: "LAN bridge with a stubbed host script and a test bridge",
        needs: &[Need::NetAdmin],
        timeout: Duration::from_secs(240),
        run: l2_15,
    },
    Case {
        id: "L2-16",
        level: Level::L2,
        title: "startup probes: dependency checks, tap probe",
        needs: &[],
        timeout: Duration::from_secs(120),
        run: l2_16,
    },
    Case {
        id: "L2-17",
        level: Level::L2,
        title: "unexpected deaths: cable wirefilter restarted, hublet death",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l2_17,
    },
    Case {
        id: "L2-18",
        level: Level::L2,
        title: "mconsole packets: size, magic, version",
        needs: &[Need::Images],
        timeout: Duration::from_secs(240),
        run: l2_18,
    },
    Case {
        id: "L2-19",
        level: Level::L2,
        title: "exec/report/log through the hostfs protocol",
        needs: &[Need::Images],
        timeout: Duration::from_secs(240),
        run: l2_19,
    },
    Case {
        id: "L2-20",
        level: Level::L2,
        title: "switch-info against a real vde_switch",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l2_20,
    },
    Case {
        id: "L2-21",
        level: Level::L2,
        title: "privileged boundary errors: NAT bridge symbolic codes",
        needs: &[],
        timeout: Duration::from_secs(400),
        run: l2_21,
    },
    Case {
        id: "L2-22",
        level: Level::L2,
        title: "drawing: the DOT of the oracle (tmp/sketch.dot) = the core's, tuned options",
        needs: &[Need::Images],
        timeout: Duration::from_secs(240),
        run: l2_22,
    },
    Case {
        id: "L2-23",
        level: Level::L2,
        title: "snapshots: history-del of one state, and --except (its root stays)",
        needs: &[Need::Images],
        timeout: Duration::from_secs(300),
        run: l2_23,
    },
    Case {
        id: "L2-24",
        level: Level::L2,
        title: "wait --ready: the guest's marker, newer than its boot, on a running component",
        needs: &[Need::Images],
        timeout: Duration::from_secs(240),
        run: l2_24,
    },
    Case {
        id: "L2-25",
        level: Level::L2,
        title: "every verb in every state of a component: off, on, sleeping, off again",
        needs: &[],
        timeout: Duration::from_secs(600),
        run: l2_25,
    },
    Case {
        id: "L2-26",
        level: Level::L2,
        title: "every transition from every state: the reply, and where it leads",
        needs: &[],
        timeout: Duration::from_secs(600),
        run: l2_26,
    },
    Case {
        id: "L2-27",
        level: Level::L2,
        title: "what is installed: the kernel a machine gets, the variants, the user's own images",
        needs: &[],
        timeout: Duration::from_secs(400),
        run: l2_27,
    },
    Case {
        id: "L2-28",
        level: Level::L2,
        title: "start-all on a network never saved and never run: saved first",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l2_28,
    },
    Case {
        id: "L2-29",
        level: Level::L2,
        title: "the end of a guest: its last words are in the project; one that ends at once",
        needs: &[],
        timeout: Duration::from_secs(400),
        run: l2_29,
    },
    Case {
        id: "L2-30",
        level: Level::L2,
        title: "the control socket: the paths refused, and none left after quit",
        needs: &[],
        timeout: Duration::from_secs(300),
        run: l2_30,
    },
    Case {
        id: "L2-31",
        level: Level::L2,
        title: "NAT bridge asked for IPv6 where there is none: IPv4 only, and it is said",
        needs: &[Need::NetAdmin],
        timeout: Duration::from_secs(300),
        run: l2_31,
    },
    Case {
        id: "L2-32",
        level: Level::L2,
        title: "what a kernel leaves when it ends, or when Marionnet dies, is killed",
        needs: &[],
        timeout: Duration::from_secs(300),
        run: l2_32,
    },
    Case {
        id: "L2-33",
        level: Level::L2,
        title: "an IPv6 address by halves reaches the guest as it was written, and it is said",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l2_33,
    },
    Case {
        id: "L2-34",
        level: Level::L2,
        title:
            "what there is to save: a guest that has run, the documents of an exam; closing asks",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l2_34,
    },
    Case {
        id: "L2-35",
        level: Level::L2,
        title: "the defects of a running cable changed several times in a row: the last ones count",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l2_35,
    },
    Case {
        id: "L2-36",
        level: Level::L2,
        title: "a component changed while \"start everything\" is at the others starts in its turn",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l2_36,
    },
    Case {
        id: "L2-37",
        level: Level::L2,
        title: "two sessions with a machine of the same name: what ends in one is not in the other",
        needs: &[],
        timeout: Duration::from_secs(300),
        run: l2_37,
    },
    Case {
        id: "L2-38",
        level: Level::L2,
        title: "told to end by a signal: in order, and what is not saved is said",
        needs: &[],
        timeout: Duration::from_secs(300),
        run: l2_38,
    },
    Case {
        id: "L2-39",
        level: Level::L2,
        title: "names longer than the address of a socket",
        needs: &[],
        timeout: Duration::from_secs(300),
        run: l2_39,
    },
    Case {
        id: "L2-40",
        level: Level::L2,
        title: "the work of a session that died: told by the next one, and recovered",
        needs: &[],
        timeout: Duration::from_secs(300),
        run: l2_40,
    },
    Case {
        id: "L2-41",
        level: Level::L2,
        title: "a guest that does not shut down: it is said, and a power off ends it",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l2_41,
    },
    Case {
        id: "L2-42",
        level: Level::L2,
        title: "an exam that ends from outside its window: the copy is saved, and nothing is asked",
        needs: &[],
        timeout: Duration::from_secs(300),
        run: l2_42,
    },
    Case {
        id: "L2-43",
        level: Level::L2,
        title: "the NAT bridge of a session that was killed: the next one has its network",
        needs: &[Need::NetAdmin],
        timeout: Duration::from_secs(240),
        run: l2_43,
    },
    Case {
        id: "L2-44",
        level: Level::L2,
        title: "the disk of a machine cannot be copied: it does not start on half of it",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l2_44,
    },
    Case {
        id: "L2-45",
        level: Level::L2,
        title: "opened where an image is missing: start-all does not save without its machines",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l2_45,
    },
    Case {
        id: "L2-46",
        level: Level::L2,
        title:
            "a machine whose network cards end at once: stopped, said once, nothing waits for it",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l2_46,
    },
    Case {
        id: "L2-47",
        level: Level::L2,
        title: "a defect written with the sign, or with a comma, is worth what is written",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l2_47,
    },
    Case {
        id: "L2-48",
        level: Level::L2,
        title: "a machine changed while it starts: nobody waits, and nothing is left of that start",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l2_48,
    },
    Case {
        id: "L2-49",
        level: Level::L2,
        title: "a NAT bridge that takes its time to start and to stop: nobody waits, and it is given back",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l2_49,
    },
    Case {
        id: "L2-50",
        level: Level::L2,
        title: "a kernel that the system cannot run: the machine is stopped, and the reason is said",
        needs: &[],
        timeout: Duration::from_secs(120),
        run: l2_50,
    },
    Case {
        id: "L2-51",
        level: Level::L2,
        title: "Ctrl+C in the terminal while a project is written for the first time: it is written",
        needs: &[],
        timeout: Duration::from_secs(120),
        run: l2_51,
    },
    Case {
        id: "L2-52",
        level: Level::L2,
        title: "a kernel or a network card ends by itself: nobody waits for the rest, and it is said",
        needs: &[],
        timeout: Duration::from_secs(240),
        run: l2_52,
    },
    Case {
        id: "L2-53",
        level: Level::L2,
        title: "the terminal chosen for the consoles is not installed: an xterm, and it is said",
        needs: &[],
        timeout: Duration::from_secs(120),
        run: l2_53,
    },
    Case {
        id: "L2-54",
        level: Level::L2,
        title: "images in a folder whose name a kernel does not take: the machine has its disk",
        needs: &[],
        timeout: Duration::from_secs(120),
        run: l2_54,
    },
    Case {
        id: "L2-55",
        level: Level::L2,
        title: "programs plug into a switch one at a time: it mistakes one for another otherwise",
        needs: &[],
        timeout: Duration::from_secs(120),
        run: l2_55,
    },
    Case {
        id: "L2-56",
        level: Level::L2,
        title: "half an image, or a disk that was made on another: no start, the reason, the remedy",
        needs: &[],
        timeout: Duration::from_secs(180),
        run: l2_56,
    },
];

// L2-33 — the tables take a "::" forgotten and an address without the length of its network
// (L1-25); a guest makes no address of the first, and of the second one that reaches nobody. It
// is given both as they were written; the port tells the user, once for each guest.
fn l2_33(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "halves.mar")?;
    play(
        &s,
        "add machine m1 --ports=2\nadd router r1\nadd machine right\n\
         ifconfig-set m1 eth0 ipv6-address 2001:db8:1:10/64\n\
         ifconfig-set m1 eth0 ipv6-gateway 2001:db8:1:1\n\
         ifconfig-set m1 eth1 ipv6-address 2001:db8:2::10\n\
         ifconfig-set r1 port0 ipv6-address 2001:db8:3::1\n\
         ifconfig-set right eth0 ipv6-address 2001:db8:1::11/64\n\
         ifconfig-set right eth0 ipv6-gateway 2001:db8:1::1",
    )?;
    let mut given = serde_json::Map::new();
    let mut told = vec![];
    for round in ["first", "again"] {
        for g in ["m1", "r1", "right"] {
            let t = mark(&s);
            start(&s, g)?;
            settle();
            let calls = since(&s, t);
            let kernel = spy::of_tool(&calls, "uml");
            ensure!(kernel.len() == 1, "{g}: {} kernels", kernel.len());
            let ipv6: Vec<&str> = kernel[0].raw["boot_parameters"]
                .as_str()
                .unwrap_or_default()
                .lines()
                .filter(|l| l.starts_with("ipv6_") && !l.ends_with("=''"))
                .collect();
            given.insert(g.into(), json!(ipv6));
            stop(&s, g)?;
        }
        let all = s.ok("notifications")?.json["notifications"].clone();
        told = all.as_array().cloned().unwrap_or_default();
        let titles: Vec<&str> = told.iter().filter_map(|n| n["title"].as_str()).collect();
        if !matches!(ctx.backend, Backend::Oracle) {
            ensure!(
                titles
                    == [
                        "\"m1\": IPv6 settings to correct",
                        "\"r1\": IPv6 settings to correct"
                    ],
                "{round} start: {titles:?}"
            );
        }
    }
    if !matches!(ctx.backend, Backend::Oracle) {
        let body = |i: usize| told[i]["body"].as_str().unwrap_or_default();
        for words in [
            "eth0: \"2001:db8:1:10/64\" is not a whole address",
            "eth0: the gateway \"2001:db8:1:1\" is not a whole address",
            "eth1: \"2001:db8:2::10\" has no length",
            "\"2001:db8:2::10/64\" is the usual one",
        ] {
            ensure!(body(0).contains(words), "not said ({words}): {}", body(0));
        }
        ensure!(
            body(1).starts_with("port0: \"2001:db8:3::1\" has no length"),
            "{}",
            body(1)
        );
    }
    ctx.golden("given", &Value::Object(given))
}

// L2-32 — not all that comes from a kernel ends with it: the processes of its guest, let go when
// it is killed, run on by themselves. The original kills them when it quits, if it has seen them
// (it looks every four seconds). The port does so when the kernel ends, however it ends, and also
// when it is Marionnet that is killed.
fn l2_32(ctx: &mut Ctx) -> R {
    let mut o = l2_opts();
    o.extra_env.push(("MRN_FAKE_UML_LEAVES".into(), "1".into()));
    let mut s = ctx.launch(&o)?;
    new_project(&s, "left.mar")?;
    play(&s, "add machine m1\nadd router r1")?;
    let named = |s: &Session, what: &str| -> Vec<u32> {
        let all = s.session_processes().into_iter();
        all.filter(|(_, c)| c.contains(what)).map(|p| p.0).collect()
    };
    let both_on = |s: &Session| -> R {
        start(s, "m1")?;
        start(s, "r1")?;
        ensure!(
            named(s, "sleep 600").len() == 4 && named(s, "umid=").len() == 2,
            "not the processes of two kernels: {:?}",
            s.session_processes()
        );
        Ok(())
    };
    let none_left = |s: &Session, when: &str| -> R {
        let gone = wait_until(Duration::from_secs(20), || named(s, "sleep 600").is_empty());
        ensure!(gone, "{when}: {:?}", s.session_processes());
        Ok(())
    };
    let port = !matches!(ctx.backend, Backend::Oracle);
    if port {
        for how in ["stop", "poweroff", "killed"] {
            both_on(&s)?;
            for kernel in named(&s, "umid=") {
                if how == "killed" {
                    unsafe { libc::kill(kernel as i32, libc::SIGKILL) };
                }
            }
            for g in ["m1", "r1"] {
                if how != "killed" {
                    s.ok(&format!("{how} {g}"))?;
                }
                wait_state(&s, g, "off", 120)?;
            }
            none_left(&s, &format!("the kernels ended ({how})"))?;
        }
    }
    both_on(&s)?;
    std::thread::sleep(Duration::from_secs(6));
    s.ok("quit --no-save")?;
    none_left(&s, "Marionnet has quit")?;
    ctx.golden("left-after-quit", &json!(0))?;
    drop(s);
    if port {
        s = ctx.launch(&o)?;
        new_project(&s, "killed.mar")?;
        play(&s, "add machine m1\nadd router r1")?;
        both_on(&s)?;
        s.kill_session_process();
        none_left(&s, "Marionnet was killed")?;
        let all = wait_until(Duration::from_secs(20), || s.session_processes().is_empty());
        ensure!(all, "Marionnet was killed: {:?}", s.session_processes());
    }
    Ok(())
}

// L2-34 — what there is to save. A guest that starts leaves a new state of its disk in the
// project, and in an exam its documents too: closing asks, as after any other change. A
// component that keeps nothing leaves the project as it was.
fn l2_34(ctx: &mut Ctx) -> R {
    let mut seen = vec![];
    for exam in [false, true] {
        let mut o = l2_opts();
        if exam {
            o.extra_args.push("--exam".into());
        }
        let s = ctx.launch(&o)?;
        new_project(&s, "work.mar")?;
        play(&s, "add machine m1\nadd hub h1")?;
        let mut n = normalizer(&s);
        let mut steps = vec![];
        for step in [
            "save", "start h1", "stop h1", "start m1", "stop m1", "save", "close",
        ] {
            match step.split_once(' ') {
                Some(("start", g)) => start(&s, g)?,
                Some((_, g)) => stop(&s, g)?,
                None => drop(s.ok(step)?),
            }
            settle();
            let saved = s.ok("status")?.json["saved"].clone();
            let refused = match step {
                "start m1" | "stop m1" => n.json(&s.ctl("close")?.json),
                _ => Value::Null,
            };
            steps.push(json!({"after": step, "saved": saved, "close": refused}));
        }
        seen.push(json!({"exam": exam, "steps": steps}));
    }
    ctx.golden("saved", &Value::Array(seen))
}

// L2-35 — the last word counts. Of a running cable whose defects are changed several times in a
// row, one process is left, and it has them all.
fn l2_35(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "last.mar")?;
    play(
        &s,
        "add hub h1\nadd hub h2\nconnect c1 h1:port1 h2:port1 --crossover",
    )?;
    start(&s, "h1")?;
    start(&s, "h2")?;
    settle();
    for change in [
        "leftward loss 10",
        "leftward minimum-delay-ms 40",
        "leftward maximum-delay-ms 50",
        "rightward duplication 3",
        "leftward loss 30",
    ] {
        s.ok(&format!("defects-set c1 {change}"))?;
    }
    let cables = || -> Vec<String> {
        let all = s.session_processes().into_iter().map(|p| p.1);
        all.filter(|c| c.starts_with("wirefilter ") && c.contains(" --blink "))
            .collect()
    };
    wait_until(Duration::from_secs(20), || {
        let now = cables();
        now.len() == 1 && now[0].contains(" RL30.0") && now[0].contains(" LR3.0")
    });
    settle();
    let now = normalizer(&s).json(&json!(cables()));
    ctx.golden("cable", &now)
}

// L2-36 — a component renamed while "start everything" is at the others starts when its turn
// comes, with its new name. (The original loses sight of it, and says that it could not start
// one that has the new name.)
fn l2_36(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "turn.mar")?;
    play(
        &s,
        "add switch s1\nadd switch s2\nadd switch s3\nadd machine m1\nadd machine m2",
    )?;
    s.ok("save")?;
    s.ok("start-all")?;
    let mut told = vec![];
    for line in ["rename m1 first", "set m2 memory 96"] {
        let r = s.ctl(line)?;
        told.push(json!({"asked": line, "ok": r.ok(), "error": r.error()}));
    }
    if !matches!(ctx.backend, Backend::Oracle) {
        let on = s.ctl("wait-all --state=on --timeout=60")?;
        ensure!(on.ok(), "not all on: {}", s.ok("ls")?.raw);
        // (the change that comes when the kernel is being run already: it is given up for another)
        let guests = || -> Vec<String> {
            let all = s.session_processes().into_iter();
            let mut all: Vec<String> = all
                .filter_map(|(_, line)| {
                    let word = |start: &str| {
                        let w = line.split_whitespace().find(|w| w.starts_with(start));
                        w.map(str::to_string)
                    };
                    Some(format!("{} {}", word("umid=")?, word("mem=")?))
                })
                .collect();
            all.sort();
            all
        };
        let right = ["umid=first mem=192M", "umid=m2 mem=96M"];
        wait_until(Duration::from_secs(20), || guests() == right);
        ensure!(guests() == right, "the kernels: {:?}", guests());
    }
    ctx.golden("told", &Value::Array(told))
}

// L2-37 — two sessions of the same user, with a machine of the same name in each: what is done
// in one is not done to the other. (In the original the second kernel takes a name at random,
// and the first is told to end when the second is.)
fn l2_37(ctx: &mut Ctx) -> R {
    let one = launch_l2(ctx)?;
    let mut o = l2_opts();
    let kernels_of_the_user = one.dir.join("home/.uml").display().to_string();
    o.extra_env.push(("UML_DIR".into(), kernels_of_the_user));
    let other = ctx.launch(&o)?;
    for s in [&one, &other] {
        new_project(s, "same.mar")?;
        play(s, "add machine m1\nadd router r1")?;
        start(s, "m1")?;
        start(s, "r1")?;
    }
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let kernels = |s: &Session| {
        let all = s.session_processes().into_iter();
        all.filter(|p| p.1.contains(" umid=")).count()
    };
    // (first in the second session, whose kernels found their names taken)
    for (this, that, how) in [(&other, &one, "poweroff"), (&one, &other, "stop")] {
        for g in ["m1", "r1"] {
            this.ok(&format!("{how} {g}"))?;
            wait_state(this, g, "off", 60)?;
        }
        settle();
        let left = if how == "poweroff" { 2 } else { 0 };
        ensure!(
            kernels(this) == 0 && kernels(that) == left,
            "{how}: {} kernels left in that session, {} in the other",
            kernels(this),
            kernels(that)
        );
        if left == 2 {
            wait_state(that, "m1", "on", 1)?;
            wait_state(that, "r1", "on", 1)?;
        }
        let told = this.ok("notifications")?.json["notifications"].clone();
        ensure!(told == json!([]), "{how}: {told}");
    }
    Ok(())
}

// L2-38 — told to end (Ctrl+C in its terminal, `kill`, the terminal that is closed), it ends in
// order: the guests are asked to shut down, nothing is left, and what is not saved is said. Its
// window asks what to do with it. (The original does not listen to `kill`, and takes Ctrl+C for
// its window's button.)
fn l2_38(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let window = matches!(ctx.backend, Backend::Gui(_));
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        let mut s = launch_l2(ctx)?;
        new_project(&s, "told.mar")?;
        play(&s, "add machine m1\nadd hub h1")?;
        start(&s, "m1")?;
        start(&s, "h1")?;
        let tell = || unsafe { libc::kill(s.pid as i32, signal) };
        let ended = |secs| wait_until(Duration::from_secs(secs), || !s.is_alive());
        tell();
        if window {
            ensure!(!ended(3), "signal {signal}: the window did not ask");
            ensure!(s.ctl("wait m1 --state=on --timeout=1")?.ok(), "m1 is off");
            s.ok("quit --save")?;
        }
        ensure!(ended(60), "signal {signal}: it did not end");
        let said = std::fs::read_to_string(s.dir.join("session.stderr"))?;
        ensure!(
            window || said.contains("told.mar had unsaved changes"),
            "signal {signal}: {said:?}"
        );
        let left = s.session_processes();
        ensure!(left.is_empty(), "signal {signal}: {left:?}");
        ensure!(!s.socket.exists(), "signal {signal}: its socket is there");
        let rest = sh(&format!("ls -A '{}'", s.dir.join("tmp").display()))?;
        ensure!(rest.trim().is_empty(), "signal {signal}: left {rest}");
        s.quit();
    }
    Ok(())
}

// L2-39 — a name longer than the address of a socket has room for: the name of a component is in
// those of its sockets.
fn l2_39(ctx: &mut Ctx) -> R {
    let s = launch_l2(ctx)?;
    new_project(&s, "long.mar")?;
    let long = "a_component_with_a_name_that_goes_on_and_on_and_does_not_end";
    let all = [
        "switch",
        "hub",
        "world_gateway",
        "cloud",
        "machine",
        "router",
    ];
    for kind in all {
        s.ok(&format!("add {kind} {kind}_{long}"))?;
    }
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    for kind in all {
        start(&s, &format!("{kind}_{long}"))?;
    }
    for kind in all {
        stop(&s, &format!("{kind}_{long}"))?;
    }
    let told = s.ok("notifications")?.json["notifications"].clone();
    ensure!(told == json!([]), "{told}");
    Ok(())
}

// L2-40 — the work of a session that died before it was saved is not lost: the next session says
// so, and `recover` makes a project of it, with the network as it was and the disks. A session
// that had saved it all leaves nothing to say. (The original counts the folders, and its
// `marionnet-cleanup` makes projects of them: with the network of the last save.)
fn l2_40(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    // a change is in the working folder two seconds later
    let settle = || std::thread::sleep(Duration::from_secs(4));
    let mut dead = launch_l2(ctx)?;
    let project = new_project(&dead, "work.mar")?;
    play(&dead, "add machine m1")?;
    save(&dead)?;
    settle();
    dead.kill_session_process();
    let left = || sh(&format!("ls -A '{}'", dead.dir.join("tmp").display()));
    ensure!(
        left()?.contains("marionnet-"),
        "no folder of it: {}",
        left()?
    );

    let mut next = next_session(ctx, &dead, l2_opts())?;
    let gone = wait_until(Duration::from_secs(60), || {
        left().is_ok_and(|l| l.trim().is_empty())
    });
    ensure!(gone, "of a session that had saved it all: {}", left()?);
    next.ok(&format!("open {}", project.display()))?;
    start(&next, "m1")?;
    play(&next, "add switch late")?;
    settle();
    nothing_to_recover(&next, &dead)?;
    next.kill_session_process();

    let s = next_session(ctx, &dead, l2_opts())?;
    told_of_work(&s, "work")?;
    let file = recover(&s, &dead, "work")?;
    ensure!(file.parent() == project.parent(), "in {}", file.display());
    ensure!(left()?.trim().is_empty(), "still there: {}", left()?);
    nothing_to_recover(&s, &dead)?;
    let disks = read_mar(&file)?.listing();
    let disks: Vec<_> = disks.iter().filter(|f| f.contains(".cow")).collect();
    ensure!(disks.len() == 1, "the disks in it: {disks:?}");
    s.ok(&format!("open {}", file.display()))?;
    ensure!(
        component_names(&s)? == ["m1", "late"],
        "{:?}",
        component_names(&s)?
    );
    start(&s, "m1")?;
    let told = s.ok("notifications")?.json["notifications"].clone();
    ensure!(told == json!([]), "{told}");
    Ok(())
}

// L2-41 — a guest that is told to shut down and does not (a startup script that never ends):
// after a while the session says so, and a power off ends it then and there. (The original waits
// 75 s in silence, and a power off asked meanwhile waits for its turn: L2-11.)
fn l2_41(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let mut o = l2_opts();
    o.extra_env
        .push(("MRN_FAKE_UML_IGNORE".into(), "cad".into()));
    let s = ctx.launch(&o)?;
    new_project(&s, "stubborn.mar")?;
    play(&s, "add machine m1\nadd router r1")?;
    let said = || -> Result<Vec<String>, Fault> {
        let r = s.ok("notifications")?.json;
        let notes = r["notifications"].as_array().into_iter().flatten();
        let titles = notes.filter_map(|n| n["title"].as_str().map(String::from));
        Ok(titles.collect())
    };
    for (stop, end, at_once) in [
        ("stop m1", "poweroff m1", true),
        ("shutdown-all", "poweroff-all", false),
    ] {
        for g in ["m1", "r1"].iter().take(if at_once { 1 } else { 2 }) {
            start(&s, g)?;
        }
        let from = mark(&s);
        s.ok(stop)?;
        std::thread::sleep(Duration::from_secs(1));
        if !at_once {
            wait_until(Duration::from_secs(60), || {
                said().is_ok_and(|t| t.len() >= 2)
            });
            let mut told = said()?;
            told.sort();
            let all = ["\"m1\"", "\"r1\""].map(|g| format!("{g} is still shutting down"));
            ensure!(told == all, "after a while: {told:?}");
        }
        let kernels = || {
            let all = s.session_processes().into_iter();
            all.filter(|(_, c)| c.contains("umid=")).count()
        };
        ensure!(kernels() > 0, "`{stop}`: it did shut down");
        let asked = Instant::now();
        s.ok(end)?;
        s.ok("wait-all --state=off --timeout=60")?;
        let after = asked.elapsed();
        ensure!(
            after < Duration::from_secs(10) && kernels() == 0,
            "`{end}` after `{stop}`: off after {after:?}, {} kernels left",
            kernels()
        );
        let calls = since(&s, from);
        let asked_of_it: Vec<&str> = spy::of_tool(&calls, "mconsole")
            .iter()
            .filter_map(|c| c.str("command"))
            .collect();
        for one in ["cad", "sysrq e", "sysrq i", "halt"] {
            let times = asked_of_it.iter().filter(|c| **c == one).count();
            let guests = if at_once { 1 } else { 2 };
            ensure!(times == guests, "{one}: {times} times ({asked_of_it:?})");
        }
    }
    ensure!(said()?.len() == 2, "said: {:?}", said()?);
    Ok(())
}

#[allow(dead_code)]
fn unused() -> R {
    let _ = (fail::<()>(""), skip::<()>(""));
    Ok(())
}

// L2-42 — who sits an exam and leaves is not asked whether to save: the copy is saved, with what
// was done inside the guests and the documents that they leave when they shut down. Ctrl+C in the
// terminal is the button that closes the window (the project of the original is closed then, and
// its window stays); the port listens to `kill` too, and does the same without a window.
fn l2_42(ctx: &mut Ctx) -> R {
    let oracle = matches!(ctx.backend, Backend::Oracle);
    for signal in [libc::SIGINT, libc::SIGTERM] {
        if oracle && signal == libc::SIGTERM {
            continue;
        }
        let mut o = l2_opts();
        o.extra_args.push("--exam".into());
        let s = ctx.launch(&o)?;
        let copy = new_project(&s, "copy.mar")?;
        play(&s, "add machine m1\nadd hub h1")?;
        start(&s, "m1")?;
        start(&s, "h1")?;
        settle();
        unsafe { libc::kill(s.pid as i32, signal) };
        let left = || match oracle {
            true => s
                .ctl("status")
                .is_ok_and(|r| r.json["active"] == json!(false)),
            false => !s.is_alive(),
        };
        ensure!(
            wait_until(Duration::from_secs(120), left),
            "signal {signal}: the project was not left"
        );
        if !oracle {
            let said = std::fs::read_to_string(s.dir.join("session.stderr"))?;
            let asked = said.contains("unsaved changes");
            ensure!(!asked, "signal {signal}: {said:?}");
        }

        // (another session: the folder of this one goes away when it is over)
        let after = launch_l2(ctx)?;
        after.ok(&format!("open {}", copy.display()))?;
        let documents = after.ok("documents")?.json["rows"].clone();
        let documents = documents.as_array().cloned().unwrap_or_default();
        let titles: Vec<&Value> = documents.iter().map(|r| &r["fields"]["Title"]).collect();
        let states = after.ok("history m1")?.json["rows"][0]["children"].clone();
        let kept = json!({
            "components": component_names(&after)?,
            "documents": titles,
            "states of m1": states.as_array().map(Vec::len),
        });
        ctx.golden("kept", &kept)?;
    }
    Ok(())
}

// L2-43 — a session is killed with a NAT bridge on: the next one to ask for the same network has
// it, and nothing stays of the dead one. (In the original the network is taken until the computer
// is restarted, and the user is told to choose another.)
fn l2_43(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let started = |s: &Session| -> R {
        new_project(s, "nat.mar")?;
        play(
            s,
            "add nat_bridge nb1\nset nb1 network_address 192.168.212.0",
        )?;
        start(s, "nb1")?;
        let told = s.ok("notifications")?.json["notifications"].clone();
        ensure!(told == json!([]), "{told}");
        Ok(())
    };
    let mut dead = launch_l2(ctx)?;
    started(&dead)?;
    dead.kill_session_process();
    let s = launch_l2(ctx)?;
    started(&s)?;
    let of_the_dead = sh(&format!("ip -o link | grep 'mnbr{}-' || true", dead.pid))?;
    ensure!(of_the_dead.is_empty(), "still there: {of_the_dead}");
    stop(&s, "nb1")?;
    settle();
    let rules = sh("iptables-save | grep 192.168.212 || true")?;
    ensure!(rules.is_empty(), "still there: {rules}");
    Ok(())
}

// L2-44 — no room for the disk that a machine starts from: it does not start, the user is told,
// and once there is room it starts from the state where it was left. (The original starts it on
// what there is of the copy, with a warning: the rest of its files is lost.)
fn l2_44(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let full = (ctx.env.scratch).join(format!("full-{}", std::process::id()));
    let mut o = l2_opts();
    o.stubs.insert("cp".into(), stub("cp"));
    o.extra_env
        .push(("MRN_DISK_FULL".into(), full.display().to_string()));
    let s = ctx.launch(&o)?;
    new_project(&s, "full.mar")?;
    play(&s, "add machine m1")?;
    start(&s, "m1")?;
    stop(&s, "m1")?;
    let disks = || {
        sh(&format!(
            "cd '{}'/tmp/*/*/states; ls *.cow",
            s.dir.display()
        ))
    };
    let left = (s.ok("history")?.json, disks()?);

    std::fs::write(&full, "")?;
    s.ok("start m1")?;
    let title = "\"m1\" was not started";
    let told = wait_until(Duration::from_secs(60), || {
        let told = s
            .ctl("notifications")
            .map(|r| r.json["notifications"].clone());
        told.is_ok_and(|t| (t.as_array().into_iter().flatten()).any(|n| n["title"] == title))
    });
    let off = s.ctl("wait m1 --state=off --timeout=30")?;
    ensure!(told && off.ok(), "{}", s.ok("notifications")?.raw);
    ensure!(
        (s.ok("history")?.json, disks()?) == left,
        "not as before: {} / {}",
        s.ok("history")?.raw,
        disks()?
    );
    ensure!(cards_held(&s).is_empty(), "left: {:?}", cards_held(&s));
    std::fs::remove_file(&full)?;
    start(&s, "m1")?;
    ensure!(cards_held(&s).len() == 1, "{:?}", cards_held(&s));
    let rows = s.ok("history")?.json["rows"].clone();
    let last = &rows[0]["children"][0]["children"];
    ensure!(last.as_array().map(Vec::len) == Some(1), "{rows}");
    Ok(())
}

// L2-45 — a project opened where the image of its machine is not installed has lost the machine:
// to save it then is the user's choice, not something that start-all does by itself (it saves a
// network that never ran, as in the original: L2-28).
fn l2_45(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let here = launch_l2(ctx)?;
    let lab = new_project(&here, "lab.mar")?;
    play(
        &here,
        "add machine m1\nadd switch s1\nconnect c1 m1:eth0 s1:port1\nsave",
    )?;
    let whole = std::fs::read(&lab)?;

    let mut o = l2_opts();
    let nowhere = here.dir.join("home").display().to_string();
    o.extra_env
        .push(("MARIONNET_FILESYSTEMS_PATH".into(), nowhere));
    let s = ctx.launch(&o)?;
    s.ok(&format!("open {}", lab.display()))?;
    ensure!(component_names(&s)? == ["s1"], "{:?}", component_names(&s)?);
    // something to save, or start-all has nothing to put away
    play(&s, "add switch s2")?;
    s.ok("start-all")?;
    let on = s.ctl("wait-all --state=on --timeout=60")?;
    ensure!(on.ok(), "{}", on.raw);
    ensure!(std::fs::read(&lab)? == whole, "saved, without its machine");
    s.ok("poweroff-all")?;
    let off = s.ctl("wait-all --state=off --timeout=60")?;
    ensure!(off.ok(), "{}", off.raw);
    // what the user asks for is done
    s.ok("save")?;
    let saved = read_mar(&lab)?.text("netmodel/network.json");
    ensure!(saved.is_some_and(|t| !t.contains("\"m1\"")), "not saved");
    Ok(())
}

// L2-46 — what the network cards of a machine are (a vde_switch each) ends as soon as it starts: a
// broken installation, a folder without room. The machine is stopped and that is said, once; it
// was started again for ever, with a save that waited for the end of that.
fn l2_46(ctx: &mut Ctx) -> R {
    let programs = (ctx.env.scratch).join(format!("no-cards-{}", std::process::id()));
    std::fs::create_dir_all(&programs)?;
    std::fs::write(programs.join("vde_switch"), "#!/bin/sh\nexit 1\n")?;
    sh(&format!("chmod -R a+rx '{}'", programs.display()))?;
    let mut o = l2_opts();
    let prefix = format!("{}/", programs.display());
    o.extra_env.push(("MARIONNET_VDE_PREFIX".into(), prefix));
    let s = ctx.launch(&o)?;
    new_project(&s, "lab.mar")?;
    play(&s, "add machine m1\nsave")?;
    s.ok("start m1")?;
    let told = || -> Result<usize, Fault> {
        let notes = s.ok("notifications")?.json["notifications"].clone();
        let notes = notes.as_array().into_iter().flatten();
        let of_it = |n: &&Value| n["body"].as_str().is_some_and(|b| b.contains("m1"));
        Ok(notes.filter(of_it).count())
    };
    let any = wait_until(Duration::from_secs(20), || told().is_ok_and(|n| n > 0));
    ensure!(any, "nothing was said");
    // (when it would start again)
    std::thread::sleep(Duration::from_secs(5));
    let off = s.ctl("wait m1 --state=off --timeout=5")?;
    let saved = s.ctl("save")?;
    ensure!(
        told()? == 1 && off.ok() && saved.ok(),
        "{} / {} / {}",
        off.raw,
        saved.raw,
        s.ok("notifications")?.raw
    );
    Ok(())
}

// L2-47 — a loss written as people write it: "5%", "0,5" where the comma is the decimal point. The
// tables take it; the original then does not start the component, and the port read "0,5" as 0.
fn l2_47(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let s = launch_l2(ctx)?;
    new_project(&s, "comma.mar")?;
    play(
        &s,
        "add hub h1\nadd hub h2\nconnect c1 h1:port1 h2:port1 --crossover\n\
         defects-set h1 port1 inward loss 0,5\n\
         defects-set h1 port1 inward maximum-delay-ms 7,5\n\
         defects-set c1 leftward loss 2,25%\n\
         defects-set c1 leftward duplication 3%",
    )?;
    let t = mark(&s);
    start(&s, "h1")?;
    start(&s, "h2")?;
    settle();
    let filters = spy::spawns_of(&since(&s, t), "wirefilter");
    let has = |cable: bool, options: &[&str]| {
        let given = |f: &Vec<String>| options.iter().all(|o| f.iter().any(|a| a == o));
        let of_it = |f: &&Vec<String>| f.iter().any(|a| a == "--blink") == cable;
        filters.iter().filter(of_it).any(given)
    };
    ensure!(
        has(false, &["RL0.500000", "RL0.000000+7.500000"])
            && has(true, &["RL2.250000", "RL3.000000"]),
        "not what is written: {filters:?}"
    );
    Ok(())
}

// L2-48 — a machine is given another name while its kernel begins to run: that one is given up,
// and the machine starts with its new name. The session does not wait for the end of the first,
// which takes seconds, and the history has nothing of it: neither a state nor a disk. (In the
// original the start fails.)
fn l2_48(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let mut o = l2_opts();
    for (what, value) in [("BOOTS", "2"), ("IGNORE", "halt")] {
        let what = format!("MRN_FAKE_UML_{what}");
        o.extra_env.push((what, value.into()));
    }
    let s = ctx.launch(&o)?;
    let lab = new_project(&s, "changed.mar")?;
    play(&s, "add machine m1")?;
    s.ok("start m1")?;
    let kernels = |name: &str| {
        let all = s.session_processes().into_iter();
        all.filter(|p| p.1.contains(&format!(" umid={name} ")))
            .count()
    };
    let begun = wait_until(Duration::from_secs(20), || kernels("m1") == 1);
    ensure!(begun, "no kernel: {:?}", s.session_processes());
    s.ok("rename m1 first")?;
    let mut slowest = Duration::ZERO;
    let on = wait_until(Duration::from_secs(60), || {
        let asked = std::time::Instant::now();
        let all = s.ok("ls").map(|r| r.json["nodes"][0]["state"] == "on");
        slowest = slowest.max(asked.elapsed());
        all.unwrap_or(false)
    });
    ensure!(on, "it does not start: {}", s.ok("ls")?.raw);
    ensure!(
        slowest < Duration::from_millis(1500),
        "all waited {slowest:?} for the end of the first kernel"
    );
    ensure!(
        kernels("m1") == 0 && kernels("first") == 1,
        "{:?}",
        s.session_processes()
    );
    // (its filesystem, and one state)
    let history = s.ok("history first")?.raw;
    ensure!(history.matches(".cow\"").count() == 2, "{history}");
    stop(&s, "first")?;
    s.ok("save")?;
    let disks = read_mar(&lab)?.listing();
    let disks: Vec<_> = disks.iter().filter(|f| f.ends_with(".cow")).collect();
    ensure!(disks.len() == 1, "saved with {disks:?}");
    Ok(())
}

/// `question` is asked again and again, until its answer satisfies `done`; each one came at once.
fn meanwhile(s: &Session, what: &str, question: &str, done: impl Fn(&Value) -> bool) -> R {
    let mut slowest = Duration::ZERO;
    let mut last = String::new();
    let in_time = wait_until(Duration::from_secs(20), || {
        let asked = std::time::Instant::now();
        let answer = s.ok(question);
        slowest = slowest.max(asked.elapsed());
        answer.is_ok_and(|a| {
            last = a.raw;
            done(&a.json)
        })
    });
    ensure!(in_time, "{what}: not yet, {last}");
    let at_once = slowest < Duration::from_millis(1000);
    ensure!(at_once, "{what}: all waited {slowest:?}");
    Ok(())
}

/// `name` becomes `state`, and whoever asks something meanwhile has the answer at once.
fn becomes(s: &Session, name: &str, state: &str) -> R {
    meanwhile(s, &format!("{name} {state}"), "ls", |answer| {
        let mut nodes = answer["nodes"].as_array().into_iter().flatten();
        nodes.any(|n| n["name"] == name && n["state"] == state)
    })
}

/// The network cards made on this computer for the guests, and not given back.
fn cards_held(s: &Session) -> BTreeSet<String> {
    let mut held = BTreeSet::new();
    for c in spy::read(&s.spy_log()) {
        match &c.argv[..] {
            [.., verb, card, _] if verb == "create-ghost" => held.insert(card.clone()),
            [.., verb, card] if verb == "delete" => held.remove(card),
            _ => continue,
        };
    }
    held
}

// L2-49 — this computer takes its time to give a NAT bridge what it runs on, and to have it back:
// who asks something meanwhile has the answer. Renamed or deleted before it runs, the bridge has
// given back what it was given.
fn l2_49(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let mut o = l2_opts();
    let script = stub("fake-natbridge.sh").display().to_string();
    for (name, value) in [
        ("MARIONNET_NATBRIDGE_SCRIPT", script.as_str()),
        ("MRN_NATBRIDGE_TAKES", "2"),
    ] {
        o.extra_env.push((name.into(), value.into()));
    }
    let s = ctx.launch(&o)?;
    new_project(&s, "slow.mar")?;
    play(&s, "add nat_bridge n1")?;
    let asked = || -> Vec<String> {
        let all = spy::read(&s.spy_log()).into_iter();
        let asked = all.filter(|c| c.tool == "natbridge-stub");
        let verbs = asked.filter_map(|c| c.argv.first().cloned());
        verbs.filter(|v| v == "up" || v == "down").collect()
    };
    for (action, state) in [
        ("start", "on"),
        ("suspend", "sleeping"),
        ("resume", "on"),
        ("stop", "off"),
    ] {
        s.ok(&format!("{action} n1"))?;
        becomes(&s, "n1", state)?;
    }
    ensure!(asked() == ["up", "down", "up", "down"], "{:?}", asked());

    s.ok("start n1")?;
    let begun = wait_until(Duration::from_secs(20), || asked().len() == 5);
    ensure!(begun, "{:?}", asked());
    s.ok("rename n1 n2")?;
    becomes(&s, "n2", "on")?;
    ensure!(asked()[4..] == ["up", "down", "up"], "{:?}", asked());
    stop(&s, "n2")?;

    s.ok("start n2")?;
    let begun = wait_until(Duration::from_secs(20), || asked().len() == 9);
    ensure!(begun, "{:?}", asked());
    s.ok("del n2")?;
    let back = wait_until(Duration::from_secs(20), || asked().len() == 10);
    ensure!(back && asked()[8..] == ["up", "down"], "{:?}", asked());
    let left = s.ok("ls")?;
    ensure!(left.json["count"] == 0, "{}", left.raw);
    Ok(())
}

// L2-50 — a kernel copied by hand without its permissions, or whose C library is not installed
// (the 32-bit one of the routers' kernel, optional on Arch), ends before it begins: the notice
// of its end says why, and so does `doctor`. Nobody waits for `sudo`, which gives its network card
// back.
fn l2_50(ctx: &mut Ctx) -> R {
    use std::os::unix::fs::PermissionsExt;
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let mut o = l2_opts();
    o.extra_env.push(("MRN_SUDO_TAKES".into(), "1.5".into()));
    let s = ctx.launch(&o)?;
    new_project(&s, "norun.mar")?;
    play(&s, "add machine m1\nadd router r1")?;
    let kernels: Vec<PathBuf> = std::fs::read_dir(s.dir.join("kernels"))?
        .filter_map(|f| Some(f.ok()?.path()))
        .filter(|f| f.extension().is_none_or(|e| e != "config"))
        .collect();
    let whole = std::fs::read(&kernels[0])?;
    // the same program, which asks for a loader that nobody has
    let mut orphan = whole.clone();
    let name = b"/ld-linux";
    let places = (0..4096).filter(|i| whole[*i..].starts_with(name));
    let places: Vec<usize> = places.collect();
    ensure!(places.len() == 1, "the loader is named {places:?}");
    orphan[places[0]..][..name.len()].copy_from_slice(b"/no-linux");
    for (what, bytes, mode, words, remedy) in [
        (
            "not executable",
            &whole,
            0o644,
            "it is not executable",
            "chmod a+rx ",
        ),
        ("no C library", &orphan, 0o755, "/no-linux", ""),
    ] {
        for k in &kernels {
            std::fs::remove_file(k)?;
            std::fs::write(k, bytes)?;
            std::fs::set_permissions(k, std::fs::Permissions::from_mode(mode))?;
        }
        for g in ["m1", "r1"] {
            s.ok("notifications --clear")?;
            s.ok(&format!("start {g}"))?;
            meanwhile(&s, "the reason", "notifications", |a| {
                a["notifications"][0].is_object()
            })?;
            let told = s.ok("notifications")?.json["notifications"][0]["body"].clone();
            let told = told.as_str().unwrap_or_default();
            let why = told.split_once(" The reason: the system cannot run ");
            ensure!(
                why.is_some_and(|w| w.1.contains(words)),
                "{what}, {g}: {told:?}"
            );
            wait_state(&s, g, "off", 30)?;
            let none = |_: &Value| cards_held(&s).is_empty();
            meanwhile(&s, "the card is given back", "ls", none)?;
        }
        // (`doctor` is of the program with the window)
        if !matches!(ctx.backend, Backend::Gui(_)) {
            continue;
        }
        let doctor = s.once_more(&["doctor"])?;
        let said = String::from_utf8_lossy(&doctor.stdout).to_string();
        for k in &kernels {
            let line = format!("{}: the system cannot run it: ", k.display());
            let lines = said.split_once(&line).map_or("", |(_, l)| l);
            let ok =
                lines.lines().next().is_some_and(|l| l.contains(words)) && lines.contains(remedy);
            ensure!(ok, "{what}: {} in {said}", k.display());
        }
    }
    Ok(())
}

// L2-51 — Ctrl+C in a terminal is said to every program that was started there, `tar` among them.
// The project whose save was asked for before is saved all the same: there may be no other copy.
fn l2_51(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let mut o = l2_opts();
    o.stubs.insert("tar".into(), stub("tar"));
    o.extra_env.push(("MRN_TAR_TAKES".into(), "2".into()));
    let mut s = ctx.launch(&o)?;
    let file = new_project(&s, "first.mar")?;
    play(&s, "add machine m1")?;
    let _ = std::fs::remove_file(&file);
    let mark = spy::read(&s.spy_log()).len();
    let answer = std::thread::scope(|t| {
        let save = t.spawn(|| s.ctl("save").map(|r| r.raw).unwrap_or_default());
        let written = || {
            spy::read(&s.spy_log())[mark..]
                .iter()
                .any(|c| c.tool == "tar")
        };
        wait_until(Duration::from_secs(10), written);
        std::thread::sleep(Duration::from_millis(300));
        unsafe { libc::killpg(s.pid as i32, libc::SIGINT) };
        save.join().unwrap_or_default()
    });
    ensure!(answer.contains(r#""saved":true"#), "the save: {answer}");
    let saved = read_mar(&file)?.listing();
    ensure!(
        saved.iter().any(|f| f.ends_with("states-forest.json")),
        "{saved:?}"
    );
    if !matches!(ctx.backend, Backend::Gui(_)) {
        let ended = wait_until(Duration::from_secs(30), || !s.is_alive());
        ensure!(ended, "it did not end");
    }
    s.quit();
    Ok(())
}

// L2-52 — a process ends by itself: the kernel of a machine, one of its network cards, a port of a
// NAT bridge. The component is stopped and this is said, once. What is left of it takes seconds to
// end (nobody answers for a dead kernel, a guest is deaf, this computer has the bridge back, or the
// network card, and `sudo` is slow): who asks something meanwhile has the answer. (The original
// holds that component only.)
fn l2_52(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let mut o = l2_opts();
    let script = stub("fake-natbridge.sh").display().to_string();
    for (name, value) in [
        ("MARIONNET_NATBRIDGE_SCRIPT", script.as_str()),
        ("MRN_NATBRIDGE_TAKES", "2"),
        ("MRN_SUDO_TAKES", "1.5"),
        ("MRN_FAKE_UML_IGNORE", "halt"),
    ] {
        o.extra_env.push((name.into(), value.into()));
    }
    let s = ctx.launch(&o)?;
    new_project(&s, "ends.mar")?;
    play(&s, "add machine m1\nadd nat_bridge n1")?;
    let asleep = "suspend";
    for (name, before, its) in [
        ("m1", "", " umid=m1 "),
        ("m1", asleep, " umid=m1 "),
        ("m1", "", "/hublet-0-socket-"),
        ("m1", asleep, "/hublet-1-socket-"),
        ("n1", "", "/hublet-2-socket-"),
        ("n1", asleep, "/hublet-0-socket-"),
    ] {
        s.ok("notifications --clear")?;
        s.ok(&format!("start {name}"))?;
        becomes(&s, name, "on")?;
        if !before.is_empty() {
            s.ok(&format!("{before} {name}"))?;
            becomes(&s, name, "sleeping")?;
        }
        let all = s.session_processes();
        let Some((pid, _)) = all.iter().find(|p| p.1.contains(its)) else {
            return Err(Fault::Fail(format!(
                "{name}: no process {its:?} in {all:?}"
            )));
        };
        unsafe { libc::kill(*pid as i32, libc::SIGKILL) };
        becomes(&s, name, "off")?;
        let told = s.ok("notifications")?.json["notifications"].clone();
        let body = told[0]["body"].as_str().unwrap_or_default();
        ensure!(
            told.as_array().map(Vec::len) == Some(1)
                && body.contains(&format!(" with pid {pid} "))
                && body.contains(&format!("It was necessary to stop \"{name}\"")),
            "{name}, {its:?}: {told}"
        );
        let mut left = vec![];
        wait_until(Duration::from_secs(10), || {
            left = s.session_processes();
            left.retain(|p| p.1.contains(" umid=") || p.1.contains("/vde_switch "));
            left.is_empty()
        });
        ensure!(left.is_empty(), "{name}, {its:?}: left {left:?}");
        let none = |_: &Value| cards_held(&s).is_empty();
        meanwhile(&s, "the card is given back", "ls", none)?;
    }
    let asked = spy::read(&s.spy_log()).into_iter();
    let asked = asked.filter(|c| c.tool == "natbridge-stub");
    let verbs: Vec<_> = asked.filter_map(|c| c.argv.first().cloned()).collect();
    let given_back = verbs.iter().filter(|v| *v == "down").count();
    ensure!(given_back == 2, "{verbs:?}");
    drop(s);

    // a kernel that ends as soon as it begins
    o.extra_env.push(("MRN_FAKE_UML_DIES".into(), "1".into()));
    let s = ctx.launch(&o)?;
    new_project(&s, "dies.mar")?;
    play(&s, "add machine m1")?;
    s.ok("start m1")?;
    let told = |a: &Value| a["notifications"][0].is_object();
    meanwhile(&s, "its end is said", "notifications", told)?;
    becomes(&s, "m1", "off")?;
    let none = |_: &Value| cards_held(&s).is_empty();
    meanwhile(&s, "the card is given back", "ls", none)
}

/// A folder with the programs of this computer, all but `one`: what a session has to have as its
/// `PATH` not to find it.
fn programs_without(ctx: &Ctx, one: &str) -> Result<String, Fault> {
    use std::os::unix::fs::symlink;
    let folder = (ctx.env.scratch).join(format!("no-{one}-{}", std::process::id()));
    std::fs::create_dir_all(&folder)?;
    let _ = symlink(stub("sudo"), folder.join("sudo"));
    let path = std::env::var("PATH").unwrap_or_default();
    for f in path.split(':').filter_map(|d| std::fs::read_dir(d).ok()) {
        for program in f.flatten().filter(|p| p.file_name() != one) {
            // (the first of a name is the one that the PATH gives)
            let _ = symlink(program.path(), folder.join(program.file_name()));
        }
    }
    Ok(folder.display().to_string())
}

// L2-53 — the terminal that was chosen for the consoles is not installed. A kernel waits for its
// window for ever, halfway through the boot of its machine: an xterm takes its place, and that is
// said, once. Without an xterm either, a kernel is not given our script, which could open nothing:
// it finds that out by itself, and goes on. So it does where there is no X11. Where nobody answers
// at the screen, the terminal is begun in vain (what the kernel is told then: tests/terminals.rs).
fn l2_53(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let window = matches!(ctx.backend, Backend::Gui(_));
    let without = programs_without(ctx, "xterm")?;
    let place = "home/.marionnet/marionnet.conf, is not installed on this computer: ";
    let gone = |instead: &str| format!("{place}{instead}");
    let xterm = gone("the consoles of the machines open in an xterm.");
    let nothing = gone("the machines have no console.");
    let closed = |whose: &str, why: &str| format!("The {whose} do not open: {why}.");
    let of_switches = "terminals of the switches and of the routers";
    let no_x11 = "this desktop has no X11. Enable XWayland in your compositor";
    let nobody = "the screen :1077, which DISPLAY names, does not answer";
    let no_xterm = "xterm is not installed on this computer";
    let nothing = [nothing, closed(of_switches, no_xterm)];
    let all_closed =
        |why| ["consoles of the machines", of_switches].map(|whose| closed(whose, why));
    let [no_x11, nobody] = [no_x11, nobody].map(all_closed);
    let wayland = [("DISPLAY", ""), ("WAYLAND_DISPLAY", "wayland-1")];
    let elsewhere = [("DISPLAY", ":1077"), ("WAYLAND_DISPLAY", "")];
    let hidden = [("PATH", without.as_str())];
    for (asked, variables, options, opened, said) in [
        ("sleep", &[][..], ",-T,-e", Some("sleep"), &[][..]),
        ("sleep,-t,-x", &[], ",-t,-x", Some("sleep"), &[]),
        ("mrn-none,-t,-x", &[], ",-T,-e", Some("xterm"), &[xterm]),
        ("mrn-none,-t,-x", &hidden, "=xterm,-T,-e", None, &nothing),
        ("sleep,-t,-x", &wayland, ",-t,-x", Some("sleep"), &no_x11),
        ("sleep,-t,-x", &elsewhere, ",-t,-x", Some("sleep"), &nobody),
    ] {
        // where /usr/sbin is /usr/bin, no program can be hidden; and a window needs its screen
        let is = |v: &str| variables.iter().any(|(name, _)| *name == v);
        if is("PATH") && PathBuf::from("/usr/sbin/xterm").exists() || is("DISPLAY") && window {
            continue;
        }
        let mut o = l2_opts();
        o.user_conf = Some(format!("MARIONNET_TERMINAL='{asked}'\n"));
        let variables = variables
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()));
        o.extra_env.extend(variables);
        let s = ctx.launch(&o)?;
        new_project(&s, "consoles.mar")?;
        play(&s, "add machine m1\nadd machine m2\nadd switch s1")?;
        s.ok("set s1 show_vde_terminal true")?;
        for m in ["m1", "m2"] {
            let t = mark(&s);
            start(&s, m)?;
            let calls = since(&s, t);
            let kernels = spy::of_tool(&calls, "uml");
            ensure!(kernels.len() == 1, "{asked}: {} kernels", kernels.len());
            let given = kernels[0].argv.iter().find(|a| a.starts_with("xterm="));
            let given = given.map_or("", String::as_str);
            let ours = given.contains("/marionnet-uml-xterm,") == opened.is_some();
            ensure!(ours && given.ends_with(options), "{asked}, {m}: {given:?}");
            let next = calls.iter().find_map(|c| {
                let next = c.raw["env"]["MARIONNET_UML_XTERM_NEXT"].as_str()?;
                c.argv.iter().any(|a| a == given).then_some(next)
            });
            ensure!(next == opened, "{asked}, {m}: a console in {next:?}");
        }
        start(&s, "s1")?;
        let told = s.ok("notifications")?.json["notifications"].clone();
        let bodies = told.as_array().into_iter().flatten();
        let bodies: Vec<&str> = bodies.filter_map(|n| n["body"].as_str()).collect();
        let right = said.iter().all(|x| bodies.iter().any(|b| b.ends_with(x)));
        ensure!(right && bodies.len() == said.len(), "{asked}: {told}");
        // the switch does without its terminal
        s.ok("wait s1 --state=on --timeout=1")?;
        // (`doctor` is of the program with the window)
        if window {
            let doctor = s.once_more(&["doctor"])?;
            let all = String::from_utf8_lossy(&doctor.stdout).to_string();
            let mut lines = all.lines();
            let line = lines.find(|l| l.contains("Terminal of the consoles: "));
            let line = line.unwrap_or_default();
            let right = match said.is_empty() {
                true => line.starts_with("  ok  ") && line.ends_with("sleep, installed"),
                false => line.starts_with("  WARN") && line.contains(place),
            };
            ensure!(right, "{asked}: {line:?} in {all}");
        }
    }
    Ok(std::fs::remove_dir_all(&without)?)
}

// L2-54 — the images are in a folder with a space in its name, or with a letter that has one in it
// for a kernel (the `à`), or a comma. A kernel looks for its disk where its name is cut: it is
// given a link to the image, which stays out of the project, and goes when that is closed.
fn l2_54(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let at = (ctx.env.scratch).join(format!("named-{}", std::process::id()));
    for name in ["My images", "Universit\u{e0}", "a,b"] {
        let folder = at.join(name);
        let image = folder.join("machine-own-1");
        let variants = folder.join("machine-own-1_variants");
        std::fs::create_dir_all(&variants)?;
        std::fs::write(&image, "an image")?;
        std::fs::write(variants.join("v1"), "a variant")?;
        sh(&format!("chmod -R a+rX '{}'", at.display()))?;
        let mut o = l2_opts();
        let place = folder.display().to_string();
        o.extra_env
            .push(("MARIONNET_FILESYSTEMS_PATH".into(), place));
        let s = ctx.launch(&o)?;
        let lab = new_project(&s, "named.mar")?;
        play(&s, "add machine m1 --distrib=own-1\nset m1 variant v1")?;
        for _ in 0..2 {
            let t = mark(&s);
            start(&s, "m1")?;
            let calls = since(&s, t);
            let kernels = spy::of_tool(&calls, "uml");
            ensure!(kernels.len() == 1, "{name}: {} kernels", kernels.len());
            let mut disk = kernels[0].argv.iter();
            let disk = disk.find_map(|a| a.strip_prefix("ubda=")).unwrap_or("");
            let (changes, whole) = disk.split_once(',').unwrap_or_default();
            ensure!(!disk.contains([' ', '\u{e0}']), "{name}: {disk:?}");
            ensure!(!whole.contains(','), "{name}: {disk:?}");
            let read = |file: &str| std::fs::read_to_string(file).unwrap_or_default();
            ensure!(read(whole) == "an image", "{name}: {disk:?}");
            ensure!(read(changes) == "a variant", "{name}: {disk:?}");
            stop(&s, "m1")?;
        }
        save(&s)?;
        let files = read_mar(&lab)?.listing();
        ensure!(!files.iter().any(|f| f.contains("image")), "{files:?}");
        s.ok("close")?;
        let left = sh(&format!("ls -A '{}'", s.dir.join("tmp").display()))?;
        ensure!(left.trim().is_empty(), "{name}: left {left}");
        ensure!(image.is_file(), "{name}: the image is gone");
        let told = s.ok("notifications")?.json["notifications"].clone();
        ensure!(told == json!([]), "{name}: {told}");
    }
    Ok(std::fs::remove_dir_all(&at)?)
}

/// In place of `wirefilter`: it notes how many programs each of the two switches that it joins
/// is serving when it begins, and plugs into them after a while.
const SLOW_WIREFILTER: &str = r#"#!/bin/bash
ends=${*: -1}
note=
for switch in "${ends%%:*}" "${ends#*:}"; do
  name=${switch##*/}
  note+="${name%%-socket-*} $(ls "$switch" | grep -c '^[0-9]') "
done
echo "$note" >> "${0%/*}/begun"
sleep 0.3
exec wirefilter "$@"
"#;

// L2-55 — a `vde_switch` that two programs plug into at the same time may take one for the
// other: on a busy computer, one hub in forty had two ports that did not hear each other (seen
// with K3-06). Each cable begins when the switches it joins serve all those that were plugged
// into them before. (The original starts the cables inside a hub all together.)
fn l2_55(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let programs = ctx.env.scratch.join("slow-programs");
    std::fs::create_dir_all(&programs)?;
    let real = sh("command -v vde_switch")?;
    let _ = std::os::unix::fs::symlink(real.trim(), programs.join("vde_switch"));
    let notes = programs.join("begun");
    std::fs::write(programs.join("wirefilter"), SLOW_WIREFILTER)?;
    std::fs::write(&notes, "")?;
    sh(&format!(
        "chmod 777 '{0}' '{0}/wirefilter' '{0}/begun'",
        programs.display()
    ))?;
    let mut o = l2_opts();
    let prefix = format!("{}/", programs.display());
    o.extra_env.push(("MARIONNET_VDE_PREFIX".into(), prefix));
    let s = ctx.launch(&o)?;
    new_project(&s, "queue.mar")?;
    play(
        &s,
        "add hub h1\nadd switch s1\nconnect c1 h1:port1 s1:port1 --crossover\n\
         rc-set s1 port/print --enable",
    )?;
    // what each cable that began since then found: "SWITCH HOW-MANY SWITCH HOW-MANY"
    let seen = std::cell::Cell::new(0);
    let begun = |how_many: usize| -> Result<Vec<String>, Fault> {
        let lines = || std::fs::read_to_string(&notes).unwrap_or_default();
        let until = seen.get() + how_many;
        wait_until(Duration::from_secs(20), || lines().lines().count() >= until);
        let lines = lines();
        let new = lines.lines().skip(seen.replace(until));
        Ok(new.map(|l| l.trim().to_string()).collect())
    };
    // four cables inside a hub or a switch; its first port may have its cable already
    let inside = |main: &str, first: usize| -> Vec<String> {
        let of = |k: usize| if k == 0 { first } else { 0 };
        let line = |k: usize| format!("{main} {k} hublet-{k} {}", of(k));
        (0..4).map(line).collect()
    };
    let mut wrong: Vec<String> = vec![];
    let differ = |when: &str, is: Vec<String>, should: Vec<String>| {
        (is != should).then(|| format!("{when}: {is:?}, not {should:?}"))
    };
    start(&s, "h1")?;
    wrong.extend(differ("the hub starts", begun(4)?, inside("hub-h1", 0)));
    start(&s, "s1")?;
    let mut with_its_cable = vec!["hublet-0 1 hublet-0 0".to_string()];
    with_its_cable.extend(inside("switch-s1", 1));
    wrong.extend(differ("the switch starts", begun(5)?, with_its_cable));
    // its commands are about its ports: all of them are there
    let folder = s.dir.join("tmp").display().to_string();
    let journal = format!("find '{folder}' -name s1-rc_config.log -exec cat {{}} +");
    let ports = || sh(&journal).map_or(0, |said| said.matches(" ACTIVE").count());
    wait_until(Duration::from_secs(20), || ports() > 0);
    if ports() != 4 {
        wrong.push(format!("{} ports for the commands of the switch", ports()));
    }
    // one that left is gone from the hublets, which stay, when the next one begins
    stop(&s, "h1")?;
    start(&s, "h1")?;
    wrong.extend(differ("the hub again", begun(4)?, inside("hub-h1", 1)));
    s.ok("suspend c1")?;
    let unplugged = || s.ctl("can c1").is_ok_and(|r| r.raw.contains("\"resume\""));
    wait_until(Duration::from_secs(10), unplugged);
    s.ok("resume c1")?;
    let both = vec!["hublet-0 1 hublet-0 1".to_string()];
    wrong.extend(differ("the cable again", begun(1)?, both));
    ensure!(wrong.is_empty(), "{}", wrong.join("; "));
    Ok(())
}

/// A disk image of so many KiB, as it says itself, with `there` of them in the file and this date.
fn put_image(path: &Path, whole: u32, there: u64, date: u64) -> R {
    let mut head = vec![0; 2048];
    let mut superblock = |at: usize, bytes: &[u8]| {
        head[1024 + at..][..bytes.len()].copy_from_slice(bytes);
    };
    superblock(4, &whole.to_le_bytes());
    superblock(56, &0xef53u16.to_le_bytes());
    std::fs::write(path, head)?;
    let file = std::fs::OpenOptions::new().write(true).open(path)?;
    file.set_len(there << 10)?;
    file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(date))?;
    Ok(())
}

// L2-56 — no machine starts on half an image, one that is still being installed: its kernel would
// make a disk for it that no kernel takes once the image is whole, so that the machine never
// starts again. Nor with a disk that was made on another image. It is told why, and what to do;
// its disks stay as they were, and it starts as soon as it can. (The original runs a kernel, that
// ends without a word.)
fn l2_56(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    const PUBLISHED: u64 = 1_400_000_000;
    let at = (ctx.env.scratch).join(format!("half-{}", std::process::id()));
    std::fs::create_dir_all(&at)?;
    let image = at.join("machine-own-1");
    let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_secs());
    put_image(&image, 8192, 4096, now)?;
    std::fs::write(
        at.join("machine-own-1.conf"),
        format!("MTIME={PUBLISHED}\nSUPPORTED_KERNELS='/.*/'\n"),
    )?;
    sh(&format!("chmod -R a+rX '{}'", at.display()))?;
    let mut o = l2_opts();
    let folder = at.display().to_string();
    o.extra_env
        .push(("MARIONNET_FILESYSTEMS_PATH".into(), folder));
    o.extra_env.push(("MRN_FAKE_UML_LOOKS".into(), "1".into()));
    let s = ctx.launch(&o)?;
    // (its date is not the published one yet, and there is nothing to say about that)
    let told = s.ok("notifications")?.json["notifications"].clone();
    ensure!(told == json!([]), "{told}");
    new_project(&s, "half.mar")?;
    play(&s, "add machine m1 --distrib=own-1")?;

    let as_it_is = || -> Result<_, Fault> {
        let kernels = spy::of_tool(&since(&s, 0), "uml").len();
        Ok((s.ok("history")?.json, kernels))
    };
    let refused = |what: &str, words: &[&str]| -> Result<String, Fault> {
        let before = as_it_is()?;
        s.ok("notifications --clear")?;
        s.ok("start m1")?;
        let told = || Ok::<_, Fault>(s.ok("notifications")?.json["notifications"][0].clone());
        let one = || told().is_ok_and(|n| n.is_object());
        ensure!(wait_until(Duration::from_secs(30), one), "{what}: not told");
        wait_state(&s, "m1", "off", 30)?;
        let told = told()?;
        let body = told["body"].as_str().unwrap_or_default().to_string();
        let right = told["title"] == "\"m1\" was not started";
        let right = right && words.iter().all(|w| body.contains(w));
        ensure!(right, "{what}: {told}");
        ensure!(as_it_is()? == before, "{what}: it is not as before");
        ensure!(cards_held(&s).is_empty(), "{what}: {:?}", cards_held(&s));
        Ok(body)
    };
    let starts = |times: usize| -> R {
        for _ in 0..times {
            s.ok("notifications --clear")?;
            s.ok("start m1")?;
            let on = s.ctl("wait m1 --state=on --timeout=30")?.ok();
            ensure!(on, "not started: {}", s.ok("notifications")?.raw);
            stop(&s, "m1")?;
        }
        Ok(())
    };
    refused(
        "half",
        &["there is only 5 MB of 9", "it is being installed"],
    )?;
    // whole, and with its date: it makes its disk, and takes it again
    put_image(&image, 8192, 8192, PUBLISHED)?;
    starts(2)?;
    // another date: what is said puts it right
    put_image(&image, 8192, 8192, now)?;
    let command = format!("touch -d @{PUBLISHED} ");
    let body = refused("another date", &["had another date", &command])?;
    let command = body.split_once("<tt>").map_or("", |(_, c)| c);
    let command = command.split_once("</tt>").map_or("", |(c, _)| c);
    let command = command.trim_start_matches("sudo ");
    sh(&command.replace("&#39;", "'"))?;
    starts(1)?;
    // another image in its place: from its first state, it does without that disk
    put_image(&image, 16384, 16384, PUBLISHED)?;
    refused(
        "another image",
        &["9 MB long, and this one is 17", "from its first state"],
    )?;
    let first = s.ok("history")?.json["rows"][0]["fields"]["File name"].clone();
    let first = first.as_str().unwrap_or_default().to_string();
    s.ok(&format!("history-start {first}"))?;
    wait_state(&s, "m1", "on", 60)?;
    stop(&s, "m1")?;
    starts(1)?;
    // the disk names the image that it was made on, and a kernel takes that one too
    let (one, two) = (at.join("one"), at.join("two"));
    std::fs::rename(&image, &one)?;
    let link = |to: &Path| -> R {
        let _ = std::fs::remove_file(&image);
        Ok(std::os::unix::fs::symlink(to, &image)?)
    };
    link(&one)?;
    s.ok(&format!("history-start {first}"))?;
    wait_state(&s, "m1", "on", 60)?;
    stop(&s, "m1")?;
    put_image(&two, 8192, 8192, PUBLISHED)?;
    sh(&format!("chmod a+r '{}'", two.display()))?;
    link(&two)?;
    starts(1)?;
    std::fs::remove_file(&one)?;
    refused("not even that one", &["made on another"])?;
    s.ok("close --no-save")?;
    Ok(std::fs::remove_dir_all(&at)?)
}
