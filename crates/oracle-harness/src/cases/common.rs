// Helpers shared by the cases.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use crate::ensure;
use crate::mar::Mar;
use crate::norm::Normalizer;
use crate::session::{chown_tree, LaunchOpts, Session};
use crate::suite::{fail, Ctx, Fault};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// A normalizer that knows the session's paths.
pub fn normalizer(s: &Session) -> Normalizer {
    // the console of a switch has another name since VDE 2.3.3
    let mut n = Normalizer::new().with_literal("vdeterm ", "unixterm ");
    // the original's gates, which the goldens name, and those that a package installs beside
    // the port, which it calls by their path
    if let Some(own) = s.own_gates() {
        let at = |name: &str| own.join(name).display().to_string();
        n = n
            .with_literal(at("marionnet-tap.sh"), "marionnet-tap.sh")
            .with_literal(at("marionnet-"), "/usr/local/bin/marionnet-");
    }
    n.with_literal(s.work().display().to_string(), "<WORK>")
        .with_literal(s.dir.join("tmp").display().to_string(), "<TMP>")
        .with_literal(s.dir.join("home").display().to_string(), "<HOME>")
        .with_literal(s.dir.join("kernels").display().to_string(), "<KERNELS>")
        .with_literal(s.dir.join("vde").display().to_string(), "<VDE>")
        .with_literal(s.dir.join("shims").display().to_string(), "<SHIMS>")
        .with_literal(s.dir.display().to_string(), "<SESSION>")
        .with_literal(s.env().images.display().to_string(), "<IMAGES>")
        .with_literal(s.env().helper_dir.display().to_string(), "<HELPERS>")
}

pub fn mar_path(s: &Session, name: &str) -> PathBuf {
    s.work().join(name)
}

pub fn read_mar(path: &Path) -> Result<Mar, Fault> {
    crate::mar::read(path).map_err(Fault::Fail)
}

/// `new <work>/<name>` and return the path.
pub fn new_project(s: &Session, name: &str) -> Result<PathBuf, Fault> {
    let p = mar_path(s, name);
    s.ok(&format!("new {}", p.display()))?;
    Ok(p)
}

/// Play a .mrn text (commands only).
pub fn play(s: &Session, script: &str) -> Result<(), Fault> {
    for line in crate::mrn::parse(script) {
        s.ok(&line)?;
    }
    Ok(())
}

pub fn save(s: &Session) -> Result<(), Fault> {
    let r = s.ok("save")?;
    if r.get("saved") != Some(&Value::Bool(true)) {
        return fail(format!("save did not save: {}", r.raw));
    }
    Ok(())
}

/// Unpack `src`, let `edit` change the tree (root dir given), repack as `dst` (owned by the
/// run user). The archive is rebuilt with plain `tar czf`, like any third-party tool would.
pub fn rewrite_mar(
    s: &Session,
    src: &Path,
    dst: &Path,
    edit: impl FnOnce(&Path) -> Result<(), Fault>,
) -> Result<(), Fault> {
    let tmp = s.dir.join(format!(
        "rewrite-{}",
        std::process::id() as u64 * 1000 + rand_u32() as u64 % 1000
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    sh(&format!(
        "tar -xzf '{}' -C '{}'",
        src.display(),
        tmp.display()
    ))?;
    let roots: Vec<_> = std::fs::read_dir(&tmp)?
        .flatten()
        .map(|e| e.path())
        .collect();
    if roots.len() != 1 {
        return fail("source archive has no single root");
    }
    edit(&roots[0])?;
    let mut entries: Vec<String> = std::fs::read_dir(&tmp)?
        .flatten()
        .map(|e| format!("'{}'", e.file_name().to_string_lossy()))
        .collect();
    entries.sort();
    sh(&format!(
        "tar -czf '{}' -C '{}' {}",
        dst.display(),
        tmp.display(),
        entries.join(" ")
    ))?;
    chown_tree(dst, s.env());
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

pub fn rand_u32() -> u32 {
    let mut b = [0u8; 4];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = f.read_exact(&mut b);
    }
    u32::from_ne_bytes(b)
}

/// Has the kernel of this computer IPv6? A container has that kernel, and so has whatever is
/// asked of the network of this computer.
pub fn kernel_has_ipv6() -> bool {
    std::path::Path::new("/proc/net/if_inet6").exists()
}
pub const NO_IPV6: &str = "the kernel of this computer has no IPv6 (ipv6.disable=1)";

pub fn sh(cmd: &str) -> Result<String, Fault> {
    let out = Command::new("bash").arg("-c").arg(cmd).output()?;
    if !out.status.success() {
        return fail(format!(
            "`{cmd}` failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Read, edit and rewrite a JSON file in place (pretty, like the oracle).
pub fn edit_json(path: &Path, f: impl FnOnce(&mut Value)) -> Result<(), Fault> {
    let mut v: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    f(&mut v);
    std::fs::write(path, serde_json::to_string_pretty(&v)? + "\n")?;
    Ok(())
}

/// In a network.json value, the component tree with the given name (mutable).
pub fn component_mut<'a>(doc: &'a mut Value, name: &str) -> Option<&'a mut Value> {
    let children = doc["roots"][0]["children"].as_array_mut()?;
    children.iter_mut().find(|c| {
        c["attrs"]
            .as_array()
            .map(|a| a.iter().any(|p| p[0] == "name" && p[1] == name))
            .unwrap_or(false)
    })
}

/// Names of every component (nodes and cables), from `can`.
/// The field `key` of the reply `r` to `line`: its absence means the reply answers another
/// request (the replies are out of step on the connection), which a comparison of two models
/// would only report as a mysterious difference. Said as such, with the last exchanges.
fn field_of(s: &Session, line: &str, r: &crate::ctl::Reply, key: &str) -> Result<Value, Fault> {
    match r.json.get(key) {
        Some(v) if !v.is_null() => Ok(v.clone()),
        _ => fail(format!(
            "the reply to `{line}` on the {} session has no \"{key}\": {}\n\
             the session's last exchanges, oldest first:\n{}",
            s.backend.name(),
            r.raw,
            s.client.recent()
        )),
    }
}

pub fn component_names(s: &Session) -> Result<Vec<String>, Fault> {
    let r = s.ok("can")?;
    Ok(field_of(s, "can", &r, "components")?
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|c| c["name"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default())
}

/// The user-visible model of the open project, as the channel publishes it: what a semantic
/// comparison between two backends (or two sessions) is about.
pub fn model_snapshot(s: &Session) -> Result<Value, Fault> {
    let mut gets = serde_json::Map::new();
    for n in component_names(s)? {
        let line = format!("get {n}");
        let r = s.ok(&line)?;
        let kind = field_of(s, &line, &r, "kind")?;
        gets.insert(n, json!({"kind": kind, "fields": r.json["fields"]}));
    }
    let mut tv = serde_json::Map::new();
    for t in ["ifconfig", "defects", "history", "documents"] {
        let r = s.ok(t)?;
        tv.insert(t.into(), field_of(s, t, &r, "rows")?);
    }
    let r = s.ok("ls")?;
    let ls = field_of(s, "ls", &r, "nodes")?;
    Ok(json!({ "ls": ls, "components": gets, "treeviews": tv }))
}

/// Normalized snapshot.
pub fn norm_snapshot(s: &Session) -> Result<Value, Fault> {
    let v = model_snapshot(s)?;
    Ok(normalizer(s).json(&v))
}

/// Strip what may legitimately change between a save and a reopen in the history treeview
/// (nothing for now) — kept as a hook.
pub fn semantic(v: &Value) -> Value {
    v.clone()
}

/// The JSON data files of a v3 archive, normalized in one pass (shared renaming).
pub fn mar_documents(m: &Mar, n: &mut Normalizer) -> Result<Value, Fault> {
    let mut o = serde_json::Map::new();
    for f in [
        "netmodel/network.json",
        "netmodel/dotoptions.json",
        "states/ifconfig.json",
        "states/defects.json",
        "states/states-forest.json",
        "states/texts.json",
    ] {
        let mut v = m.json(f)?;
        if f == "netmodel/dotoptions.json" {
            mask_dotoptions(&mut v);
        }
        if f.starts_with("states/") {
            sort_treeview_fields(&mut v);
        }
        o.insert(f.into(), n.json(&v));
    }
    let mut c = m.json("states/ifconfig-counters.json")?;
    // field 1 of the counters is drawn at random at every save (FASE1-REPORT § 3.3)
    strip_counters_random(&mut c);
    o.insert("states/ifconfig-counters.json".into(), c);
    Ok(Value::Object(o))
}

/// The fields of a treeview row form an association list: their order carries no meaning
/// (Phase 1 decision 3, semantic equivalence). The oracle keeps them in the order its GUI
/// last touched them; they are sorted by column name before any comparison.
pub fn sort_treeview_fields(doc: &mut Value) {
    fn rows(v: &mut Value) {
        if let Some(a) = v.as_array_mut() {
            for r in a.iter_mut() {
                if let Some(f) = r.get_mut("fields").and_then(|f| f.as_array_mut()) {
                    f.sort_by(|x, y| x[0].as_str().unwrap_or("").cmp(y[0].as_str().unwrap_or("")));
                }
                if let Some(c) = r.get_mut("children") {
                    rows(c);
                }
            }
        }
    }
    if let Some(r) = doc.get_mut("rows") {
        rows(r);
    }
}

/// `gui_callbacks_disable` (dotoptions) is a GUI debounce flag that the oracle resets 500 ms
/// after a drawing change (bin/sketch.ml): its persisted value depends on WHEN the save
/// happens. Masked in every comparison.
pub fn mask_dotoptions(doc: &mut Value) {
    if let Some(attrs) = doc["roots"][0]["attrs"].as_array_mut() {
        for a in attrs.iter_mut() {
            if a[0] == "gui_callbacks_disable" {
                a[1] = json!("<volatile>");
            }
        }
    }
}

/// Compare one data file of two archives, with the volatile fields masked.
pub fn same_data_file(a: &Mar, b: &Mar, f: &str) -> Result<bool, Fault> {
    match f {
        "states/ifconfig-counters.json" => {
            let (mut x, mut y) = (a.json(f)?, b.json(f)?);
            strip_counters_random(&mut x);
            strip_counters_random(&mut y);
            Ok(x == y)
        }
        "netmodel/dotoptions.json" => {
            let (mut x, mut y) = (a.json(f)?, b.json(f)?);
            mask_dotoptions(&mut x);
            mask_dotoptions(&mut y);
            Ok(x == y)
        }
        _ => Ok(a.file(f) == b.file(f)),
    }
}

pub fn strip_counters_random(c: &mut Value) {
    if let Some(obj) = c.as_object_mut() {
        if obj.contains_key("obsolete_mac_address_as_int") {
            obj.insert("obsolete_mac_address_as_int".into(), json!("<random>"));
        }
    }
}

/// Wait until `cond` holds or the deadline passes.
pub fn wait_until(deadline: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    cond()
}

/// Open `path` in a fresh session of the same backend; returns the session and the reply.
pub fn open_fresh(ctx: &Ctx, path: &Path) -> Result<(Session, crate::ctl::Reply), Fault> {
    let s = ctx.launch_default()?;
    let r = s.ctl(&format!("open {} --timeout=60", path.display()))?;
    Ok((s, r))
}

/// The session after `dead`: it finds what that one left in its temporary folder.
pub fn next_session(ctx: &Ctx, dead: &Session, mut o: LaunchOpts) -> Result<Session, Fault> {
    let tmp = dead.dir.join("tmp").display().to_string();
    for var in ["MARIONNET_TMPDIR", "TMPDIR"] {
        o.extra_env.push((var.into(), tmp.clone()));
    }
    ctx.launch(&o)
}

/// Wait until a session says that there is work of a dead one, as `name`.
pub fn told_of_work(s: &Session, name: &str) -> Result<(), Fault> {
    let said = || std::fs::read_to_string(s.dir.join("session.stderr")).unwrap_or_default();
    let this = |l: &str| l.contains("ended abruptly: ") && l.contains(&format!(" {name} ("));
    let it_is = || said().lines().any(this);
    ensure!(
        wait_until(Duration::from_secs(120), it_is),
        "the next session does not tell of {name}: {:?}",
        said()
    );
    Ok(())
}

/// `marionnet recover ARGS`, in the environment of `s`: what it says.
fn recover_command(s: &Session, args: &[&str]) -> Result<String, Fault> {
    let out = s.once_more(&[&["recover"], args].concat())?;
    let said = [out.stdout, out.stderr].concat();
    let said = String::from_utf8_lossy(&said).trim().to_string();
    ensure!(out.status.success(), "recover {args:?}: {said}");
    Ok(said)
}

/// The unsaved work that `dead` left, as `recover --list` tells it: names and folders. What else
/// it tells of is of the user of this computer. No case may touch that, so none gives the
/// command without a folder: it would take all there is.
fn work_of(s: &Session, dead: &Session) -> Result<Vec<(String, String)>, Fault> {
    let tmp = std::fs::canonicalize(dead.dir.join("tmp"))?;
    let listed = recover_command(s, &["--list"])?;
    let one = |l: &str| {
        let (of, dir) = l.split_once("): ")?;
        let name = of.split(" (").next()?;
        Path::new(dir)
            .starts_with(&tmp)
            .then(|| (name.to_string(), dir.to_string()))
    };
    Ok(listed.lines().filter_map(one).collect())
}

/// There is nothing to recover of `dead`.
pub fn nothing_to_recover(s: &Session, dead: &Session) -> Result<(), Fault> {
    let work = work_of(s, dead)?;
    ensure!(work.is_empty(), "to be recovered: {work:?}");
    Ok(())
}

/// `marionnet recover`: the project that it makes of the work of `dead`, called `name`.
pub fn recover(s: &Session, dead: &Session, name: &str) -> Result<PathBuf, Fault> {
    let work = work_of(s, dead)?;
    let [(it, dir)] = work.as_slice() else {
        return fail(format!("to be recovered: {work:?}"));
    };
    let said = recover_command(s, &[dir])?;
    let file = said.strip_prefix(&format!("{it} ("));
    let file = file.and_then(|s| s.split_once("): ")).map(|(_, f)| f);
    match file.filter(|f| it == name && Path::new(f).is_file()) {
        Some(file) => Ok(file.into()),
        None => fail(format!("{name} was not recovered: {said}")),
    }
}

/// Copy a file into another session's work dir (owned by the run user).
pub fn copy_into(s: &Session, src: &Path, name: &str) -> Result<PathBuf, Fault> {
    let dst = s.work().join(name);
    std::fs::copy(src, &dst)?;
    chown_tree(&dst, s.env());
    Ok(dst)
}
