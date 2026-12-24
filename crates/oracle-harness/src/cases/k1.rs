// Level K1 — Kathará labs read exactly as Kathará reads them.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// The oracle is Kathará itself, live: its own parsers (the `kathara` package pinned in
// kathara.lock, run by kathara/dump_model.py) and marionnet_core::kathara must give the same
// canonical JSON for every lab: devices, interfaces, options, collision domains, boot order,
// warnings, or the same error (Python class, message, line). No golden is stored: the labs of
// Kathara-Labs are GPL-3.0 and stay out of this repository, and comparing live is stricter.
//
// K1-01: the hand-made labs of kathara/edge_cases.py, one per rule and per quirk;
// K1-02: every lab of Kathara-Labs at its pinned commit (MRN_KATHARA_LABS, ci/fetch-kathara.sh);
// K1-03: differential fuzzing, kathara/fuzz_labs.py with a fixed seed (MRN_K1_SEED, default 1)
//        and MRN_K1_COUNT labs (default 2000), half of them mutations of Kathara-Labs.

use crate::suite::{fail, skip, Case, Ctx, Fault, Level, Need, R};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

pub fn tools() -> PathBuf {
    crate::env::harness_dir().join("kathara")
}

/// The Python that has Kathará (MRN_KATHARA_PYTHON).
pub fn kathara_python() -> Option<PathBuf> {
    std::env::var("MRN_KATHARA_PYTHON")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.exists())
}

/// A scratch folder of the case, emptied first.
pub fn scratch(ctx: &Ctx, what: &str) -> Result<PathBuf, Fault> {
    let d = ctx
        .env
        .scratch
        .join(format!("{}-{}-{what}", ctx.case_id, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d)?;
    Ok(d)
}

/// Run a helper script; its stdout lines.
pub fn script(args: &[&str]) -> Result<Vec<String>, Fault> {
    let py = kathara_python().ok_or_else(|| Fault::Skip("no MRN_KATHARA_PYTHON".into()))?;
    let out = Command::new(py).arg("-I").args(args).output()?;
    if !out.status.success() {
        return fail(format!(
            "{} failed: {}",
            args[0],
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(String::from)
        .collect())
}

/// Kathará's canonical model of each lab of a list of `DIR[<TAB>--force-lab]`, in order; with
/// `files`, what it puts in each device's container too.
pub fn kathara_dump(list: &[String], files: bool) -> Result<Vec<Value>, Fault> {
    let py = kathara_python().ok_or_else(|| Fault::Skip("no MRN_KATHARA_PYTHON".into()))?;
    let mut child = Command::new(py)
        .arg("-I")
        .arg(tools().join("dump_model.py"))
        .arg("--batch")
        .args(files.then_some("--files"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let input = list.join("\n") + "\n";
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let out = child.wait_with_output()?;
    let _ = writer.join();
    if !out.status.success() {
        return fail(format!(
            "dump_model.py failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let theirs: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    if theirs.len() != list.len() {
        return fail(format!(
            "Kathará gave {} answers for {} labs",
            theirs.len(),
            list.len()
        ));
    }
    Ok(theirs)
}

/// Compare the two readers on a list of `DIR[<TAB>--force-lab]`.
fn compare(ctx: &mut Ctx, list: &[String]) -> R {
    let theirs = kathara_dump(list, false)?;
    let mut diffs = vec![];
    let mut ok = 0;
    for (line, want) in list.iter().zip(&theirs) {
        let mut parts = line.split('\t');
        let dir = Path::new(parts.next().unwrap());
        let force = parts.any(|f| f == "--force-lab");
        let got = marionnet_core::kathara::canonical(&marionnet_core::kathara::load(dir, force));
        if &got == want {
            ok += usize::from(want["ok"] == Value::Bool(true));
        } else {
            let field = want
                .as_object()
                .and_then(|w| w.keys().find(|k| w.get(*k) != got.get(*k)).cloned())
                .unwrap_or_default();
            diffs.push(format!(
                "{}: `{field}` differs\n   kathara: {}\n   rust:    {}",
                dir.file_name().unwrap_or_default().to_string_lossy(),
                want.get(&field).map(|v| v.to_string()).unwrap_or_default(),
                got.get(&field).map(|v| v.to_string()).unwrap_or_default()
            ));
        }
    }
    ctx.note(format!(
        "{} labs, {ok} valid, {} differ",
        list.len(),
        diffs.len()
    ));
    if !diffs.is_empty() {
        let shown: Vec<&String> = diffs.iter().take(5).collect();
        return fail(format!(
            "{} of {} labs read differently from Kathará:\n{}",
            diffs.len(),
            list.len(),
            shown
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    Ok(())
}

/// The labs of Kathara-Labs: every folder holding a lab.conf.
pub fn corpus() -> Option<Vec<PathBuf>> {
    let root = PathBuf::from(
        std::env::var("MRN_KATHARA_LABS")
            .ok()
            .filter(|s| !s.is_empty())?,
    );
    let mut out = vec![];
    let mut stack = vec![root];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && !e.file_name().to_string_lossy().starts_with('.') {
                stack.push(p);
            } else if e.file_name() == "lab.conf" {
                out.push(d.clone());
            }
        }
    }
    out.sort();
    out.dedup();
    Some(out)
}

fn k1_01(ctx: &mut Ctx) -> R {
    let dir = scratch(ctx, "edge")?;
    let tool = tools().join("edge_cases.py");
    let names = script(&[&tool.display().to_string(), &dir.display().to_string()])?;
    let list: Vec<String> = names
        .iter()
        .map(|l| format!("{}/{l}", dir.display()))
        .collect();
    if list.len() < 100 {
        return fail(format!("only {} edge cases written", list.len()));
    }
    let r = compare(ctx, &list);
    let _ = std::fs::remove_dir_all(&dir);
    r
}

fn k1_02(ctx: &mut Ctx) -> R {
    let Some(labs) = corpus() else {
        return skip("Kathara-Labs not fetched: MRN_KATHARA_LABS (ci/fetch-kathara.sh)");
    };
    if labs.len() < 50 {
        return fail(format!(
            "only {} labs found in MRN_KATHARA_LABS",
            labs.len()
        ));
    }
    let list: Vec<String> = labs.iter().map(|p| p.display().to_string()).collect();
    compare(ctx, &list)
}

fn k1_03(ctx: &mut Ctx) -> R {
    let seed = std::env::var("MRN_K1_SEED").unwrap_or_else(|_| "1".into());
    let count = std::env::var("MRN_K1_COUNT").unwrap_or_else(|_| "2000".into());
    let dir = scratch(ctx, "fuzz")?;
    let tool = tools().join("fuzz_labs.py");
    let mut args = vec![
        tool.display().to_string(),
        dir.display().to_string(),
        seed.clone(),
        count,
    ];
    let corpus = corpus().unwrap_or_default();
    args.extend(corpus.iter().map(|p| p.display().to_string()));
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let list = script(&a)?;
    ctx.note(format!(
        "seed {seed}, {} mutated from Kathara-Labs",
        if corpus.is_empty() { "none" } else { "half" }
    ));
    let r = compare(ctx, &list);
    let _ = std::fs::remove_dir_all(&dir);
    r
}

pub static CASES: &[Case] = &[
    Case {
        id: "K1-01",
        level: Level::K1,
        title: "Kathará lab reader: hand-made edge cases, one per rule and quirk",
        needs: &[Need::KatharaPy],
        timeout: Duration::from_secs(300),
        run: k1_01,
    },
    Case {
        id: "K1-02",
        level: Level::K1,
        title: "Kathará lab reader: every lab of Kathara-Labs",
        needs: &[Need::KatharaPy],
        timeout: Duration::from_secs(300),
        run: k1_02,
    },
    Case {
        id: "K1-03",
        level: Level::K1,
        title: "Kathará lab reader: differential fuzzing (fixed seed)",
        needs: &[Need::KatharaPy],
        timeout: Duration::from_secs(600),
        run: k1_03,
    },
];
