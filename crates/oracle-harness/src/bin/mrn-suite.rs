// mrn-suite — runs the differential suite against a backend.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
//   mrn-suite record                       oracle plays every case, goldens are (re)written
//   mrn-suite record --backend rust --native   the port records the goldens of the NATIVE
//                                          cases (features the original lacks: contract.rs)
//   mrn-suite check [--backend oracle|rust|gui] compare a backend with the goldens
//   options: --level L1,L2,L3  --filter SUBSTR  --jobs N  --repeat N  --list
//   --guests container             the port's guests are containers, not UML kernels: the same
//                                  cases of the levels L3, K3, K4, the same goldens, and the
//                                  level C, which is about them only
//
// Must run as root (it starts sessions as the unprivileged run user, MRN_RUN_USER=mrn).

use oracle_harness::cases;
use oracle_harness::env::Env;
use oracle_harness::session::Backend;
use oracle_harness::suite::{run, Level, Mode, Result_, RunConfig};
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut mode = Mode::Check;
    let mut backend = Backend::Oracle;
    let mut levels: Vec<Level> = vec![Level::L1, Level::L2, Level::L3];
    let mut filters: Vec<String> = vec![];
    let mut jobs = 4usize;
    let mut repeat = 1usize;
    let mut list = false;
    let mut preflight = true;
    let mut native = false;
    let mut containers = false;
    let mut out_dir = PathBuf::from("results");
    while let Some(a) = args.next() {
        match a.as_str() {
            "record" => mode = Mode::Record,
            "check" => mode = Mode::Check,
            "--backend" => {
                backend =
                    Backend::from_name(&args.next().unwrap_or_default()).unwrap_or_else(|e| die(&e))
            }
            "--level" => {
                levels = args
                    .next()
                    .unwrap_or_default()
                    .split(',')
                    .filter_map(Level::parse)
                    .collect();
            }
            "--filter" => filters.push(args.next().unwrap_or_default()),
            "--jobs" => jobs = args.next().and_then(|s| s.parse().ok()).unwrap_or(4),
            "--repeat" => repeat = args.next().and_then(|s| s.parse().ok()).unwrap_or(1),
            "--out" => out_dir = PathBuf::from(args.next().unwrap_or_default()),
            "--list" => list = true,
            "--no-preflight" => preflight = false,
            "--native" => native = true,
            "--guests" => {
                containers = match args.next().as_deref() {
                    Some("container") => true,
                    Some("uml") => false,
                    _ => die("--guests uml|container"),
                }
            }
            "-h" | "--help" => {
                println!("usage: mrn-suite [record|check] [--backend oracle|rust|gui] [--level L1,L2,L3,K1,K2,K3,K4,C] [--filter S]... [--jobs N] [--repeat N] [--list] [--out DIR] [--no-preflight] [--native] [--guests uml|container]");
                return;
            }
            other => die(&format!("unknown argument `{other}`")),
        }
    }
    // Who may record what (COMPATIBILITY.md): the oracle records every case the original
    // can play; the port records only the native ones, and only when asked to with --native.
    if mode == Mode::Record && backend != Backend::Oracle && !native {
        die("goldens are recorded from the oracle only (the port records native cases with --native)");
    }
    if native && (mode != Mode::Record || backend == Backend::Oracle) {
        die("--native records the native cases from the port: `record --backend rust --native`");
    }
    if containers && (mode == Mode::Record || backend == Backend::Oracle) {
        die("--guests container: the original has no such guests, and records every golden");
    }
    if containers
        && levels
            .iter()
            .any(|l| !matches!(l, Level::L3 | Level::K3 | Level::K4 | Level::C))
    {
        die("--guests container: for the levels with real guests, L3, K3, K4 and C");
    }
    if !containers && levels.contains(&Level::C) {
        die("the level C is about the machines that are containers: --guests container");
    }
    let selected: Vec<_> = cases::all()
        .into_iter()
        .filter(|c| levels.contains(&c.level))
        .filter(|c| {
            filters.is_empty()
                || filters
                    .iter()
                    .any(|f| c.id.contains(f.as_str()) || c.title.contains(f.as_str()))
        })
        .filter(|c| mode != Mode::Record || oracle_harness::contract::is_native(c.id) == native)
        .collect();
    if native && selected.is_empty() {
        die("no native case selected");
    }
    if list {
        for c in &selected {
            println!("{:<8} {:?}  {}", c.id, c.level, c.title);
        }
        return;
    }
    // The host settings a reboot resets, and on which the goldens of L2 and L3 depend
    // (docs/ORACLE.md, findings 4 and 7): refuse to run rather than fail confusingly.
    if preflight
        && selected
            .iter()
            .any(|c| matches!(c.level, Level::L2 | Level::L3 | Level::C))
    {
        let problems = host_problems();
        if !problems.is_empty() {
            die(&format!(
                "the host is not ready for L2/L3 ({}). As root:\n  chmod 0666 /dev/net/tun\n  sysctl -w net.ipv4.ip_forward=1\n(or run oracle/setup-native.sh again; --no-preflight skips this check)",
                problems.join("; ")
            ));
        }
    }
    let env = match containers {
        true => Env::discover().with_containers(),
        false => Env::discover(),
    };
    // Root is refused no folder: the cases about files of somebody else would fail
    if env.run_uid == 0 {
        die(&format!(
            "the sessions run as an ordinary user, and `{}` is not one: `useradd -m mrn`, or name another in MRN_RUN_USER",
            env.run_user
        ));
    }
    let golden_dir = std::env::var("MRN_GOLDEN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| oracle_harness::env::harness_dir().join("golden"));
    let cfg = RunConfig {
        mode,
        backend: backend.clone(),
        jobs,
        golden_dir,
    };
    let mut all: Vec<Vec<Result_>> = vec![];
    for round in 1..=repeat {
        eprintln!(
            "=== round {round}/{repeat}: {} case(s), mode {:?}, backend {}{}",
            selected.len(),
            mode,
            backend.name(),
            if containers {
                ", the guests are containers"
            } else {
                ""
            }
        );
        let printer = |r: &Result_| {
            let first = r.detail.lines().next().unwrap_or("");
            eprintln!(
                "{:<5} {:<7} {:>6.1}s  {}{}",
                r.outcome,
                r.id,
                r.seconds,
                r.title,
                if first.is_empty() {
                    String::new()
                } else {
                    format!("  — {first}")
                }
            );
        };
        let res = run(&env, &cfg, selected.clone(), &printer);
        all.push(res);
    }
    let _ = std::fs::create_dir_all(&out_dir);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let guests = if containers { "-containers" } else { "" };
    let file =
        out_dir.join(format!("{stamp}-{}{guests}-{mode:?}.json", backend.name()).to_lowercase());
    let _ = std::fs::write(&file, serde_json::to_string_pretty(&all).unwrap());
    // Summary
    let mut failed = false;
    for (i, res) in all.iter().enumerate() {
        let count = |o: &str| res.iter().filter(|r| r.outcome == o).count();
        eprintln!(
            "round {}: PASS {}  DIVERGED {}  FAIL {}  SKIP {}",
            i + 1,
            count("PASS"),
            count("DIVERGED"),
            count("FAIL"),
            count("SKIP")
        );
        failed |= count("FAIL") > 0;
    }
    if repeat > 1 {
        let ids: Vec<&str> = all[0].iter().map(|r| r.id.as_str()).collect();
        let flaky: Vec<&str> = ids
            .iter()
            .copied()
            .filter(|id| {
                let outs: std::collections::BTreeSet<&str> = all
                    .iter()
                    .filter_map(|res| res.iter().find(|r| r.id == *id))
                    // a declared divergence is a pass that differs from the original on
                    // purpose: PASS and DIVERGED across rounds are the same verdict
                    .map(|r| {
                        if r.outcome == "DIVERGED" {
                            "PASS"
                        } else {
                            r.outcome.as_str()
                        }
                    })
                    .collect();
                outs.len() > 1
            })
            .collect();
        eprintln!(
            "unstable across rounds: {}",
            if flaky.is_empty() {
                "none".to_string()
            } else {
                flaky.join(", ")
            }
        );
        failed |= !flaky.is_empty();
    }
    for r in all.last().unwrap().iter().filter(|r| r.outcome == "FAIL") {
        eprintln!("\n--- FAIL {} {}\n{}", r.id, r.title, r.detail);
    }
    eprintln!("report: {}", file.display());
    std::process::exit(if failed { 1 } else { 0 });
}

fn die(msg: &str) -> ! {
    eprintln!("mrn-suite: {msg}");
    std::process::exit(2);
}

/// What differs from the host the goldens were recorded on.
fn host_problems() -> Vec<String> {
    use std::os::unix::fs::PermissionsExt;
    let mut v = vec![];
    match std::fs::metadata("/dev/net/tun") {
        Ok(m) if m.permissions().mode() & 0o777 == 0o666 => {}
        Ok(m) => v.push(format!(
            "/dev/net/tun has mode {:o}, not 666",
            m.permissions().mode() & 0o777
        )),
        Err(_) => v.push("/dev/net/tun is missing".into()),
    }
    match std::fs::read_to_string("/proc/sys/net/ipv4/ip_forward") {
        Ok(x) if x.trim() == "1" => {}
        Ok(x) => v.push(format!("net.ipv4.ip_forward is {}, not 1", x.trim())),
        Err(_) => v.push("net.ipv4.ip_forward cannot be read".into()),
    }
    v
}
