// Level 3 — real connectivity, end to end.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// Real UML guests, real VDE, real taps. The verdicts are SEMANTIC (reachability, statistics
// within tolerances, counters), never byte traces: two backends must give the same answers to
// the same questions asked inside the guests. The cases run one after the other (the runner
// never parallelizes L3): they share the host network, the eth42 address plan and NET_ADMIN.
//
// Guest images: the i386 images (debian-wheezy, guignol machine and router, kernel
// linux-6.12.95-i386). The x86_64 trixie image is exercised by L3-18, L3-22 and L3-26, which need
// a host without AMX (see Need::Uml64). With `--guests container` the same cases are played with
// Kathará's images in their place (Session::for_its_guests), on any processor.

use super::common::*;
use crate::ensure;
use crate::session::{chown_tree, ppid, Backend, LaunchOpts, Session};
use crate::suite::{fail, skip, Case, Ctx, Fault, Level, Need, R};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const WHEEZY: &str = "--distrib=debian-wheezy-08367";
const GUIGNOL: &str = "--distrib=guignol-18474";

fn l3_session(ctx: &Ctx) -> Result<Session, Fault> {
    l3_session_with(ctx, LaunchOpts::default())
}
fn l3_session_with(ctx: &Ctx, o: LaunchOpts) -> Result<Session, Fault> {
    ctx.launch(&o)
}

/// Run a command in a guest; (exit status, output). It has `timeout` seconds, and never less
/// than a minute: a slow computer is not a failure.
fn exec(s: &Session, vm: &str, cmd: &str, timeout: u32) -> Result<(i64, String), Fault> {
    let timeout = timeout.max(60);
    let r = s.ctl(&format!("exec {vm} {cmd} --timeout={timeout}"))?;
    if !r.ok() {
        return fail(format!("exec {vm} `{cmd}` refused: {}", r.raw));
    }
    Ok((
        r.json["status"].as_i64().unwrap_or(-1),
        r.json["output"].as_str().unwrap_or("").to_string(),
    ))
}

/// Wait until `name` is on. The original answers "timeout" at once when its GTK thread is slow,
/// as on a slow computer: it is asked again.
fn wait_on(s: &Session, name: &str, limit: Duration) -> R {
    let t0 = Instant::now();
    loop {
        let r = s.ctl(&format!(
            "wait {name} --state=on --timeout={}",
            limit.as_secs()
        ))?;
        if r.ok() {
            return Ok(());
        }
        let busy = r.raw.contains("the GTK main thread did not answer");
        ensure!(
            busy && t0.elapsed() < limit,
            "{name} did not start: {}\n{}",
            r.raw,
            told(s)
        );
    }
}

/// What the program has told the user.
fn told(s: &Session) -> String {
    s.ctl("notifications").map(|r| r.raw).unwrap_or_default()
}

/// Start the given components and wait until every guest among them answers `exec`.
pub(super) fn boot(s: &Session, names: &[&str], guests: &[&str]) -> R {
    for n in names {
        s.ok(&format!("start {n}"))?;
    }
    for n in names {
        wait_on(s, n, Duration::from_secs(120))?;
    }
    let t0 = Instant::now();
    for g in guests {
        loop {
            // (a question given up is answered all the same, before the next one: on a slow
            // computer, always too late)
            if let Ok(r) = s.ctl(&format!("exec {g} true --timeout=60")) {
                if r.ok() && r.json["status"] == 0 {
                    break;
                }
            }
            ensure!(s.is_alive(), "Marionnet is gone, and guest {g} with it");
            let off = s.ctl(&format!("can {g}")).map(|r| r.json["state"] == "off");
            ensure!(off != Ok(true), "guest {g} went off: {}", told(s));
            ensure!(
                t0.elapsed() < Duration::from_secs(300),
                "guest {g} never answered exec (300 s)"
            );
            std::thread::sleep(Duration::from_secs(2));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
struct Ping {
    sent: u32,
    received: u32,
    duplicates: u32,
    rtt_min: f64,
    rtt_avg: f64,
}

fn ping(s: &Session, vm: &str, target: &str, count: u32, extra: &str) -> Result<Ping, Fault> {
    let (_st, out) = exec(
        s,
        vm,
        &format!("ping {extra} -c {count} -i 0.2 -W 2 {target}"),
        count * 2 + 20,
    )?;
    parse_ping(&out).ok_or_else(|| Fault::Fail(format!("cannot parse ping output:\n{out}")))
}

fn parse_ping(out: &str) -> Option<Ping> {
    let stats = out.lines().find(|l| l.contains("packets transmitted"))?;
    let num = |key: &str| -> u32 {
        stats
            .split(',')
            .find(|p| p.contains(key))
            .and_then(|p| p.split_whitespace().next())
            .and_then(|n| n.trim_start_matches('+').parse().ok())
            .unwrap_or(0)
    };
    let (mut rtt_min, mut rtt_avg) = (0.0, 0.0);
    if let Some(l) = out.lines().find(|l| l.contains("min/avg/max")) {
        if let Some(v) = l.split('=').nth(1) {
            let xs: Vec<f64> = v
                .trim()
                .split(['/', ' '])
                .filter_map(|x| x.parse().ok())
                .collect();
            if xs.len() >= 2 {
                rtt_min = xs[0];
                rtt_avg = xs[1];
            }
        }
    }
    Some(Ping {
        sent: num("transmitted"),
        received: num("received"),
        duplicates: num("duplicates"),
        rtt_min,
        rtt_avg,
    })
}

fn reachable(s: &Session, vm: &str, target: &str) -> Result<bool, Fault> {
    // a first packet may be lost to ARP or to a converging bridge: 5 tries
    Ok(ping(s, vm, target, 5, "")?.received > 0)
}

fn rx_packets(s: &Session, vm: &str, dev: &str) -> Result<u64, Fault> {
    let (_, out) = exec(
        s,
        vm,
        &format!("cat /sys/class/net/{dev}/statistics/rx_packets"),
        10,
    )?;
    out.trim()
        .parse()
        .map_err(|_| Fault::Fail(format!("rx_packets of {vm}:{dev}: {out}")))
}

pub(super) fn write_work(s: &Session, name: &str, content: &str) -> Result<String, Fault> {
    let p = s.work().join(name);
    std::fs::write(&p, content)?;
    chown_tree(&p, s.env());
    Ok(p.display().to_string())
}

// ------------------------------------------------------------------------------------------
// L3-01 — two machines, crossover cable: reachability; a straight cable between them is
// "incorrect" and never started: no reachability.
fn l3_01(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    new_project(&s, "pair.mar")?;
    play(&s, &format!("add machine m1 {WHEEZY}\nadd machine m2 {WHEEZY}\nadd machine m3 {GUIGNOL}\nadd machine m4 {GUIGNOL}"))?;
    play(
        &s,
        "connect c1 m1:eth0 m2:eth0 --crossover\nconnect c2 m3:eth0 m4:eth0",
    )?;
    play(&s, "ifconfig-set m1 eth0 ipv4-address 10.0.0.1/24\nifconfig-set m2 eth0 ipv4-address 10.0.0.2/24\nifconfig-set m3 eth0 ipv4-address 10.0.1.3/24\nifconfig-set m4 eth0 ipv4-address 10.0.1.4/24")?;
    boot(&s, &["m1", "m2", "m3", "m4"], &["m1", "m2", "m3", "m4"])?;
    let crossover = reachable(&s, "m1", "10.0.0.2")?;
    let straight = reachable(&s, "m3", "10.0.1.4")?;
    ensure!(crossover, "crossover cable: m1 cannot reach m2");
    ensure!(
        !straight,
        "straight cable between two MDI ports: m3 reaches m4 (the cable should never start)"
    );
    ctx.golden(
        "verdicts",
        &json!({"crossover_reachable": crossover, "straight_reachable": straight}),
    )?;
    Ok(())
}

// L3-02 — hub versus switch: a third station sees the others' traffic on a hub only.
fn l3_02(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    new_project(&s, "hubsw.mar")?;
    let mut lines = vec!["add hub h1".to_string(), "add switch s1".to_string()];
    for (i, dev) in [
        (1, "h1"),
        (2, "h1"),
        (3, "h1"),
        (4, "s1"),
        (5, "s1"),
        (6, "s1"),
    ] {
        lines.push(format!("add machine m{i} {WHEEZY}"));
        lines.push(format!(
            "connect c{i} m{i}:eth0 {dev}:port{}",
            (i - 1) % 3 + 1
        ));
        lines.push(format!("ifconfig-set m{i} eth0 ipv4-address 10.0.0.{i}/24"));
    }
    play(&s, &lines.join("\n"))?;
    let all = ["h1", "s1", "m1", "m2", "m3", "m4", "m5", "m6"];
    boot(&s, &all, &["m1", "m2", "m3", "m4", "m5", "m6"])?;
    // warm up ARP and the switch's MAC table
    for (a, b) in [
        ("m1", "10.0.0.2"),
        ("m4", "10.0.0.5"),
        ("m3", "10.0.0.1"),
        ("m6", "10.0.0.4"),
    ] {
        reachable(&s, a, b)?;
    }
    let hub_before = rx_packets(&s, "m3", "eth0")?;
    let sw_before = rx_packets(&s, "m6", "eth0")?;
    let p1 = ping(&s, "m1", "10.0.0.2", 100, "-q")?;
    let p2 = ping(&s, "m4", "10.0.0.5", 100, "-q")?;
    let hub_seen = rx_packets(&s, "m3", "eth0")? - hub_before;
    let sw_seen = rx_packets(&s, "m6", "eth0")? - sw_before;
    ensure!(
        p1.received >= 95 && p2.received >= 95,
        "pings lost: hub {p1:?} switch {p2:?}"
    );
    ensure!(
        hub_seen >= 190,
        "on a hub the third station should see ~200 frames, saw {hub_seen}"
    );
    ensure!(
        sw_seen <= 20,
        "on a switch the third station should see almost nothing, saw {sw_seen}"
    );
    let sw = s.ok("switch-info s1 macs")?;
    let learnt = sw.raw.matches("02:04:06").count();
    ensure!(learnt >= 2, "the switch learnt {learnt} MAC(s)");
    ctx.golden("verdicts", &json!({"hub_third_party_sees_traffic": true, "switch_third_party_isolated": true, "switch_learnt_at_least_two": true}))?;
    Ok(())
}

// L3-03 — VLANs on a switch, configured by its rc file.
fn l3_03(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    new_project(&s, "vlan.mar")?;
    let mut lines = vec!["add switch s1 --ports=4".to_string()];
    for i in 1..=3 {
        lines.push(format!("add machine m{i} {WHEEZY}"));
        lines.push(format!("connect c{i} m{i}:eth0 s1:port{i}"));
        lines.push(format!("ifconfig-set m{i} eth0 ipv4-address 10.0.0.{i}/24"));
    }
    play(&s, &lines.join("\n"))?;
    let rc = write_work(
        &s,
        "vlan.rc",
        "vlan/create 10\nport/setvlan 1 10\nport/setvlan 2 10\n",
    )?;
    s.ok(&format!("rc-set s1 --from={rc} --enable"))?;
    boot(&s, &["s1", "m1", "m2", "m3"], &["m1", "m2", "m3"])?;
    let same = reachable(&s, "m1", "10.0.0.2")?;
    let cross = reachable(&s, "m1", "10.0.0.3")?;
    let vlans = s.ok("switch-info s1 vlans")?;
    ensure!(same, "m1 and m2 share VLAN 10 but cannot talk");
    ensure!(!cross, "m3 (untagged VLAN 0) is reachable from VLAN 10");
    ctx.golden("verdicts", &json!({"same_vlan": same, "other_vlan": cross}))?;
    ctx.note(format!(
        "vlans: {}",
        vlans
            .json
            .get("vlans")
            .map(|v| v.to_string())
            .unwrap_or_default()
    ));
    Ok(())
}

// L3-04 — a loop of switches with fast STP: no storm, connectivity, a blocked port.
fn l3_04(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    new_project(&s, "stp.mar")?;
    play(&s, &format!(
        "add switch s1\nadd switch s2\nset s1 activate_fstp true\nset s2 activate_fstp true\n\
         connect l1 s1:port3 s2:port3 --crossover\nconnect l2 s1:port4 s2:port4 --crossover\n\
         add machine m1 {WHEEZY}\nadd machine m2 {WHEEZY}\nconnect c1 m1:eth0 s1:port1\nconnect c2 m2:eth0 s2:port1\n\
         ifconfig-set m1 eth0 ipv4-address 10.0.0.1/24\nifconfig-set m2 eth0 ipv4-address 10.0.0.2/24"
    ))?;
    boot(&s, &["s1", "s2", "m1", "m2"], &["m1", "m2"])?;
    std::thread::sleep(Duration::from_secs(10)); // STP convergence
    let p = ping(&s, "m1", "10.0.0.2", 50, "-q")?;
    let fstp1 = s.ok("switch-info s1 fstp")?;
    let fstp2 = s.ok("switch-info s2 fstp")?;
    ensure!(p.received >= 45, "loop with fstp: {p:?}");
    ensure!(
        p.duplicates == 0,
        "duplicates in a loop protected by STP: {p:?}"
    );
    // vde_switch publishes the port roles; a loop is broken by one alternate/backup port.
    let roles: Vec<String> = [&fstp1, &fstp2]
        .iter()
        .flat_map(|r| {
            r.json["tables"][0]["entries"][0]["ports"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|p| p["role"].as_str().map(String::from))
        .collect();
    // The redundant link is marked Alternate/Backup at its ends (the case of the word varies
    // with the vde_switch output); one switch is the root, the other has one root port.
    let roles: Vec<String> = roles.into_iter().map(|r| r.to_lowercase()).collect();
    let alternates = roles.iter().filter(|r| r.starts_with("alternate")).count();
    let root_ports = roles.iter().filter(|r| *r == "root").count();
    let roots = [&fstp1, &fstp2]
        .iter()
        .filter(|r| r.json["tables"][0]["entries"][0]["rootswitch"] == true)
        .count();
    ensure!(
        alternates >= 1,
        "no alternate/backup port in the loop, roles: {roles:?}"
    );
    ensure!(
        root_ports == 1 && roots == 1,
        "expected one root switch and one root port, got {roots} and {root_ports}: {roles:?}"
    );
    ctx.golden("verdicts", &json!({"connectivity": true, "no_duplicates": true, "loop_broken_by_alternate": true, "one_root": true}))?;
    Ok(())
}

// L3-05 — routers: static routing through one router, then RIP across three routers.
fn l3_05(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    new_project(&s, "rt.mar")?;
    play(&s, &format!(
        "add machine m1 {WHEEZY}\nadd machine m2 {WHEEZY}\nadd router r1\nadd router r2\nadd router r3\n\
         connect c1 m1:eth0 r1:port1 --crossover\nconnect c2 r1:port2 r2:port1 --crossover\n\
         connect c3 r2:port2 r3:port1 --crossover\nconnect c4 r3:port2 m2:eth0 --crossover\n\
         ifconfig-set m1 eth0 ipv4-address 10.1.0.1/24\nifconfig-set m1 eth0 ipv4-gateway 10.1.0.254\n\
         ifconfig-set m2 eth0 ipv4-address 10.4.0.1/24\nifconfig-set m2 eth0 ipv4-gateway 10.4.0.254\n\
         ifconfig-set r1 port1 ipv4-address 10.1.0.254/24\nifconfig-set r1 port2 ipv4-address 10.2.0.1/24\n\
         ifconfig-set r2 port1 ipv4-address 10.2.0.2/24\nifconfig-set r2 port2 ipv4-address 10.3.0.1/24\n\
         ifconfig-set r3 port1 ipv4-address 10.3.0.2/24\nifconfig-set r3 port2 ipv4-address 10.4.0.254/24"
    ))?;
    let ripd = write_work(
        &s,
        "ripd.conf",
        "hostname ripd\npassword zebra\nrouter rip\n network 10.0.0.0/8\n redistribute connected\n",
    )?;
    for r in ["r1", "r2", "r3"] {
        s.ok(&format!(
            "rc-set {r} --from={ripd} --field=quagga_rip --enable --select"
        ))?;
    }
    boot(
        &s,
        &["m1", "m2", "r1", "r2", "r3"],
        &["m1", "m2", "r1", "r2", "r3"],
    )?;
    // RIP converges in a few update periods
    let t0 = Instant::now();
    let mut ok = false;
    while t0.elapsed() < Duration::from_secs(150) {
        if reachable(&s, "m1", "10.4.0.1")? {
            ok = true;
            break;
        }
        std::thread::sleep(Duration::from_secs(5));
    }
    ensure!(
        ok,
        "m1 cannot reach m2 across three RIP routers after 150 s"
    );
    let (_, tr) = exec(&s, "m1", "traceroute -n -w 2 -q 1 10.4.0.1", 60)?;
    let hops = tr
        .lines()
        .filter(|l| {
            l.trim_start()
                .chars()
                .next()
                .map(|c| c.is_ascii_digit())
                .unwrap_or(false)
        })
        .count();
    ensure!(
        hops == 4,
        "expected 4 hops (r1, r2, r3, m2), traceroute says {hops}:\n{tr}"
    );
    let (_, routes) = exec(&s, "r1", "ip route", 10)?;
    ensure!(
        routes.contains("10.4.0.0/24"),
        "r1 has no route to 10.4.0.0/24:\n{routes}"
    );
    ctx.golden(
        "verdicts",
        &json!({"end_to_end": true, "hops": hops, "r1_learnt_10.4.0.0/24": true}),
    )?;
    Ok(())
}

// L3-06 — the session-7 lab of the oracle (netfilter, SNAT), on the wheezy image.
fn l3_06(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    let lab_dir = ctx.env.oracle_src.join("doc-src/labs/session-7");
    let lab = std::fs::read_to_string(lab_dir.join("lab.mrn"))?;
    let path = mar_path(&s, "session-7.mar");
    let script: String = lab
        .lines()
        .map(|l| {
            let l = l.trim();
            if l.starts_with("new ") {
                format!("new {} --no-save", path.display())
            } else if l.starts_with("add machine") {
                format!("{l} {WHEEZY}")
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    play(&s, &script)?;
    for (vm, f) in [
        ("m1", "m1-scenario.sh"),
        ("intruder", "intruder-scenario.sh"),
        ("r1", "r1-solution.sh"),
    ] {
        let p = write_work(&s, f, &std::fs::read_to_string(lab_dir.join(f))?)?;
        s.ok(&format!("rc-set {vm} --from={p} --enable"))?;
    }
    boot(
        &s,
        &["h1", "h3", "m1", "r1", "intruder"],
        &["m1", "r1", "intruder"],
    )?;
    std::thread::sleep(Duration::from_secs(3));
    // The intruder has no route back to 192.168.1.0/24: m1 reaching it proves the SNAT.
    let out = reachable(&s, "m1", "10.0.0.9")?;
    let back = reachable(&s, "intruder", "192.168.1.1")?;
    let (_, nat) = exec(&s, "r1", "iptables -t nat -S POSTROUTING", 10)?;
    ensure!(out, "m1 cannot reach the outside through r1 (SNAT)");
    ensure!(
        !back,
        "the intruder reaches the LAN (FORWARD policy not enforced)"
    );
    ensure!(
        nat.contains("MASQUERADE"),
        "no MASQUERADE rule on r1:\n{nat}"
    );
    ctx.golden(
        "verdicts",
        &json!({"lan_to_outside": out, "outside_to_lan": back}),
    )?;
    Ok(())
}

// L3-07 — defects of a cable: loss, delay, duplication, measured by ping.
fn l3_07(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    new_project(&s, "defects.mar")?;
    play(&s, &format!(
        "add machine m1 {WHEEZY}\nadd machine m2 {WHEEZY}\nadd machine m3 {WHEEZY}\nadd machine m4 {WHEEZY}\nadd machine m5 {WHEEZY}\nadd machine m6 {WHEEZY}\n\
         connect c1 m1:eth0 m2:eth0 --crossover\nconnect c2 m3:eth0 m4:eth0 --crossover\nconnect c3 m5:eth0 m6:eth0 --crossover\n\
         ifconfig-set m1 eth0 ipv4-address 10.0.1.1/24\nifconfig-set m2 eth0 ipv4-address 10.0.1.2/24\n\
         ifconfig-set m3 eth0 ipv4-address 10.0.2.1/24\nifconfig-set m4 eth0 ipv4-address 10.0.2.2/24\n\
         ifconfig-set m5 eth0 ipv4-address 10.0.3.1/24\nifconfig-set m6 eth0 ipv4-address 10.0.3.2/24\n\
         defects-set c1 rightward loss 30\n\
         defects-set c2 rightward minimum-delay-ms 100\ndefects-set c2 rightward maximum-delay-ms 100\n\
         defects-set c3 rightward duplication 50"
    ))?;
    boot(
        &s,
        &["m1", "m2", "m3", "m4", "m5", "m6"],
        &["m1", "m2", "m3", "m4", "m5", "m6"],
    )?;
    reachable(&s, "m1", "10.0.1.2")?; // ARP
    reachable(&s, "m3", "10.0.2.2")?;
    reachable(&s, "m5", "10.0.3.2")?;
    let loss = ping(&s, "m1", "10.0.1.2", 200, "-q")?;
    let delay = ping(&s, "m3", "10.0.2.2", 30, "-q")?;
    let dup = ping(&s, "m5", "10.0.3.2", 100, "-q")?;
    let loss_pct = 100.0 * (1.0 - loss.received as f64 / loss.sent as f64);
    ensure!(
        (15.0..=45.0).contains(&loss_pct),
        "loss 30% one way: measured {loss_pct:.1}% ({loss:?})"
    );
    // Quirk Q-17: "minimum delay" and "maximum delay" reach wirefilter as `-d MIN+MAX`, which
    // wirefilter reads as a value and a range (uniform in MIN±MAX): 100/100 is 0–200 ms one way.
    ensure!(
        delay.rtt_avg >= 60.0 && delay.rtt_avg <= 150.0,
        "delay 100±100 ms one way: RTT avg {} ms",
        delay.rtt_avg
    );
    ensure!(
        dup.duplicates >= 20,
        "duplication 50%: only {} duplicates",
        dup.duplicates
    );
    ctx.golden(
        "verdicts",
        &json!({"loss_in_band": true, "delay_in_band": true, "duplicates_seen": true}),
    )?;
    ctx.note(format!(
        "loss {loss_pct:.1}%, rtt min/avg {}/{} ms, dup {}",
        delay.rtt_min, delay.rtt_avg, dup.duplicates
    ));
    Ok(())
}

// L3-08 — a cloud between two machines: its defects apply to the crossing traffic.
fn l3_08(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    new_project(&s, "cloud.mar")?;
    play(&s, &format!(
        "add machine m1 {WHEEZY}\nadd machine m2 {WHEEZY}\nadd cloud k1\n\
         connect c1 m1:eth0 k1:port0\nconnect c2 k1:port1 m2:eth0\n\
         ifconfig-set m1 eth0 ipv4-address 10.0.0.1/24\nifconfig-set m2 eth0 ipv4-address 10.0.0.2/24\n\
         defects-set k1 port0 inward minimum-delay-ms 40\ndefects-set k1 port0 inward maximum-delay-ms 80"
    ))?;
    boot(&s, &["k1", "m1", "m2"], &["m1", "m2"])?;
    reachable(&s, "m1", "10.0.0.2")?;
    let p = ping(&s, "m1", "10.0.0.2", 60, "-q")?;
    ensure!(p.received >= 57, "cloud lost packets: {p:?}");
    // 40±80 ms one way (Q-17), clipped at 0: 45 on average, 5 more or less with so many pings;
    // it lands well above the undelayed RTT.
    ensure!(
        p.rtt_avg >= 20.0 && p.rtt_avg <= 120.0,
        "cloud delay 40±80 ms one way: {p:?}"
    );
    ctx.golden("verdicts", &json!({"crossing": true, "delayed": true}))?;
    Ok(())
}

// L3-09 — world gateway (slirpvde): DHCP lease, gateway reachable.
fn l3_09(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    new_project(&s, "gw.mar")?;
    play(
        &s,
        &format!("add world_gateway g1\nadd machine m1 {WHEEZY}\nconnect c1 m1:eth0 g1:port1"),
    )?;
    boot(&s, &["g1", "m1"], &["m1"])?;
    let (st, out) = exec(
        &s,
        "m1",
        "sh -c 'dhclient -1 eth0 >/dev/null 2>&1; ip -4 -o addr show dev eth0'",
        60,
    )?;
    ensure!(
        st == 0 && out.contains("10.0.2."),
        "no DHCP lease from slirpvde: {out}"
    );
    let gw = reachable(&s, "m1", "10.0.2.2")?;
    ensure!(gw, "slirp gateway 10.0.2.2 unreachable");
    ctx.golden(
        "verdicts",
        &json!({"dhcp_lease_in_10.0.2.0/24": true, "gateway_reachable": gw}),
    )?;
    Ok(())
}

// L3-10 — NAT bridge: DHCP from dnsmasq, host side reachable, no leftover after stop.
fn l3_10(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    new_project(&s, "nat.mar")?;
    play(&s, &format!("add nat_bridge nb1\nset nb1 network_address 192.168.213.0\nadd machine m1 {WHEEZY}\nconnect c1 m1:eth0 nb1:port1"))?;
    boot(&s, &["nb1", "m1"], &["m1"])?;
    let (st, out) = exec(
        &s,
        "m1",
        "sh -c 'dhclient -1 eth0 >/dev/null 2>&1; ip -4 -o addr show dev eth0'",
        60,
    )?;
    let leased = out
        .split_whitespace()
        .find(|w| w.starts_with("192.168.213."))
        .and_then(|w| w.split('/').next())
        .and_then(|a| a.rsplit('.').next())
        .and_then(|o| o.parse::<u32>().ok());
    ensure!(
        st == 0 && leased.map(|o| (100..=200).contains(&o)).unwrap_or(false),
        "no lease in .100–.200: {out}\nthe DHCP servers of the computer: {}\n{}\n{}",
        sh("pgrep -a dnsmasq || true")?.trim(),
        told(&s),
        sh("ip -br addr; ls -l /run/marionnet-natbridge/*; journalctl -n 12 --no-pager -t dnsmasq -t dnsmasq-dhcp -t sudo -t kernel || true")?
    );
    ensure!(
        reachable(&s, "m1", "192.168.213.1")?,
        "host side of the NAT bridge unreachable"
    );
    play(&s, "stop m1\nstop nb1")?;
    s.ctl("wait-all --state=off --timeout=120")?;
    std::thread::sleep(Duration::from_secs(2));
    let rules = sh("iptables-save | grep -c '192.168.213' || true")?;
    let links = sh("ip -o link show | grep -c mnbr || true")?;
    let dns = sh("pgrep -fc '[d]nsmasq.*192.168.213' || true")?;
    ensure!(
        rules.trim() == "0" && links.trim() == "0" && dns.trim() == "0",
        "leftovers: rules={} bridges={} dnsmasq={}",
        rules.trim(),
        links.trim(),
        dns.trim()
    );
    ctx.golden(
        "verdicts",
        &json!({"lease_in_range": true, "host_reachable": true, "no_leftovers": true}),
    )?;
    Ok(())
}

// L3-11 — LAN bridge on a test bridge (the host NIC is never touched): the guest reaches an
// address of the host bridge.
fn l3_11(ctx: &mut Ctx) -> R {
    let br = format!("mrnl3br{}", rand_u32() % 1000);
    sh(&format!(
        "ip link add {br} type bridge && ip addr add 10.77.0.1/24 dev {br} && ip link set {br} up"
    ))?;
    let res = (|| -> R {
        let mut o = LaunchOpts::default();
        let stub = crate::env::harness_dir().join("fixtures/stubs/fake-lanbridge.sh");
        o.extra_env.push((
            "MARIONNET_LANBRIDGE_SCRIPT".into(),
            stub.display().to_string(),
        ));
        o.extra_env.push(("MRN_TEST_BRIDGE".into(), br.clone()));
        let s = l3_session_with(ctx, o)?;
        new_project(&s, "lan.mar")?;
        play(&s, &format!("add world_bridge wb1\nadd machine m1 {WHEEZY}\nconnect c1 m1:eth0 wb1:port1\nifconfig-set m1 eth0 ipv4-address 10.77.0.2/24"))?;
        boot(&s, &["wb1", "m1"], &["m1"])?;
        let ok = reachable(&s, "m1", "10.77.0.1")?;
        ensure!(ok, "the guest cannot reach the host bridge");
        ctx.golden("verdicts", &json!({"host_bridge_reachable": ok}))?;
        Ok(())
    })();
    let _ = sh(&format!("ip link del {br}"));
    res
}

/// `ping6`, until something comes back or `tries` are over: how many routers the answer crossed.
fn ping6(s: &Session, vm: &str, target: &str, tries: u32) -> Result<Option<u32>, Fault> {
    for _ in 0..tries {
        let (_, out) = exec(s, vm, &format!("ping6 -c 3 -i 0.3 -W 2 {target}"), 30)?;
        let ttl = out
            .split_whitespace()
            .find_map(|w| w.strip_prefix("ttl=")?.parse::<u32>().ok());
        if let Some(ttl) = ttl {
            return Ok(Some(64u32.saturating_sub(ttl)));
        }
        std::thread::sleep(Duration::from_secs(3));
    }
    Ok(None)
}

/// A card with an IPv6 address and no IPv4 one, in `vm`, whose IPv6 gateway is `peer`.
fn ipv6_alone(s: &Session, vm: &str, peer: &str) -> Result<Value, Fault> {
    let (_, link) = exec(s, vm, "ip link show dev eth0", 10)?;
    let (_, route) = exec(s, vm, "ip -6 route show", 10)?;
    Ok(json!({
        "interface_up": link.contains(",UP"),
        "default_route": route.contains(&format!("default via {peer}")),
        "ping6": ping6(s, vm, peer, 2)?.is_some()
    }))
}

// L3-12 — IPv6 address and gateway, MTU and MAC from ifconfig-set. A second pair is given
// IPv6 only: on the original's wheezy image the interface stays DOWN (quirk Q-19), which the
// port does not keep (divergences.toml).
fn l3_12(ctx: &mut Ctx) -> R {
    if ctx.env.containers.is_some() && !kernel_has_ipv6() {
        return skip(NO_IPV6);
    }
    let s = l3_session(ctx)?;
    new_project(&s, "v6.mar")?;
    play(&s, &format!(
        "add machine m1 {WHEEZY}\nadd machine m2 {WHEEZY}\nconnect c1 m1:eth0 m2:eth0 --crossover\n\
         ifconfig-set m1 eth0 ipv4-address 10.0.0.1/24\nifconfig-set m2 eth0 ipv4-address 10.0.0.2/24\n\
         ifconfig-set m1 eth0 ipv6-address fc00:1::1/64\nifconfig-set m2 eth0 ipv6-address fc00:1::2/64\n\
         ifconfig-set m1 eth0 ipv6-gateway fc00:1::2\nifconfig-set m1 eth0 mtu 1400\n\
         ifconfig-set m1 eth0 mac-address 02:04:06:aa:bb:cc\n\
         add machine m3 {WHEEZY}\nadd machine m4 {WHEEZY}\nconnect c2 m3:eth0 m4:eth0 --crossover\n\
         ifconfig-set m3 eth0 ipv6-address fc00:2::3/64\nifconfig-set m4 eth0 ipv6-address fc00:2::4/64\n\
         ifconfig-set m3 eth0 ipv6-gateway fc00:2::4"
    ))?;
    boot(&s, &["m1", "m2", "m3", "m4"], &["m1", "m2", "m3", "m4"])?;
    std::thread::sleep(Duration::from_secs(3)); // DAD
    let (_, addr) = exec(&s, "m1", "ip -6 addr show dev eth0", 10)?;
    let (_, link) = exec(&s, "m1", "ip link show dev eth0", 10)?;
    let (_, route) = exec(&s, "m1", "ip -6 route show", 10)?;
    let (_, p6) = exec(&s, "m1", "ping6 -c 5 -i 0.2 fc00:1::2", 30)?;
    let got = parse_ping(&p6).map(|p| p.received).unwrap_or(0);
    ensure!(
        addr.contains("fc00:1::1/64"),
        "IPv6 address not configured:\n{addr}"
    );
    ensure!(
        link.contains("mtu 1400") && link.contains("02:04:06:aa:bb:cc"),
        "MTU/MAC not configured:\n{link}"
    );
    ensure!(
        route.contains("default via fc00:1::2"),
        "IPv6 default route missing:\n{route}"
    );
    ensure!(got > 0, "ping6 failed:\n{p6}");
    let v6only = ipv6_alone(&s, "m3", "fc00:2::4")?;
    ensure!(
        matches!(ctx.backend, Backend::Oracle)
            || v6only == json!({"interface_up": true, "default_route": true, "ping6": true}),
        "an interface with an IPv6 address only does not work: {v6only}"
    );
    ctx.golden("verdicts", &json!({
        "dual_stack": {"address": true, "mtu": true, "mac": true, "default_route": true, "ping6": true}
    }))?;
    ctx.golden("ipv6-only", &v6only)?;
    Ok(())
}

// L3-13 — hot cabling: plug and unplug a cable while everything runs.
fn l3_13(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    new_project(&s, "hot.mar")?;
    play(&s, &format!(
        "add switch s1\nadd hub h1\nadd machine m1 {WHEEZY}\nadd machine m2 {WHEEZY}\n\
         connect c1 m1:eth0 s1:port1\nconnect c2 m2:eth0 h1:port1\n\
         ifconfig-set m1 eth0 ipv4-address 10.0.0.1/24\nifconfig-set m2 eth0 ipv4-address 10.0.0.2/24"
    ))?;
    boot(&s, &["s1", "h1", "m1", "m2"], &["m1", "m2"])?;
    let before = reachable(&s, "m1", "10.0.0.2")?;
    s.ok("connect up s1:port2 h1:port2 --crossover")?;
    std::thread::sleep(Duration::from_secs(2));
    let plugged = reachable(&s, "m1", "10.0.0.2")?;
    s.ok("del up")?;
    std::thread::sleep(Duration::from_secs(2));
    let unplugged = reachable(&s, "m1", "10.0.0.2")?;
    ensure!(
        !before && plugged && !unplugged,
        "hot cabling: before={before} plugged={plugged} unplugged={unplugged}"
    );
    ctx.golden(
        "verdicts",
        &json!({"before": before, "plugged": plugged, "unplugged": unplugged}),
    )?;
    Ok(())
}

// L3-14 — suspend/resume of a machine and of a cable during traffic.
fn l3_14(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    new_project(&s, "susp.mar")?;
    play(&s, &format!(
        "add machine m1 {WHEEZY}\nadd machine m2 {WHEEZY}\nconnect c1 m1:eth0 m2:eth0 --crossover\n\
         ifconfig-set m1 eth0 ipv4-address 10.0.0.1/24\nifconfig-set m2 eth0 ipv4-address 10.0.0.2/24"
    ))?;
    boot(&s, &["m1", "m2"], &["m1", "m2"])?;
    let a = reachable(&s, "m1", "10.0.0.2")?;
    s.ok("suspend c1")?;
    std::thread::sleep(Duration::from_secs(1));
    let b = reachable(&s, "m1", "10.0.0.2")?;
    s.ok("resume c1")?;
    std::thread::sleep(Duration::from_secs(2));
    let c = reachable(&s, "m1", "10.0.0.2")?;
    s.ok("suspend m2")?;
    s.ok("wait m2 --state=sleeping --timeout=30")?;
    let d = ping(&s, "m1", "10.0.0.2", 5, "")?.received > 0;
    s.ok("resume m2")?;
    s.ok("wait m2 --state=on --timeout=30")?;
    std::thread::sleep(Duration::from_secs(2));
    let e = reachable(&s, "m1", "10.0.0.2")?;
    ensure!(a && !b && c && !d && e, "suspend/resume: up={a} cable-suspended={b} cable-resumed={c} m2-suspended={d} m2-resumed={e}");
    ctx.golden("verdicts", &json!({"initial": a, "cable_suspended": b, "cable_resumed": c, "machine_suspended": d, "machine_resumed": e}))?;
    Ok(())
}

// L3-15 — the history of a machine: a file written in a state is in that state only.
fn l3_15(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    new_project(&s, "hist.mar")?;
    play(&s, &format!("add machine m1 {WHEEZY}"))?;
    boot(&s, &["m1"], &["m1"])?;
    exec(
        &s,
        "m1",
        "sh -c 'echo marionnet-mark > /root/mark; sync'",
        20,
    )?;
    s.ok("stop m1")?;
    s.ok("wait m1 --state=off --timeout=180")?;
    boot(&s, &["m1"], &["m1"])?; // continues from the most recent state
    let (_, kept) = exec(&s, "m1", "cat /root/mark", 10)?;
    s.ok("stop m1")?;
    s.ok("wait m1 --state=off --timeout=180")?;
    // the root of the history is the pristine filesystem
    let hist = s.ok("history m1")?;
    let root_cow = hist.json["rows"][0]["fields"]["File name"]
        .as_str()
        .unwrap_or("")
        .to_string();
    s.ok(&format!("history-start {root_cow}"))?;
    s.ok("wait m1 --state=on --timeout=120")?;
    boot(&s, &[], &["m1"])?;
    let (st, _) = exec(&s, "m1", "test -e /root/mark", 10)?;
    ensure!(
        kept.contains("marionnet-mark"),
        "the file did not survive a restart: {kept}"
    );
    ensure!(st != 0, "the file exists in the pristine state");
    ctx.golden(
        "verdicts",
        &json!({"kept_in_continuation": true, "absent_from_root_state": true}),
    )?;
    Ok(())
}

// L3-16 — journals: console recording and the exam mode.
fn l3_16(ctx: &mut Ctx) -> R {
    let mut o = LaunchOpts::default();
    o.extra_args = vec!["--exam".into()];
    let s = l3_session_with(ctx, o)?;
    let st = s.ok("status")?;
    ensure!(
        st.json["exam"] == true,
        "exam mode not reported: {}",
        st.raw
    );
    new_project(&s, "exam.mar")?;
    play(&s, &format!("add machine m1 {WHEEZY}"))?;
    boot(&s, &["m1"], &["m1"])?;
    exec(&s, "m1", "echo journal-probe", 10)?;
    let console = s.ok("log m1 console")?;
    let execlog = s.ok("log m1 exec")?;
    let boot_log = s.ok("log m1 boot")?;
    let c = console.raw.to_lowercase();
    ensure!(
        c.contains("linux version")
            || c.contains("checking")
            // a container has no kernel of its own to announce itself
            || (ctx.env.containers.is_some() && c.contains("marionnet-relay")),
        "console journal empty: {}",
        &console.raw[..console.raw.len().min(300)]
    );
    ensure!(
        execlog.raw.contains("journal-probe"),
        "exec journal does not record the command"
    );
    ensure!(boot_log.ok(), "no boot journal: {}", boot_log.raw);
    let quit = s.ctl("quit")?;
    ensure!(
        !quit.ok(),
        "quit must be refused in exam mode: {}",
        quit.raw
    );
    ctx.golden("verdicts", &json!({"exam": true, "console_recorded": true, "exec_journal": true, "boot_journal": true, "quit_refused": true}))?;
    // The exam archive: a graceful stop imports what the session left behind into the
    // documents of the project (`import_exam_documents`). The comment carries a date and the
    // file a random number: both are checked by shape, the rest is compared as is.
    s.ok("stop m1")?;
    let w = s.ctl("wait m1 --state=off --timeout=120")?;
    ensure!(w.ok(), "m1 did not stop: {}", w.raw);
    let docs = s.ok("documents")?;
    let mut rows: Vec<Value> = vec![];
    let file_shape = regex::Regex::new(r"^document-[0-9]+(\.[a-z0-9.]+)?$").unwrap();
    let date_shape =
        regex::Regex::new(r"^created on [0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2}$")
            .unwrap();
    for r in docs.json["rows"].as_array().cloned().unwrap_or_default() {
        let f = &r["fields"];
        let file = f["FileName"].as_str().unwrap_or("");
        let comment = f["Comment"].as_str().unwrap_or("");
        ensure!(
            file_shape.is_match(file),
            "unexpected document file name {file:?}"
        );
        ensure!(
            date_shape.is_match(comment),
            "unexpected document comment {comment:?}"
        );
        rows.push(json!({
            "Title": f["Title"], "Author": f["Author"], "Type": f["Type"],
            "Format": f["Format"], "Icon": f["Icon"],
            "extension": file.split_once('.').map(|(_, e)| e).unwrap_or(""),
        }));
    }
    ensure!(
        rows.iter().any(|r| r["Type"] == "Console"),
        "no console archived at the graceful stop: {}",
        docs.raw
    );
    ctx.golden("exam-documents", &json!(rows))?;
    let q = s.ctl("quit")?;
    ensure!(
        !q.ok(),
        "quit must still be refused with unsaved changes: {}",
        q.raw
    );
    let c = s.ctl("close --save")?;
    ensure!(c.ok(), "close --save refused: {}", c.raw);
    let q = s.ctl("quit")?;
    ensure!(q.ok(), "quit refused after close --save: {}", q.raw);
    Ok(())
}

// L3-17 — robustness: Marionnet killed with SIGKILL takes its whole simulation with it. What the
// original leaves all the same (quirk Q-18), the port does not (divergences.toml).
fn l3_17(ctx: &mut Ctx) -> R {
    let mut s = l3_session(ctx)?;
    new_project(&s, "kill.mar")?;
    play(&s, &format!("add switch s1\nadd machine m1 {WHEEZY}\nadd machine m2 {WHEEZY}\nconnect c1 m1:eth0 s1:port1\nconnect c2 m2:eth0 s1:port2"))?;
    boot(&s, &["s1", "m1", "m2"], &["m1", "m2"])?;
    // What the oracle guarantees (CLAUDE.md of the oracle, trap 6): its DIRECT children die
    // with it (setpriv --pdeathsig KILL); grandchildren (the UML kernel's own processes, its
    // xterm consoles and port-helpers) are left to `marionnet-cleanup'.
    let direct: Vec<(u32, String)> = s
        .session_processes()
        .into_iter()
        .filter(|(p, _)| ppid(*p) == Some(s.pid))
        .collect();
    let kinds = |l: &[(u32, String)], k: &str| l.iter().filter(|(_, c)| c.contains(k)).count();
    let containers = ctx.env.containers.is_some();
    let kernel = if containers {
        "marionnet-container"
    } else {
        "linux-6.12"
    };
    ensure!(
        kinds(&direct, "vde_switch") >= 1 && kinds(&direct, kernel) == 2,
        "unexpected direct children: {direct:?}"
    );
    // Podman's monitor of a container has its name on the command line, not our marker
    let machines = || -> usize {
        direct
            .iter()
            .filter(|(_, c)| c.contains(kernel))
            .map(|(p, _)| sh(&format!("pgrep -fc '[m]arionnet-m[12]-{p}' || true")))
            .filter_map(|n| n.ok()?.trim().parse::<usize>().ok())
            .sum()
    };
    ensure!(
        !containers || machines() >= 2,
        "the containers of m1 and m2 are not found"
    );
    s.kill_session_process();
    let clean = wait_until(Duration::from_secs(30), || {
        direct.iter().all(|(p, _)| !crate::session::pid_alive(*p))
    });
    let left: Vec<String> = direct
        .iter()
        .filter(|(p, _)| crate::session::pid_alive(*p))
        .map(|(p, c)| format!("{p} {}", &c[..c.len().min(80)]))
        .collect();
    ensure!(
        clean,
        "direct children survived the death of Marionnet: {left:?}"
    );
    let grandchildren = || s.session_processes().len() + if containers { machines() } else { 0 };
    if !matches!(ctx.backend, Backend::Oracle) {
        // each machine has a guardian, which removes it
        ensure!(
            wait_until(Duration::from_secs(30), || grandchildren() == 0),
            "of the machines are left: {:?}",
            s.session_processes()
        );
    }
    let left = grandchildren();
    ctx.note(format!("{left} grandchildren left"));
    ctx.golden("verdicts", &json!({"direct_children_died": true}))?;
    ctx.golden(
        "grandchildren",
        &json!({"left_to_marionnet_cleanup": left > 0}),
    )
}

// L3-18 — the x86_64 trixie image, the one of a new machine, boots and talks: a pair with IPv4,
// another with IPv6 only (needs a host without AMX).
fn l3_18(ctx: &mut Ctx) -> R {
    if ctx.env.containers.is_some() && !kernel_has_ipv6() {
        return skip(NO_IPV6);
    }
    let s = l3_session(ctx)?;
    new_project(&s, "trixie.mar")?;
    play(
        &s,
        "add machine m1\nadd machine m2\nconnect c1 m1:eth0 m2:eth0 --crossover\n\
         ifconfig-set m1 eth0 ipv4-address 10.0.0.1/24\nifconfig-set m2 eth0 ipv4-address 10.0.0.2/24\n\
         add machine m3\nadd machine m4\nconnect c2 m3:eth0 m4:eth0 --crossover\n\
         ifconfig-set m3 eth0 ipv6-address 2001:db8:1::3/64\nifconfig-set m4 eth0 ipv6-address 2001:db8:1::4/64\n\
         ifconfig-set m3 eth0 ipv6-gateway 2001:db8:1::4",
    )?;
    boot(&s, &["m1", "m2", "m3", "m4"], &["m1", "m2", "m3", "m4"])?;
    ensure!(
        reachable(&s, "m1", "10.0.0.2")?,
        "trixie guests cannot talk"
    );
    let v6only = ipv6_alone(&s, "m3", "2001:db8:1::4")?;
    ctx.golden(
        "verdicts",
        &json!({"trixie_pair_reachable": true, "ipv6_only": v6only}),
    )
}

// L3-19 — what a machine writes until the end is in the saved project: closing it waits for a
// machine that is shutting down, and shuts down one that is on.
fn l3_19(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    let p = new_project(&s, "late.mar")?;
    play(&s, &format!("add machine m1 {WHEEZY}"))?;
    boot(&s, &["m1"], &["m1"])?;
    for (work, stopped) in [("one", true), ("two", false)] {
        // a program that writes all the time (and says on this side how far it is), then, told
        // to quit, writes the rest, as a database does
        let writes = format!(
            "trap 'echo the rest >> /root/{work}; exit' TERM; n=0; while :; do n=$((n+1)); \
             echo $n >> /root/{work}; echo $n > /mnt/hostfs/{work}; sleep 0.1; done"
        );
        exec(&s, "m1", &format!("({writes}) > /dev/null 2>&1 &"), 20)?;
        let said = format!(
            "find '{}' -path '*/hostfs/m1/{work}' -exec cat {{}} +",
            s.dir.join("tmp").display()
        );
        let mut reached = 0;
        let mut look = || {
            let now = sh(&said).ok().and_then(|n| n.trim().parse().ok());
            reached = now.unwrap_or(0).max(reached);
            reached
        };
        ensure!(
            wait_until(Duration::from_secs(60), || look() >= 30),
            "m1 does not write"
        );
        if stopped {
            s.ok("stop m1")?;
            // under way, and not over: a container takes some tenths of a second, a guest of
            // User-Mode Linux some seconds
            std::thread::sleep(Duration::from_millis(100));
        }
        look();
        s.ok("close --save")?;
        s.ok(&format!("open {}", p.display()))?;
        boot(&s, &["m1"], &["m1"])?;
        let (_, all) = exec(&s, "m1", &format!("cat /root/{work}"), 30)?;
        let lines: Vec<&str> = all.lines().collect();
        ensure!(
            lines.last() == Some(&"the rest") && lines.len() > reached,
            "m1 had written {reached} lines when it was closed, and the project holds {}, to \
             `{}`",
            lines.len(),
            lines.last().unwrap_or(&"")
        );
    }
    ctx.golden(
        "verdicts",
        &json!({"stopped_just_before": "kept", "still_on": "kept"}),
    )?;
    Ok(())
}

/// Two machines with IPv6 only at the ends of a row of routers, whose routes come from
/// `protocol` (with one router none is needed).
fn ipv6_across(ctx: &Ctx, routers: usize, protocol: &str) -> Result<Value, Fault> {
    let s = l3_session(ctx)?;
    new_project(&s, "rt6.mar")?;
    let mut lab = format!("add machine m1 {GUIGNOL}\nadd machine m2 {GUIGNOL}\n");
    let last = routers + 1;
    for i in 1..=routers {
        let (left, right) = (if i == 1 { 1 } else { 2 }, 1);
        lab.push_str(&format!(
            "add router r{i}\n\
             ifconfig-set r{i} port1 ipv6-address 2001:db8:{i}::{left}/64\n\
             ifconfig-set r{i} port2 ipv6-address 2001:db8:{}::{right}/64\n",
            i + 1
        ));
        if i > 1 {
            lab.push_str(&format!(
                "connect c{i} r{}:port2 r{i}:port1 --crossover\n",
                i - 1
            ));
        }
    }
    lab.push_str(&format!(
        "connect left m1:eth0 r1:port1 --crossover\nconnect right r{routers}:port2 m2:eth0 --crossover\n\
         ifconfig-set m1 eth0 ipv6-address 2001:db8:1::11/64\nifconfig-set m1 eth0 ipv6-gateway 2001:db8:1::1\n\
         ifconfig-set m2 eth0 ipv6-address 2001:db8:{last}::22/64\nifconfig-set m2 eth0 ipv6-gateway 2001:db8:{last}::1"
    ));
    play(&s, &lab)?;
    let names: Vec<String> = (1..=routers).map(|i| format!("r{i}")).collect();
    for (i, r) in names.iter().enumerate() {
        let conf = match protocol {
            "ripng" => {
                "hostname ripngd\npassword zebra\nrouter ripng\n network eth1\n network eth2\n \
                        redistribute connected\n"
                    .to_string()
            }
            "ospf6" => format!(
                "hostname ospf6d\npassword zebra\n\
                 interface eth1\n ipv6 ospf6 hello-interval 2\n ipv6 ospf6 dead-interval 8\n\
                 interface eth2\n ipv6 ospf6 hello-interval 2\n ipv6 ospf6 dead-interval 8\n\
                 router ospf6\n router-id 0.0.0.{}\n redistribute connected\n \
                 interface eth1 area 0.0.0.0\n interface eth2 area 0.0.0.0\n",
                i + 1
            ),
            _ => continue,
        };
        let file = write_work(&s, &format!("{protocol}-{r}.conf"), &conf)?;
        s.ok(&format!(
            "rc-set {r} --from={file} --field=quagga_{protocol} --enable --select"
        ))?;
    }
    let mut all = vec!["m1", "m2"];
    all.extend(names.iter().map(String::as_str));
    boot(&s, &all, &all)?;
    let there = format!("2001:db8:{last}::22");
    let crossed = ping6(&s, "m1", &there, 30)?;
    let (_, routes) = exec(&s, "r1", "ip -6 route show", 10)?;
    ensure!(
        crossed.is_some(),
        "m1 cannot reach {there} ({protocol}, {routers} routers); the routes of r1:\n{routes}"
    );
    Ok(json!({
        "end_to_end": true,
        "routers_crossed": crossed,
        "r1_has_the_last_network": routes.contains(&format!("2001:db8:{last}::/64"))
    }))
}

// L3-20 — IPv6 beyond one network, on machines that have nothing else: across a router, then
// across three that learn their routes with RIPng, and with OSPFv3.
fn l3_20(ctx: &mut Ctx) -> R {
    if ctx.env.containers.is_some() && !kernel_has_ipv6() {
        return skip(NO_IPV6);
    }
    let verdicts = json!({
        "one_router": ipv6_across(ctx, 1, "static")?,
        "ripng": ipv6_across(ctx, 3, "ripng")?,
        "ospf6": ipv6_across(ctx, 3, "ospf6")?,
    });
    ctx.golden("verdicts", &verdicts)
}

/// The network of a computer (`home`) and an Internet for it (`internet`), in two namespaces
/// connected by a cable: both with IPv4 and IPv6.
struct Uplink {
    home: String,
    internet: String,
}

impl Uplink {
    const SERVER4: &'static str = "203.0.113.1";
    const SERVER6: &'static str = "2001:db8:200::1";

    fn new() -> Result<Uplink, Fault> {
        let n = rand_u32() % 10000;
        let u = Uplink {
            home: format!("mrnhome{n}"),
            internet: format!("mrninet{n}"),
        };
        let (h, i) = (&u.home, &u.internet);
        sh(&format!(
            "set -e; ip netns add {h}; ip netns add {i}\n\
             ip -n {h} link set lo up; ip -n {i} link set lo up\n\
             ip -n {h} link add up0 type veth peer name up0 netns {i}\n\
             ip -n {h} link set up0 up; ip -n {i} link set up0 up\n\
             ip -n {h} addr add 198.51.100.2/24 dev up0; ip -n {i} addr add 198.51.100.1/24 dev up0\n\
             ip -n {h} addr add 2001:db8:100::2/64 dev up0 nodad\n\
             ip -n {i} addr add 2001:db8:100::1/64 dev up0 nodad\n\
             ip -n {h} route add default via 198.51.100.1\n\
             ip -n {h} -6 route add default via 2001:db8:100::1\n\
             ip -n {i} addr add {}/32 dev lo; ip -n {i} addr add {}/128 dev lo nodad",
            Uplink::SERVER4,
            Uplink::SERVER6
        ))?;
        Ok(u)
    }

    /// Run a command on the computer.
    fn at_home(&self, cmd: &str) -> Result<String, Fault> {
        sh(&format!("ip netns exec {} bash -c '{cmd}'", self.home))
    }

    /// What the bridge with IPv6 changes on the computer, and must put back.
    fn forwarding(&self) -> Result<String, Fault> {
        let all = "/proc/sys/net/ipv6/conf/all";
        self.at_home(&format!("cat {all}/forwarding {all}/accept_ra"))
    }
}

impl Drop for Uplink {
    fn drop(&mut self) {
        for ns in [&self.home, &self.internet] {
            let _ = sh(&format!("ip netns del {ns}"));
        }
    }
}

// L3-21 — NAT bridge with IPv6: the guest gives itself an address of the announced network and
// goes out, by IPv4 and by IPv6, through the translations. The Internet is ours: a runner of the
// CI has no IPv6 of its own, and nothing is asked of the network of this computer.
fn l3_21(ctx: &mut Ctx) -> R {
    out_by_ipv6(ctx, WHEEZY)
}

// L3-22 — the same with the image of a new machine, trixie (needs a host without AMX). The user
// asks for the lease there too: its systemd-networkd has orders to, but waits for ever for udev,
// which the image does not have.
fn l3_22(ctx: &mut Ctx) -> R {
    out_by_ipv6(ctx, "")
}

/// A guest of the distribution `image` behind a NAT bridge with IPv6.
fn out_by_ipv6(ctx: &mut Ctx, image: &str) -> R {
    if !kernel_has_ipv6() {
        return skip(NO_IPV6);
    }
    let u = Uplink::new()?;
    let before = u.forwarding()?;
    let s = l3_session_with(
        ctx,
        LaunchOpts {
            netns: Some(u.home.clone()),
            ..LaunchOpts::default()
        },
    )?;
    new_project(&s, "nat6.mar")?;
    play(&s, &format!(
        "add nat_bridge nb1\nset nb1 network_address 192.168.214.0\nset nb1 ipv6_address fd00:192:168:214::1/64\n\
         set nb1 ipv6_enabled true\nset nb1 radvd_enabled true\n\
         add machine m1 {image}\nconnect c1 m1:eth0 nb1:port1"
    ))?;
    // each step of the gate is a `sudo` of its own: long, on a slow computer
    s.ok("start nb1")?;
    wait_on(&s, "nb1", Duration::from_secs(600))?;
    let while_on = u.forwarding()?;
    boot(&s, &["m1"], &["m1"])?;
    // the lease puts the interface up; the rest is the kernel's own work
    exec(&s, "m1", "sh -c 'dhclient -1 eth0 >/dev/null 2>&1'", 60)?;
    let (mut addr, mut route) = (String::new(), String::new());
    let numbered = wait_until(Duration::from_secs(40), || {
        let ask = |cmd: &str| exec(&s, "m1", cmd, 10).map(|(_, out)| out);
        addr = ask("ip -6 -o addr show dev eth0 scope global").unwrap_or_default();
        route = ask("ip -6 route show").unwrap_or_default();
        addr.contains("fd00:192:168:214:") && route.contains("default via fe80::")
    });
    ensure!(
        numbered,
        "the guest did not number itself:\n{addr}\n{route}\n{}\n{}",
        told(&s),
        u.at_home("ip -br addr; ip -6 route; pgrep -a dnsmasq")?
    );
    let bridge = ping6(&s, "m1", "fd00:192:168:214::1", 5)?.is_some();
    let internet6 = ping6(&s, "m1", Uplink::SERVER6, 5)?.is_some();
    let internet4 = reachable(&s, "m1", Uplink::SERVER4)?;
    ensure!(
        bridge && internet6 && internet4,
        "bridge={bridge} internet by IPv6={internet6} by IPv4={internet4}\n{}",
        u.at_home("ip6tables-save; iptables-save; ip -br addr; ip -6 route")?
    );
    play(&s, "stop m1\nstop nb1")?;
    s.ctl("wait-all --state=off --timeout=600")?;
    std::thread::sleep(Duration::from_secs(2));
    let left = u.at_home(
        "iptables-save | grep marionnet; ip6tables-save | grep marionnet; ip -o link | grep mnbr; \
         pgrep -fa \"[d]nsmasq.*192.168.214\"; ls /run/marionnet-natbridge/ipv6.state 2>/dev/null; true",
    )?;
    let after = u.forwarding()?;
    ensure!(
        left.trim().is_empty() && after == before,
        "left behind:\n{left}\nforwarding and accept_ra: before {before:?}, while on {while_on:?}, after {after:?}"
    );
    ctx.golden(
        "verdicts",
        &json!({
            "address_from_the_announced_network": numbered,
            "bridge_reachable": bridge,
            "internet_by_ipv6": internet6,
            "internet_by_ipv4": internet4,
            "forwarding_and_accept_ra_while_on": while_on.split_whitespace().collect::<Vec<_>>(),
            "no_leftovers": true
        }),
    )
}

// L3-23 — an IPv6 address that a guest does not take is the affair of its card alone: the others
// have their addresses, the gateway too. On each card a text that the tables take (L1-25): a
// "::" forgotten, no length, a group, the machine itself, and an address on too small an MTU.
fn l3_23(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    new_project(&s, "halves.mar")?;
    play(&s, &format!(
        "add machine m1 {WHEEZY} --ports=6\nadd machine m2 {WHEEZY}\nconnect c1 m1:eth5 m2:eth0 --crossover\n\
         ifconfig-set m1 eth0 ipv6-address 2001:db8:1:10/64\nifconfig-set m1 eth0 ipv6-gateway 2001:db8:1:1\n\
         ifconfig-set m1 eth1 ipv6-address 2001:db8:2::10\nifconfig-set m1 eth2 ipv6-address ff02::1/64\n\
         ifconfig-set m1 eth3 ipv6-address ::1/64\n\
         ifconfig-set m1 eth4 ipv6-address 2001:db8:4::10/64\nifconfig-set m1 eth4 mtu 1000\n\
         ifconfig-set m1 eth5 ipv6-address 2001:db8:5::10/64\nifconfig-set m1 eth5 ipv6-gateway 2001:db8:5::20\n\
         ifconfig-set m1 eth5 ipv4-gateway 10.0.5.20\n\
         ifconfig-set m2 eth0 ipv4-address 10.0.5.20/24\nifconfig-set m2 eth0 ipv6-address 2001:db8:5::20/64"
    ))?;
    for i in 0..6 {
        s.ok(&format!(
            "ifconfig-set m1 eth{i} ipv4-address 10.0.{i}.10/24"
        ))?;
    }
    boot(&s, &["m1", "m2"], &["m1", "m2"])?;
    let addresses = |family: &str| -> Result<Value, Fault> {
        let mut of = serde_json::Map::new();
        for i in 0..6 {
            let ask = format!("ip {family} -o addr show dev eth{i} scope global");
            let (_, out) = exec(&s, "m1", &ask, 10)?;
            let mut words = out.split_whitespace();
            let mut all = vec![];
            while words.any(|w| w.starts_with("inet")) {
                all.extend(words.next());
            }
            of.insert(format!("eth{i}"), json!(all));
        }
        Ok(Value::Object(of))
    };
    let (_, link) = exec(&s, "m1", "ip link show dev eth4", 10)?;
    let (_, route) = exec(&s, "m1", "ip route show", 10)?;
    ctx.golden(
        "ipv4",
        &json!({
            "addresses": addresses("-4")?,
            "gateway": route.contains("default via 10.0.5.20"),
            "small_mtu": link.contains("mtu 1000"),
            "ping": reachable(&s, "m1", "10.0.5.20")?
        }),
    )?;
    if ctx.env.containers.is_some() && !kernel_has_ipv6() {
        return skip(NO_IPV6);
    }
    let (_, route) = exec(&s, "m1", "ip -6 route show", 10)?;
    ctx.golden(
        "ipv6",
        &json!({
            "addresses": addresses("-6")?,
            "gateway": route.contains("default via 2001:db8:5::20"),
            "ping": ping6(&s, "m1", "2001:db8:5::20", 5)?.is_some()
        }),
    )
}

// L3-24 — Marionnet dies with a guest on: the project that `recover` makes has what was on the
// guest's disk, and nothing of the guest goes on. (No reference in the original: its own
// program for this makes a project with the network of the last save.)
fn l3_24(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) {
        return Ok(());
    }
    let mut dead = l3_session(ctx)?;
    new_project(&dead, "dead.mar")?;
    play(&dead, &format!("add machine m1 {WHEEZY}"))?;
    boot(&dead, &["m1"], &["m1"])?;
    let (status, out) = exec(&dead, "m1", "echo done > /root/work; sync", 60)?;
    ensure!(status == 0, "writing on the disk: {out}");
    play(&dead, "add switch late")?;
    std::thread::sleep(Duration::from_secs(4));
    dead.kill_session_process();

    let s = next_session(ctx, &dead, LaunchOpts::default())?;
    told_of_work(&s, "dead")?;
    let ended = || dead.session_processes().is_empty();
    ensure!(
        wait_until(Duration::from_secs(60), ended),
        "these go on: {:?}",
        dead.session_processes()
    );
    let file = recover(&s, &dead, "dead")?;
    s.ok(&format!("open {}", file.display()))?;
    ensure!(
        component_names(&s)? == ["m1", "late"],
        "{:?}",
        component_names(&s)?
    );
    boot(&s, &["m1"], &["m1"])?;
    let (status, out) = exec(&s, "m1", "cat /root/work", 60)?;
    ensure!(status == 0 && out.trim() == "done", "on its disk: {out}");
    Ok(())
}

// L3-25 — a graphical program of a guest is on the user's screen, as long as it goes on.
fn l3_25(ctx: &mut Ctx) -> R {
    on_the_screen(ctx, WHEEZY)
}

// L3-26 — the same with the image of a new machine, trixie (needs a host without AMX).
fn l3_26(ctx: &mut Ctx) -> R {
    on_the_screen(ctx, "")
}

/// Two guests of this image, each with a clock on the screen of the session.
fn on_the_screen(ctx: &mut Ctx, image: &str) -> R {
    if ctx.env.containers.is_some() {
        ctx.note("a container has no way to the screen");
        return Ok(());
    }
    let original = matches!(ctx.backend, Backend::Oracle);
    if original && !kernel_has_ipv6() {
        return skip("without IPv6 the original gives its guests no way to the screen");
    }
    let s = l3_session(ctx)?;
    let shown = |right: &[&str], after: &str| clocks_shown(&s, right, after);
    shown(&[], "nothing begun")?;
    new_project(&s, "screen.mar")?;
    play(
        &s,
        &format!("add machine m1 {image}\nadd machine m2 {image}"),
    )?;
    boot(&s, &["m1", "m2"], &["m1", "m2"])?;
    for m in ["m1", "m2"] {
        begin_a_clock(&s, m)?;
    }
    shown(&["clock-m1", "clock-m2"], "two programs begun")?;
    exec(&s, "m1", "pkill xclock", 60)?;
    shown(&["clock-m2"], "the one of m1 ended")?;
    // (the original's relay does not know that the guest is no more)
    if !original {
        s.ok("poweroff m2")?;
        shown(&[], "m2 gone at once")?;
    }
    Ok(())
}

fn begin_a_clock(s: &Session, m: &str) -> R {
    let clock = format!("DISPLAY=:0 setsid xclock -title clock-{m} > /dev/null 2>&1 &");
    exec(s, m, &clock, 60).map(|_| ())
}

/// On the screen of the session there are these clocks of `m1` and `m2`, within a minute.
fn clocks_shown(s: &Session, right: &[&str], after: &str) -> R {
    // (it fails when a window that it has seen goes away before it has asked about it)
    let windows = || sh(&format!("xwininfo -display {} -root -tree", s.display));
    let as_they_should = || {
        windows().is_ok_and(|windows| {
            let shown = |c: &&str| windows.contains(&format!("\"{c}\":"));
            let clocks: Vec<&str> = ["clock-m1", "clock-m2"].into_iter().filter(shown).collect();
            clocks == right
        })
    };
    ensure!(
        wait_until(Duration::from_secs(60), as_they_should),
        "{after}, on the screen: {}",
        windows()?
    );
    Ok(())
}

// L3-27 — two sessions of the same user, each on a screen of its own: the program of a guest is
// on the one of its session. The image knows one port alone, and one of the two has it. (Of the
// original the second one has no address left for its guest.)
fn l3_27(ctx: &mut Ctx) -> R {
    if matches!(ctx.backend, Backend::Oracle) || ctx.env.containers.is_some() {
        return Ok(());
    }
    let (one, other) = (l3_session(ctx)?, l3_session(ctx)?);
    let both = [(&one, "m1"), (&other, "m2")];
    for (s, m) in both {
        new_project(s, "screen.mar")?;
        play(s, &format!("add machine {m} {WHEEZY}"))?;
        boot(s, &[m], &[m])?;
    }
    for (s, m) in both {
        begin_a_clock(s, m)?;
    }
    for (s, m) in both {
        clocks_shown(s, &[&format!("clock-{m}")], "a program begun in each")?;
    }
    // the first one ends: the other one takes its port
    exec(&other, "m2", "pkill xclock", 60)?;
    one.ok("quit --no-save")?;
    let ended = || !one.is_alive();
    ensure!(wait_until(Duration::from_secs(120), ended), "not ended");
    let port = || sh("ss -Hltn sport = :6000").is_ok_and(|p| p.contains("172.23.0.254"));
    ensure!(wait_until(Duration::from_secs(10), port), "nobody listens");
    clocks_shown(&other, &[], "the clock of m2 ended")?;
    begin_a_clock(&other, "m2")?;
    clocks_shown(&other, &["clock-m2"], "begun again, alone")
}

const IMG: &[Need] = &[Need::Images, Need::I386, Need::NetAdmin];

pub static CASES: &[Case] = &[
    Case {
        id: "L3-01",
        level: Level::L3,
        title: "two machines: crossover reachable, straight (incorrect) cable never starts",
        needs: IMG,
        timeout: Duration::from_secs(600),
        run: l3_01,
    },
    Case {
        id: "L3-02",
        level: Level::L3,
        title: "hub vs switch: third-party visibility, MAC learning",
        needs: IMG,
        timeout: Duration::from_secs(900),
        run: l3_02,
    },
    Case {
        id: "L3-03",
        level: Level::L3,
        title: "VLANs configured by the switch rc file",
        needs: IMG,
        timeout: Duration::from_secs(600),
        run: l3_03,
    },
    Case {
        id: "L3-04",
        level: Level::L3,
        title: "switch loop with fast STP: no storm, a blocked port",
        needs: IMG,
        timeout: Duration::from_secs(600),
        run: l3_04,
    },
    Case {
        id: "L3-05",
        level: Level::L3,
        title: "routing: three Quagga RIP routers end to end",
        needs: IMG,
        timeout: Duration::from_secs(900),
        run: l3_05,
    },
    Case {
        id: "L3-06",
        level: Level::L3,
        title: "lab session-7 (netfilter SNAT) of the oracle",
        needs: IMG,
        timeout: Duration::from_secs(900),
        run: l3_06,
    },
    Case {
        id: "L3-07",
        level: Level::L3,
        title: "cable defects: loss, delay, duplication measured by ping",
        needs: IMG,
        timeout: Duration::from_secs(900),
        run: l3_07,
    },
    Case {
        id: "L3-08",
        level: Level::L3,
        title: "cloud: defects on the crossing traffic",
        needs: IMG,
        timeout: Duration::from_secs(600),
        run: l3_08,
    },
    Case {
        id: "L3-09",
        level: Level::L3,
        title: "world gateway (slirpvde): DHCP lease, gateway",
        needs: IMG,
        timeout: Duration::from_secs(600),
        run: l3_09,
    },
    Case {
        id: "L3-10",
        level: Level::L3,
        title: "NAT bridge: DHCP lease in range, host side, no leftovers",
        needs: IMG,
        timeout: Duration::from_secs(600),
        run: l3_10,
    },
    Case {
        id: "L3-11",
        level: Level::L3,
        title: "LAN bridge on a test bridge (host NIC untouched)",
        needs: IMG,
        timeout: Duration::from_secs(600),
        run: l3_11,
    },
    Case {
        id: "L3-12",
        level: Level::L3,
        title: "IPv6 address/gateway, MTU and MAC from ifconfig-set",
        needs: IMG,
        timeout: Duration::from_secs(600),
        run: l3_12,
    },
    Case {
        id: "L3-13",
        level: Level::L3,
        title: "hot cabling: plug and unplug while running",
        needs: IMG,
        timeout: Duration::from_secs(600),
        run: l3_13,
    },
    Case {
        id: "L3-14",
        level: Level::L3,
        title: "suspend/resume of a cable and of a machine",
        needs: IMG,
        timeout: Duration::from_secs(600),
        run: l3_14,
    },
    Case {
        id: "L3-15",
        level: Level::L3,
        title: "history: a file lives in its state only",
        needs: IMG,
        timeout: Duration::from_secs(900),
        run: l3_15,
    },
    Case {
        id: "L3-16",
        level: Level::L3,
        title: "exam mode and journals (console, exec, boot)",
        needs: IMG,
        timeout: Duration::from_secs(600),
        run: l3_16,
    },
    Case {
        id: "L3-17",
        level: Level::L3,
        title: "robustness: SIGKILL of Marionnet leaves no simulation behind",
        needs: IMG,
        timeout: Duration::from_secs(600),
        run: l3_17,
    },
    Case {
        id: "L3-18",
        level: Level::L3,
        title: "x86_64 trixie image boots and talks, by IPv4 and by IPv6",
        needs: &[Need::Images, Need::NetAdmin, Need::Uml64],
        timeout: Duration::from_secs(600),
        run: l3_18,
    },
    Case {
        id: "L3-19",
        level: Level::L3,
        title: "what a machine writes until the end is in the saved project",
        needs: IMG,
        timeout: Duration::from_secs(900),
        run: l3_19,
    },
    Case {
        id: "L3-20",
        level: Level::L3,
        title: "IPv6 only, across routers: static, RIPng, OSPFv3",
        needs: IMG,
        timeout: Duration::from_secs(1500),
        run: l3_20,
    },
    Case {
        id: "L3-21",
        level: Level::L3,
        title: "NAT bridge with IPv6: autoconfiguration, way out, no leftovers",
        needs: IMG,
        timeout: Duration::from_secs(1800),
        run: l3_21,
    },
    Case {
        id: "L3-22",
        level: Level::L3,
        title: "NAT bridge with IPv6: the same with the image of a new machine",
        needs: &[Need::Images, Need::NetAdmin, Need::Uml64],
        timeout: Duration::from_secs(1800),
        run: l3_22,
    },
    Case {
        id: "L3-23",
        level: Level::L3,
        title: "an IPv6 address that a guest does not take: the other cards have theirs",
        needs: IMG,
        timeout: Duration::from_secs(900),
        run: l3_23,
    },
    Case {
        id: "L3-24",
        level: Level::L3,
        title: "a session that dies with a guest on: its disk is in what is recovered",
        needs: IMG,
        timeout: Duration::from_secs(900),
        run: l3_24,
    },
    Case {
        id: "L3-25",
        level: Level::L3,
        title: "a graphical program of a guest is on the user's screen",
        needs: IMG,
        timeout: Duration::from_secs(900),
        run: l3_25,
    },
    Case {
        id: "L3-26",
        level: Level::L3,
        title: "a graphical program on the screen: the same with the image of a new machine",
        needs: &[Need::Images, Need::NetAdmin, Need::Uml64],
        timeout: Duration::from_secs(900),
        run: l3_26,
    },
    Case {
        id: "L3-27",
        level: Level::L3,
        title: "two sessions on two screens: the program of a guest is on the one of its session",
        needs: IMG,
        timeout: Duration::from_secs(900),
        run: l3_27,
    },
];

#[allow(dead_code)]
fn _unused(_: Value) {}

#[cfg(test)]
mod tests {
    use super::parse_ping;

    #[test]
    fn parses_iputils_ping() {
        let out = "PING 10.0.0.2 (10.0.0.2) 56(84) bytes of data.\n\n--- 10.0.0.2 ping statistics ---\n\
                   100 packets transmitted, 68 received, +31 duplicates, 32% packet loss, time 19800ms\n\
                   rtt min/avg/max/mdev = 0.921/82.330/199.102/55.230 ms\n";
        let p = parse_ping(out).unwrap();
        assert_eq!((p.sent, p.received, p.duplicates), (100, 68, 31));
        assert!((p.rtt_min - 0.921).abs() < 1e-9 && (p.rtt_avg - 82.33).abs() < 1e-9);
    }

    #[test]
    fn parses_busybox_ping() {
        let out = "--- 10.0.1.4 ping statistics ---\n5 packets transmitted, 0 packets received, 100% packet loss\n";
        let p = parse_ping(out).unwrap();
        assert_eq!((p.sent, p.received), (5, 0));
    }
}
