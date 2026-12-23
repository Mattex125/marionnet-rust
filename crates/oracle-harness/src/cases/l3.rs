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
// linux-6.12.95-i386). The x86_64 trixie image is exercised by L3-18, which needs a host
// without AMX (see Need::Uml64). With `--guests container` the same cases are played with
// Kathará's images in their place (Session::for_its_guests), on any processor.

use super::common::*;
use crate::ensure;
use crate::session::{chown_tree, LaunchOpts, Session};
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

/// Run a command in a guest; (exit status, output).
fn exec(s: &Session, vm: &str, cmd: &str, timeout: u32) -> Result<(i64, String), Fault> {
    let r = s.ctl(&format!("exec {vm} {cmd} --timeout={timeout}"))?;
    if !r.ok() {
        return fail(format!("exec {vm} `{cmd}` refused: {}", r.raw));
    }
    Ok((
        r.json["status"].as_i64().unwrap_or(-1),
        r.json["output"].as_str().unwrap_or("").to_string(),
    ))
}

/// Start the given components and wait until every guest among them answers `exec`.
pub(super) fn boot(s: &Session, names: &[&str], guests: &[&str]) -> R {
    for n in names {
        s.ok(&format!("start {n}"))?;
    }
    for n in names {
        let r = s.ctl(&format!("wait {n} --state=on --timeout=120"))?;
        ensure!(r.ok(), "{n} did not start: {}", r.raw);
    }
    let t0 = Instant::now();
    for g in guests {
        loop {
            if let Ok(r) = s.ctl(&format!("exec {g} true --timeout=10")) {
                if r.ok() && r.json["status"] == 0 {
                    break;
                }
            }
            if t0.elapsed() > Duration::from_secs(300) {
                return fail(format!("guest {g} never answered exec (300 s)"));
            }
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

fn ppid(pid: u32) -> Option<u32> {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()?
        .rsplit(')')
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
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
    let p = ping(&s, "m1", "10.0.0.2", 30, "-q")?;
    ensure!(p.received >= 27, "cloud lost packets: {p:?}");
    // 40±80 ms one way (Q-17), clipped at 0: the average lands well above the undelayed RTT.
    ensure!(
        p.rtt_avg >= 25.0 && p.rtt_avg <= 120.0,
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
        s.ctl("notifications").map(|r| r.raw).unwrap_or_default(),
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

// L3-12 — IPv6 address and gateway, MTU and MAC from ifconfig-set. A second pair is given
// IPv6 only: on the wheezy image its interface stays DOWN (quirk Q-19), recorded as a verdict.
fn l3_12(ctx: &mut Ctx) -> R {
    // a container has the kernel of this computer
    if ctx.env.containers.is_some() && !std::path::Path::new("/proc/net/if_inet6").exists() {
        return skip("the kernel of this computer has no IPv6 (ipv6.disable=1)");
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
         ifconfig-set m3 eth0 ipv6-address fc00:2::3/64\nifconfig-set m4 eth0 ipv6-address fc00:2::4/64"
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
    let (_, link3) = exec(&s, "m3", "ip link show dev eth0", 10)?;
    let (_, p6b) = exec(&s, "m3", "ping6 -c 3 -i 0.2 fc00:2::4", 20)?;
    let v6only_up = link3.contains(",UP");
    let v6only_reach = parse_ping(&p6b).map(|p| p.received > 0).unwrap_or(false);
    ctx.golden("verdicts", &json!({
        "dual_stack": {"address": true, "mtu": true, "mac": true, "default_route": true, "ping6": true},
        "ipv6_only": {"interface_up": v6only_up, "ping6": v6only_reach}
    }))?;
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

// L3-17 — robustness: Marionnet killed with SIGKILL takes its whole simulation with it.
fn l3_17(ctx: &mut Ctx) -> R {
    let mut s = l3_session(ctx)?;
    new_project(&s, "kill.mar")?;
    play(&s, &format!("add switch s1\nadd machine m1 {WHEEZY}\nadd machine m2 {WHEEZY}\nconnect c1 m1:eth0 s1:port1\nconnect c2 m2:eth0 s1:port2"))?;
    boot(&s, &["s1", "m1", "m2"], &["m1", "m2"])?;
    // What the oracle guarantees (CLAUDE.md of the oracle, trap 6): its DIRECT children die
    // with it (setpid --pdeathsig KILL); grandchildren (the UML kernel's own processes, its
    // xterm consoles and port-helpers) are left to `marionnet-cleanup'. Quirk Q-18.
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
    if containers {
        // each has a guardian, which removes it
        wait_until(Duration::from_secs(30), || {
            s.session_processes().len() + machines() == 0
        });
    }
    let grandchildren = s.session_processes().len() + if containers { machines() } else { 0 };
    ctx.note(format!(
        "{grandchildren} grandchildren left for marionnet-cleanup"
    ));
    ctx.golden(
        "verdicts",
        &json!({"direct_children_died": true, "grandchildren_left_to_cleanup": grandchildren > 0}),
    )?;
    Ok(())
}

// L3-18 — the x86_64 trixie image boots and talks (needs a host without AMX).
fn l3_18(ctx: &mut Ctx) -> R {
    let s = l3_session(ctx)?;
    new_project(&s, "trixie.mar")?;
    play(&s, "add machine m1\nadd machine m2\nconnect c1 m1:eth0 m2:eth0 --crossover\nifconfig-set m1 eth0 ipv4-address 10.0.0.1/24\nifconfig-set m2 eth0 ipv4-address 10.0.0.2/24")?;
    boot(&s, &["m1", "m2"], &["m1", "m2"])?;
    ensure!(
        reachable(&s, "m1", "10.0.0.2")?,
        "trixie guests cannot talk"
    );
    ctx.golden("verdicts", &json!({"trixie_pair_reachable": true}))?;
    Ok(())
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
        title: "x86_64 trixie image boots and talks",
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
