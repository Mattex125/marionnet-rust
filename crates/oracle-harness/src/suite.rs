// The suite: cases, their context, goldens, the runner and its report.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// Two modes:
//  - `record`: the ORACLE plays every case and writes its observations as golden files
//    (normalized JSON under crates/oracle-harness/golden/<case>/<name>.json);
//  - `check`: a backend (the oracle itself, to prove stability; the Rust port in Phase 3)
//    plays the same cases and must reproduce the goldens exactly.
// Assertions that do not depend on the oracle's choices (a ping succeeds, a refusal happens)
// are checked in both modes.
//
// Outcomes: PASS, FAIL, SKIP. A SKIP is never silent: it names the missing platform
// capability (same convention as the oracle's driven-sessions/: nothing is dressed up as a
// success).

use crate::env::Env;
use crate::norm::Normalizer;
use crate::session::{Backend, LaunchOpts, Session};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    L1,
    L2,
    L3,
    /// Kathará labs read as Kathará reads them (live comparison with its own parsers).
    K1,
    /// Kathará labs imported as projects, checked against Kathará's model (no guest started).
    K2,
    /// Labs started in Kathará and in the backend, the devices compared (guignol: any host).
    K3,
    /// The same with Debian devices (trixie: hosts without AMX).
    K4,
    /// The machines that are containers, beyond what the levels above compare
    /// (`mrn-suite --guests container` only).
    C,
}

impl Level {
    pub fn parse(s: &str) -> Option<Level> {
        match s.to_ascii_uppercase().as_str() {
            "L1" => Some(Level::L1),
            "L2" => Some(Level::L2),
            "L3" => Some(Level::L3),
            "K1" => Some(Level::K1),
            "K2" => Some(Level::K2),
            "K3" => Some(Level::K3),
            "K4" => Some(Level::K4),
            "C" => Some(Level::C),
            _ => None,
        }
    }
}

/// Platform capabilities a case may need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Real UML kernel + trixie image installed.
    Images,
    /// /dev/net/tun + the privileged gates (eth42 taps, bridges).
    NetAdmin,
    /// 32-bit UML kernel runnable (the 32-bit C library) — the guignol router image.
    I386,
    /// Outbound Internet from the guests.
    Internet,
    /// The published x86_64 UML kernel (linux-6.12.95) can run guests here. It cannot on hosts
    /// whose CPU has AMX (large XSAVE state): its guests panic at init with
    /// "ptrace set fp regs failed, errno = 14" (measured on an
    /// Intel Xeon Sapphire Rapids host).
    Uml64,
    /// The oracle itself is installed: the cases which compare the two implementations
    /// directly (interoperability), whatever the backend under test.
    Oracle,
    /// A Python with Kathará (MRN_KATHARA_PYTHON, ci/fetch-kathara.sh): the K cases' oracle.
    KatharaPy,
    /// A Docker daemon that answers (Kathará runs its labs in it).
    Docker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Record,
    Check,
}

pub enum Fault {
    Fail(String),
    Skip(String),
}

impl<E: std::fmt::Display> From<E> for Fault {
    fn from(e: E) -> Self {
        Fault::Fail(e.to_string())
    }
}

pub type R = Result<(), Fault>;

pub fn fail<T>(msg: impl Into<String>) -> Result<T, Fault> {
    Err(Fault::Fail(msg.into()))
}
pub fn skip<T>(msg: impl Into<String>) -> Result<T, Fault> {
    Err(Fault::Skip(msg.into()))
}

#[macro_export]
macro_rules! ensure {
    ($cond:expr, $($fmt:tt)+) => {
        if !$cond { return Err($crate::suite::Fault::Fail(format!($($fmt)+))); }
    };
}

pub struct Case {
    pub id: &'static str,
    pub level: Level,
    pub title: &'static str,
    pub needs: &'static [Need],
    pub timeout: Duration,
    pub run: fn(&mut Ctx) -> R,
}

pub struct Ctx {
    pub env: Env,
    pub backend: Backend,
    pub mode: Mode,
    pub case_id: &'static str,
    pub golden_dir: PathBuf,
    pub notes: Vec<String>,
    pub goldens_checked: usize,
    /// Declared divergences (contract.rs) that excused a golden mismatch in this run.
    pub diverged: Vec<String>,
}

impl Ctx {
    pub fn launch(&self, opts: &LaunchOpts) -> Result<Session, Fault> {
        Session::launch(&self.env, &self.backend, opts).map_err(Fault::Fail)
    }
    pub fn launch_default(&self) -> Result<Session, Fault> {
        self.launch(&LaunchOpts::default())
    }
    pub fn note(&mut self, s: impl Into<String>) {
        self.notes.push(s.into());
    }

    /// Record (oracle) or compare (any backend) a normalized observation.
    pub fn golden(&mut self, name: &str, value: &Value) -> R {
        let dir = self.golden_dir.join(self.case_id);
        let file = dir.join(format!("{name}.json"));
        let text = serde_json::to_string_pretty(value).unwrap() + "\n";
        match self.mode {
            Mode::Record => {
                std::fs::create_dir_all(&dir)?;
                std::fs::write(&file, text)?;
                if crate::contract::is_native(self.case_id) {
                    // say who recorded it: these goldens are the port's word, not the original's
                    std::fs::write(
                        dir.join("RECORDED_BY"),
                        format!(
                            "the port (backend {}, marionnet-rs {}): a native case, \
                             see crates/oracle-harness/src/contract.rs\n",
                            self.backend.name(),
                            env!("CARGO_PKG_VERSION")
                        ),
                    )?;
                }
                self.goldens_checked += 1;
                Ok(())
            }
            Mode::Check => {
                // where a container behaves better than a UML guest, its own golden
                let own = self
                    .golden_dir
                    .with_file_name("golden-containers")
                    .join(self.case_id)
                    .join(format!("{name}.json"));
                let file = match self.env.containers {
                    Some(_) if own.is_file() => own,
                    _ => file,
                };
                let want = std::fs::read_to_string(&file).map_err(|_| {
                    Fault::Fail(format!(
                        "no golden {} (run `mrn-suite record`)",
                        file.display()
                    ))
                })?;
                self.goldens_checked += 1;
                if want == text {
                    Ok(())
                } else if let Some(d) = serde_json::from_str::<Value>(&want).ok().and_then(|w| {
                    crate::contract::excuse(
                        crate::contract::divergences(),
                        self.backend.name(),
                        self.case_id,
                        name,
                        &w,
                        value,
                    )
                }) {
                    // a declared difference from the original (divergences.toml)
                    if !self.diverged.iter().any(|x| x == d) {
                        self.diverged.push(d.to_string());
                    }
                    Ok(())
                } else {
                    // MRN_DUMP_DIR: keep the mismatching observation, for a full diff
                    if let Ok(d) = std::env::var("MRN_DUMP_DIR") {
                        let d = PathBuf::from(d).join(self.case_id);
                        let _ = std::fs::create_dir_all(&d);
                        let _ = std::fs::write(d.join(format!("{name}.json")), &text);
                    }
                    fail(format!(
                        "golden mismatch {}:\n{}",
                        file.display(),
                        first_diff(&want, &text)
                    ))
                }
            }
        }
    }

    /// Normalize then record/compare.
    pub fn golden_norm(&mut self, name: &str, n: &mut Normalizer, value: &Value) -> R {
        let v = n.json(value);
        self.golden(name, &v)
    }

    pub fn needs_images(&self) -> R {
        if self.env.have_images() {
            Ok(())
        } else {
            skip("UML images not installed (oracle/fetch-images.sh)")
        }
    }
}

pub fn first_diff(want: &str, got: &str) -> String {
    let w: Vec<&str> = want.lines().collect();
    let g: Vec<&str> = got.lines().collect();
    for i in 0..w.len().max(g.len()) {
        let a = w.get(i).copied().unwrap_or("<EOF>");
        let b = g.get(i).copied().unwrap_or("<EOF>");
        if a != b {
            let from = i.saturating_sub(3);
            let ctx: Vec<String> = (from..i)
                .filter_map(|j| w.get(j))
                .map(|l| format!("   {l}"))
                .collect();
            return format!("{}\n - {a}\n + {b}\n(line {})", ctx.join("\n"), i + 1);
        }
    }
    "identical".into()
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Result_ {
    pub id: String,
    pub level: String,
    pub class: crate::contract::Class,
    pub title: String,
    pub outcome: String,
    pub detail: String,
    pub seconds: f64,
    pub goldens: usize,
}

pub struct RunConfig {
    pub mode: Mode,
    pub backend: Backend,
    pub jobs: usize,
    pub golden_dir: PathBuf,
}

/// A recent Xeon, where the x86_64 UML kernel runs no guest.
pub fn host_has_amx() -> bool {
    std::fs::read_to_string("/proc/cpuinfo").is_ok_and(|c| c.contains(" amx_tile"))
}

fn missing_need(env: &Env, n: Need) -> Option<&'static str> {
    if let (Some(dir), Need::Images | Need::I386 | Need::Uml64) = (env.containers_dir(), n) {
        return (!dir.join("machine-kathara-base").is_file()).then_some(
            "no container images: `marionnet images fetch --containers`, as the run user",
        );
    }
    match n {
        Need::Images => (!env.have_images()).then_some("UML images not installed"),
        Need::NetAdmin => (!env.have_net_admin()).then_some("no /dev/net/tun or privileged gates"),
        // whichever package it comes from: libc6:i386, libc6-i386, lib32-glibc
        Need::I386 => (!Path::new("/lib/ld-linux.so.2").exists())
            .then_some("the 32-bit C library is not installed"),
        Need::Uml64 => host_has_amx().then_some("host CPU has AMX: the x86_64 UML kernel 6.12.95 cannot set guest FP registers (errno 14)"),
        Need::Oracle => (!env.oracle_bin.exists())
            .then_some("the oracle is not installed (oracle/setup-native.sh): this case reads and writes with both implementations"),
        Need::KatharaPy => crate::cases::k1::kathara_python()
            .is_none()
            .then_some("no Python with Kathará: MRN_KATHARA_PYTHON (ci/fetch-kathara.sh)"),
        Need::Docker => (!std::process::Command::new("docker")
            .args(["info", "--format", "{{.ServerVersion}}"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success()))
        .then_some("no Docker daemon answers (Kathará runs its labs in Docker)"),
        Need::Internet => std::env::var("MRN_INTERNET")
            .map(|v| v != "1")
            .unwrap_or(true)
            .then_some("outbound Internet not available to guests (set MRN_INTERNET=1)"),
    }
}

/// What a case thread hands back: (result, skipped?, goldens checked, notes).
type CaseOutcome = (Result<(), String>, bool, usize, Vec<String>, Vec<String>);

pub fn run_one(env: &Env, cfg: &RunConfig, case: &Case) -> Result_ {
    let t0 = Instant::now();
    let mut res = Result_ {
        id: case.id.into(),
        level: format!("{:?}", case.level),
        class: crate::contract::class_of(case.id),
        title: case.title.into(),
        outcome: String::new(),
        detail: String::new(),
        seconds: 0.0,
        goldens: 0,
    };
    if crate::contract::is_native(case.id) && matches!(cfg.backend, Backend::Oracle) {
        res.outcome = "SKIP".into();
        res.detail = "native case: the original has no such feature".into();
        return res;
    }
    for n in case.needs {
        if let Some(why) = missing_need(env, *n) {
            res.outcome = "SKIP".into();
            res.detail = why.into();
            return res;
        }
    }
    let mut env2 = env.clone();
    env2.copies = Arc::default();
    let copies = env2.copies.clone();
    env2.sessions = Arc::default();
    let sessions = env2.sessions.clone();
    env2.fallen = Arc::default();
    let fallen = env2.fallen.clone();
    let backend = cfg.backend.clone();
    let mode = cfg.mode;
    // a native case's goldens come from the port (contract.rs), and live apart
    let golden_dir = if crate::contract::is_native(case.id) {
        cfg.golden_dir.with_file_name("golden-native")
    } else {
        cfg.golden_dir.clone()
    };
    let id = case.id;
    let run = case.run;
    let out: Arc<Mutex<Option<CaseOutcome>>> = Arc::new(Mutex::new(None));
    let out2 = out.clone();
    let h = std::thread::Builder::new()
        .name(id.to_string())
        .spawn(move || {
            let mut ctx = Ctx {
                env: env2,
                backend,
                mode,
                case_id: id,
                golden_dir,
                notes: vec![],
                goldens_checked: 0,
                diverged: vec![],
            };
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&mut ctx)));
            let (r, skipped) = match r {
                Ok(Ok(())) => (Ok(()), false),
                Ok(Err(Fault::Fail(m))) => (Err(m), false),
                Ok(Err(Fault::Skip(m))) => (Err(m), true),
                Err(p) => (
                    Err(format!(
                        "panic: {}",
                        p.downcast_ref::<String>()
                            .cloned()
                            .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                            .unwrap_or_default()
                    )),
                    false,
                ),
            };
            *out2.lock().unwrap() =
                Some((r, skipped, ctx.goldens_checked, ctx.notes, ctx.diverged));
        })
        .unwrap();
    while !h.is_finished() && t0.elapsed() < case.timeout {
        std::thread::sleep(Duration::from_millis(100));
    }
    res.seconds = (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    let mut got = out.lock().unwrap().take();
    // Its time is over. Without its programs it ends, and takes away what it has started, before
    // the next case begins, or the whole run ends
    let t0 = Instant::now();
    while !h.is_finished() && t0.elapsed() < Duration::from_secs(600) {
        got = None;
        for id in sessions.lock().unwrap().iter() {
            crate::session::cut_off(id);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    match got {
        None => {
            res.outcome = "FAIL".into();
            res.detail = format!("timeout after {:?}", case.timeout);
        }
        Some((r, skipped, g, mut notes, diverged)) => {
            notes.append(&mut copies.lock().unwrap_or_else(|p| p.into_inner()));
            res.goldens = g;
            let fallen = fallen.lock().unwrap_or_else(|p| p.into_inner());
            match r {
                Ok(()) if !fallen.is_empty() => {
                    res.outcome = "FAIL".into();
                    res.detail = fallen.join(", ");
                }
                Ok(()) if !diverged.is_empty() => {
                    res.outcome = "DIVERGED".into();
                    res.detail = diverged.join(", ");
                }
                Ok(()) => res.outcome = "PASS".into(),
                Err(m) if skipped => {
                    res.outcome = "SKIP".into();
                    res.detail = m;
                }
                Err(m) => {
                    res.outcome = "FAIL".into();
                    res.detail = m;
                }
            }
            if !notes.is_empty() {
                if !res.detail.is_empty() {
                    res.detail.push_str(" | ");
                }
                res.detail.push_str(&notes.join("; "));
            }
        }
    }
    res
}

/// The failures that are the original's own, now and then under load, not a verdict (Q-23,
/// Q-43). At the end of each garbage collection it takes some locks of its own, in whatever
/// thread it finds; a thread that holds one already gets an error where it stands. If it was
/// serving a request, the reply is that error, or there is none and the connection closes; if
/// it had to wake another up, the GTK thread for one, that never answers. The first two texts
/// only the original writes (the port and its GUI never do); the transport names the session of
/// the others. On any backend: the interoperability cases run an oracle session beside the
/// backend under test. Only these get one more try (`run_case`); any other failure stands, and
/// the port's never do.
fn oracle_stumbled(r: &Result_) -> bool {
    let has = |words: &str| r.detail.contains(words);
    r.outcome == "FAIL"
        && (has("the GTK main thread did not answer within")
            || has("Mutex.lock: Resource deadlock avoided")
            || has("[oracle session] no reply to")
            || (has("[oracle session] connection closed without a reply to")
                && has("(its process is still running")))
}

/// One case, with the oracle's second try (see `oracle_stumbled`).
fn run_case(env: &Env, cfg: &RunConfig, case: &Case) -> Result_ {
    let r = run_one(env, cfg, case);
    if !oracle_stumbled(&r) {
        return r;
    }
    let first = r.detail.lines().next().unwrap_or("").to_string();
    let mut again = run_one(env, cfg, case);
    let note = format!("second try: in the first one the original stumbled ({first})");
    again.detail = if again.detail.is_empty() {
        note
    } else {
        format!("{} | {note}", again.detail)
    };
    again
}

/// Run cases: L1/L2 with `jobs` workers, L3 strictly one after the other.
pub fn run(
    env: &Env,
    cfg: &RunConfig,
    cases: Vec<&'static Case>,
    on_result: &(dyn Fn(&Result_) + Sync),
) -> Vec<Result_> {
    let (par, seq): (Vec<_>, Vec<_>) = cases
        .into_iter()
        .partition(|c| !matches!(c.level, Level::L3 | Level::K3 | Level::K4));
    let results = Mutex::new(vec![]);
    let queue = Mutex::new(par.into_iter().collect::<std::collections::VecDeque<_>>());
    std::thread::scope(|s| {
        for _ in 0..cfg.jobs.max(1) {
            s.spawn(|| loop {
                let c = queue.lock().unwrap().pop_front();
                let Some(c) = c else { break };
                let r = run_case(env, cfg, c);
                on_result(&r);
                results.lock().unwrap().push(r);
            });
        }
    });
    for c in seq {
        let r = run_case(env, cfg, c);
        on_result(&r);
        results.lock().unwrap().push(r);
    }
    let mut v = results.into_inner().unwrap();
    v.sort_by(|a, b| a.id.cmp(&b.id));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(detail: &str) -> Result_ {
        Result_ {
            id: "L3-05".into(),
            level: "L3".into(),
            class: crate::contract::Class::Contract,
            title: String::new(),
            outcome: "FAIL".into(),
            detail: detail.into(),
            seconds: 0.0,
            goldens: 0,
        }
    }

    #[test]
    fn only_the_originals_stumbles_get_a_second_try() {
        let gtk = failed("r2 did not start: the GTK main thread did not answer within 5.0s");
        let drop = failed("[oracle session] no reply to `close --no-save` within 45s");
        let closed = |whose: &str, state: &str| {
            failed(&format!(
                "[{whose} session] connection closed without a reply to `save --timeout=30` \
                 (its process is {state}; the end of its stderr:\n    (empty))"
            ))
        };
        let lock = failed(
            "`save` refused: {\"ok\":false,\"error\":\"internal\",\"detail\":\
             \"Sys_error(\\\"Mutex.lock: Resource deadlock avoided\\\")\"}",
        );
        for its_own in [&gtk, &drop, &lock, &closed("oracle", "still running")] {
            assert!(oracle_stumbled(its_own), "{}", its_own.detail);
        }
        for verdict in [
            failed("golden mismatch /x/L3-05/verdicts.json"),
            failed("[rust session] no reply to `get m1` within 30s"),
            closed("rust", "still running"),
            closed("oracle", "gone"),
        ] {
            assert!(!oracle_stumbled(&verdict), "{}", verdict.detail);
        }
        let mut ok = gtk.clone();
        ok.outcome = "PASS".into();
        assert!(!oracle_stumbled(&ok));
    }
}
