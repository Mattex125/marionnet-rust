// Corrupt and hostile inputs: the core answers with a clean refusal, never a panic.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Three families, each run case by case under `catch_unwind` so that one test reports every
//! input that panics (not only the first one):
//! 1. `.mar` archives: empty, truncated, not gzip, random bytes, tar members that try to leave
//!    the working directory (`../`, an absolute path, a symbolic link then a file through it);
//! 2. `network.json` and `netmodel/layout.json`: corrupt JSON, missing fields, non-finite
//!    coordinates, references to components that do not exist;
//! 3. names (of components, cables, fields): empty, very long, not ASCII, control characters,
//!    sent to every verb of the control channel and to the typed operations of `api`.
//!
//! A refusal is the core's own way of saying no: an `Err`, a `None`, a reply `ok:false`, or,
//! for `open`, a project left closed with an error notification (the oracle's behaviour). An
//! input the core may accept (a file it repairs, a name it allows) must at least leave a
//! consistent state.

use flate2::write::GzEncoder;
use flate2::Compression;
use marionnet_core::control::Server;
use marionnet_core::inventory::Inventory;
use marionnet_core::layout::{Layout, View};
use marionnet_core::model::Kind;
use marionnet_core::persist::{counters, mar, treeview, xforest};
use marionnet_core::project::State;
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// One scratch directory for the whole run; the core makes the working directories of the
/// projects it opens in it (MARIONNET_TMPDIR).
fn scratch() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        // what earlier runs left (their process is gone)
        for e in std::fs::read_dir(std::env::temp_dir())
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(pid) = name
                .strip_prefix("mrn-corrupt-")
                .and_then(|p| p.parse::<i32>().ok())
            {
                if unsafe { libc::kill(pid, 0) } != 0 {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
        let d = std::env::temp_dir().join(format!("mrn-corrupt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::env::set_var("MARIONNET_TMPDIR", &d);
        d
    })
}

fn fresh_dir(name: &str) -> PathBuf {
    let d = scratch().join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A named check: `Ok`, or what is wrong.
type Case = (String, Box<dyn FnOnce() -> Result<(), String>>);

/// Run every case; a panic is recorded with the case's name, and the test fails listing them.
fn all_clean(cases: Vec<Case>) {
    let mut failures = vec![];
    for (name, case) in cases {
        match catch_unwind(AssertUnwindSafe(case)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => failures.push(format!("{name}: {e}")),
            Err(p) => {
                let what = p
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default();
                failures.push(format!("{name}: PANIC {what}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} case(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn case(name: impl Into<String>, f: impl FnOnce() -> Result<(), String> + 'static) -> Case {
    (name.into(), Box::new(f))
}

fn state() -> State {
    scratch();
    State::new(Arc::new(Inventory::default()))
}

/// A valid project made by the core: a switch, a hub, a cable, positions.
fn valid_mar(dir: &Path) -> PathBuf {
    let p = dir.join("valid.mar");
    let mut st = state();
    st.new_project(&p).unwrap();
    st.net.new_node(Kind::Switch, "s1", None).unwrap();
    st.net.new_node(Kind::Hub, "h1", None).unwrap();
    st.net
        .new_cable("c1", true, ("s1", "port1"), ("h1", "port1"))
        .unwrap();
    marionnet_core::api::set_positions(
        &mut st,
        &[("s1".into(), 10.0, 20.0), ("h1".into(), 200.0, 20.0)],
    );
    st.save_project(None).unwrap();
    st.close();
    p
}

/// The project `src` unpacked, edited by `edit` (given its root directory), packed again.
fn edited(src: &Path, out: &Path, edit: impl FnOnce(&Path)) -> PathBuf {
    let work = out.with_extension("d");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();
    let ok = std::process::Command::new("tar")
        .arg("-xzf")
        .arg(src)
        .arg("-C")
        .arg(&work)
        .status()
        .unwrap()
        .success();
    assert!(ok, "cannot unpack {}", src.display());
    let root = std::fs::read_dir(&work)
        .unwrap()
        .flatten()
        .next()
        .unwrap()
        .path();
    edit(&root);
    let name = root.file_name().unwrap().to_owned();
    let ok = std::process::Command::new("tar")
        .arg("-czf")
        .arg(out)
        .arg("-C")
        .arg(&work)
        .arg(&name)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    out.to_path_buf()
}

/// Open with the core: the state afterwards, and the error notifications it left.
fn open(p: &Path) -> (State, Vec<String>) {
    let mut st = state();
    st.open_project(p);
    let errors = st
        .notes
        .list
        .iter()
        .filter(|n| n.kind == "error")
        .map(|n| n.title.clone())
        .collect();
    (st, errors)
}

/// Opening must be refused cleanly, as the oracle refuses: an error notification, and either
/// no project, or — when `tar` itself fails — the oracle's empty project flagged unsaved
/// (golden L1-12, `not-a-tar`: the `open` verb answers "did not complete"); never a network
/// read from such a file.
fn refused(p: &Path) -> Result<(), String> {
    let (st, errors) = open(p);
    if errors.is_empty() {
        return Err("no error notification".into());
    }
    if st.active() && (st.saved() || !st.net.nodes.is_empty() || !st.net.cables.is_empty()) {
        return Err("a project was read from it".into());
    }
    Ok(())
}

/// A gzip'd tar written header by header: (member name, content or symbolic link target).
enum Member<'a> {
    File(&'a str, &'a [u8]),
    Dir(&'a str),
    Link(&'a str, &'a str),
}

fn raw_tar(out: &Path, members: &[Member]) {
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    for m in members {
        let mut h = tar::Header::new_gnu();
        let (name, kind, data, link): (&str, tar::EntryType, &[u8], Option<&str>) = match m {
            Member::File(n, d) => (n, tar::EntryType::Regular, d, None),
            Member::Dir(n) => (n, tar::EntryType::Directory, &[], None),
            Member::Link(n, t) => (n, tar::EntryType::Symlink, &[], Some(t)),
        };
        // the name as given, `..` and `/` included (set_path would refuse them)
        let bytes = name.as_bytes();
        h.as_old_mut().name[..bytes.len()].copy_from_slice(bytes);
        if let Some(t) = link {
            h.as_old_mut().linkname[..t.len()].copy_from_slice(t.as_bytes());
        }
        h.set_entry_type(kind);
        h.set_size(data.len() as u64);
        h.set_mode(if matches!(kind, tar::EntryType::Directory) {
            0o755
        } else {
            0o644
        });
        h.set_mtime(0);
        h.set_cksum();
        gz.write_all(h.as_bytes()).unwrap();
        gz.write_all(data).unwrap();
        let pad = (512 - data.len() % 512) % 512;
        gz.write_all(&vec![0; pad]).unwrap();
    }
    gz.write_all(&[0; 1024]).unwrap();
    std::fs::write(out, gz.finish().unwrap()).unwrap();
}

// ---- 1. archives ------------------------------------------------------------------------

/// A valid project, but for a link in the place of a file or a folder of its own: the machine
/// that shares that folder, or the next save, would reach the files of this computer.
#[test]
fn a_project_is_made_of_its_own_files_and_folders() {
    let dir = fresh_dir("links");
    let valid = valid_mar(&dir);
    let with_a_link = |at: &str| {
        let out = dir.join(format!("{}.mar", at.replace('/', "-")));
        edited(&valid, &out, |root| {
            let p = root.join(at);
            let _ = std::fs::remove_dir_all(&p).or_else(|_| std::fs::remove_file(&p));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink("/etc", p).unwrap();
        })
    };
    all_clean(
        ["hostfs", "hostfs/m1", "states/texts.json", "scripts/x"]
            .map(|at| {
                let p = with_a_link(at);
                case(at, move || refused(&p))
            })
            .into(),
    );
    // what a machine's root left in the folder it shares is no concern of the project's
    let (st, errors) = open(&with_a_link("hostfs/m1/etc"));
    assert!(st.active() && !st.net.nodes.is_empty(), "{errors:?}");
}

/// A valid project, but for the name of a file of its own, that leads out of its folder: taking
/// that document out of the project would delete a file of this computer.
#[test]
fn a_project_names_only_files_of_its_own() {
    let dir = fresh_dir("names-of-files");
    let valid = valid_mar(&dir);
    let mut cases = vec![];
    for (table, column) in [("states-forest", "File name"), ("texts", "FileName")] {
        for (i, name) in ["../../../a", "/etc/hosts"].into_iter().enumerate() {
            let out = dir.join(format!("{table}-{i}.mar"));
            edited(&valid, &out, |root| {
                let named = (column.into(), treeview::Item::String(name.into()));
                let rows = vec![treeview::Row {
                    fields: vec![named],
                    children: vec![],
                }];
                let d = treeview::Document {
                    next_identifier: 1,
                    rows,
                };
                let p = root.join(format!("states/{table}.json"));
                assert!(p.is_file());
                std::fs::write(p, treeview::to_text(&d)).unwrap();
            });
            cases.push(case(format!("{table}: {name}"), move || refused(&out)));
        }
    }
    all_clean(cases);
}

#[test]
fn malformed_archives_are_refused() {
    let dir = fresh_dir("archives");
    let valid = valid_mar(&dir);
    let bytes = std::fs::read(&valid).unwrap();
    let mut cases = vec![];
    let write = |name: &str, b: &[u8]| {
        let p = dir.join(name);
        std::fs::write(&p, b).unwrap();
        p
    };
    let inputs: Vec<(&str, Vec<u8>)> = vec![
        ("empty", vec![]),
        ("truncated to half", bytes[..bytes.len() / 2].to_vec()),
        ("truncated to 10 bytes", bytes[..10].to_vec()),
        ("only the gzip magic", vec![0x1f, 0x8b]),
        ("plain text", b"this is not an archive\n".to_vec()),
        (
            "random bytes",
            (0..4096u32)
                .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
                .collect(),
        ),
        ("valid gzip of nothing", {
            let mut g = GzEncoder::new(Vec::new(), Compression::default());
            g.write_all(b"").unwrap();
            g.finish().unwrap()
        }),
        ("valid gzip of text", {
            let mut g = GzEncoder::new(Vec::new(), Compression::default());
            g.write_all(b"hello, not a tar").unwrap();
            g.finish().unwrap()
        }),
        ("bytes flipped in the middle", {
            let mut b = bytes.clone();
            let (m, n) = (b.len() / 2, (b.len() - b.len() / 2).min(32));
            for x in &mut b[m..m + n] {
                *x ^= 0xff;
            }
            b
        }),
    ];
    for (name, b) in inputs {
        let p = write(&format!("{}.mar", name.replace(' ', "-")), &b);
        let p2 = p.clone();
        cases.push(case(format!("open: {name}"), move || refused(&p)));
        let target = fresh_dir(&format!("extract-{}", name.replace(' ', "-")));
        cases.push(case(
            format!("mar::extract: {name}"),
            move || match mar::extract(&p2, &target) {
                Err(_) => Ok(()),
                Ok(root) => Err(format!("extracted, root {root}")),
            },
        ));
    }
    // a plain (uncompressed) tar of the valid project
    let plain = dir.join("plain.tar");
    let work = fresh_dir("plain-work");
    std::process::Command::new("tar")
        .arg("-xzf")
        .arg(&valid)
        .arg("-C")
        .arg(&work)
        .status()
        .unwrap();
    std::process::Command::new("tar")
        .arg("-cf")
        .arg(&plain)
        .arg("-C")
        .arg(&work)
        .arg("valid")
        .status()
        .unwrap();
    cases.push(case("open: a tar not compressed", move || refused(&plain)));
    // a directory, a missing file
    let d = dir.clone();
    cases.push(case("open: a directory", move || refused(&d)));
    let missing = dir.join("missing.mar");
    cases.push(case("open: no such file", move || refused(&missing)));
    all_clean(cases);
}

#[test]
fn archive_members_cannot_leave_the_working_directory() {
    let dir = fresh_dir("traversal");
    let outside = fresh_dir("traversal-outside");
    let sentinel = |name: &str| outside.join(name);
    let mut cases = vec![];
    let hostile: Vec<(&str, Vec<Member>)> = vec![
        (
            "dot-dot",
            vec![
                Member::Dir("p/"),
                Member::File("p/version", b"3\n"),
                Member::File("p/../../traversal-outside/dotdot", b"pwned"),
            ],
        ),
        (
            "dot-dot first",
            vec![Member::File("../traversal-outside/first", b"pwned")],
        ),
        (
            "absolute",
            vec![
                Member::Dir("p/"),
                Member::File(
                    Box::leak(format!("{}/absolute", outside.display()).into_boxed_str()),
                    b"pwned",
                ),
            ],
        ),
        (
            "symbolic link then a file through it",
            vec![
                Member::Dir("p/"),
                Member::File("p/version", b"3\n"),
                Member::Link(
                    "p/states",
                    Box::leak(outside.display().to_string().into_boxed_str()),
                ),
                Member::File("p/states/through-link", b"pwned"),
            ],
        ),
        (
            "symbolic link to a file outside, as network.json",
            vec![
                Member::Dir("p/"),
                Member::File("p/version", b"3\n"),
                Member::Dir("p/netmodel/"),
                Member::Link("p/netmodel/network.json", "/etc/passwd"),
            ],
        ),
    ];
    for (name, members) in hostile {
        let p = dir.join(format!("{}.mar", name.replace(' ', "-")));
        raw_tar(&p, &members);
        let target = fresh_dir(&format!("traversal-extract-{}", name.replace(' ', "-")));
        let p2 = p.clone();
        cases.push(case(format!("open: {name}"), move || refused(&p)));
        cases.push(case(format!("mar::extract: {name}"), move || {
            // refused, or kept inside: checked below with the sentinels
            let _ = mar::extract(&p2, &target);
            Ok(())
        }));
    }
    // run them all, then look outside before anything else
    let results: Vec<_> = cases
        .into_iter()
        .map(|(n, c)| (n, catch_unwind(AssertUnwindSafe(c))))
        .collect();
    for f in ["dotdot", "first", "absolute", "through-link"] {
        assert!(
            !sentinel(f).exists(),
            "an archive member was written outside the working directory: {}",
            sentinel(f).display()
        );
    }
    all_clean(
        results
            .into_iter()
            .map(|(n, r)| {
                let f: Box<dyn FnOnce() -> Result<(), String>> = match r {
                    Ok(x) => Box::new(move || x),
                    Err(p) => Box::new(move || std::panic::resume_unwind(p)),
                };
                (n, f)
            })
            .collect(),
    );
}

// ---- 2. the files of a project ----------------------------------------------------------------

#[test]
fn corrupt_network_and_layout_files_never_panic() {
    let dir = fresh_dir("files");
    let valid = valid_mar(&dir);
    let mut cases = vec![];
    // network.json: refused when unreadable, repaired (with warnings) when the model can be
    let networks: Vec<(&str, String, bool)> = vec![
        ("empty", String::new(), false),
        ("not JSON", "{{{ not json".into(), false),
        ("JSON of another format", r#"{"format":"other","version":1}"#.into(), false),
        ("version from the future", r#"{"format":"marionnet/xforest","version":99,"roots":[]}"#.into(), false),
        ("no roots", r#"{"format":"marionnet/xforest","version":3}"#.into(), false),
        ("empty forest", r#"{"format":"marionnet/xforest","version":3,"roots":[]}"#.into(), false),
        ("roots of the wrong type", r#"{"format":"marionnet/xforest","version":3,"roots":"x"}"#.into(), false),
        ("a root without children", r#"{"format":"marionnet/xforest","version":3,"roots":[{"tag":"network"}]}"#.into(), false),
        ("attrs that are not pairs", r#"{"format":"marionnet/xforest","version":3,"roots":[{"tag":"network","attrs":[],"children":[{"tag":"switch","attrs":[["name"]],"children":[]}]}]}"#.into(), true),
        ("a node without a name", r#"{"format":"marionnet/xforest","version":3,"roots":[{"tag":"network","attrs":[],"children":[{"tag":"switch","attrs":[["port_no","4"]],"children":[]}]}]}"#.into(), true),
        ("an unknown kind", r#"{"format":"marionnet/xforest","version":3,"roots":[{"tag":"network","attrs":[],"children":[{"tag":"toaster","attrs":[["name","t1"]],"children":[]}]}]}"#.into(), true),
        ("an absurd number of ports", r#"{"format":"marionnet/xforest","version":3,"roots":[{"tag":"network","attrs":[],"children":[{"tag":"switch","attrs":[["name","s1"],["port_no","99999999999999999999"]],"children":[]}]}]}"#.into(), true),
        ("a negative number of ports", r#"{"format":"marionnet/xforest","version":3,"roots":[{"tag":"network","attrs":[],"children":[{"tag":"hub","attrs":[["name","h1"],["port_no","-3"]],"children":[]}]}]}"#.into(), true),
        ("a cable to components that do not exist", r#"{"format":"marionnet/xforest","version":3,"roots":[{"tag":"network","attrs":[],"children":[{"tag":"switch","attrs":[["name","s1"]],"children":[]},{"tag":"cable","attrs":[["name","c1"],["crossover","false"],["leftnodename","ghost"],["leftreceptname","eth0"],["rightnodename","s1"],["rightreceptname","port99"]],"children":[]}]}]}"#.into(), true),
        ("a cable without its ends", r#"{"format":"marionnet/xforest","version":3,"roots":[{"tag":"network","attrs":[],"children":[{"tag":"cable","attrs":[["name","c1"]],"children":[]}]}]}"#.into(), true),
        ("two components of one name", r#"{"format":"marionnet/xforest","version":3,"roots":[{"tag":"network","attrs":[],"children":[{"tag":"switch","attrs":[["name","x"]],"children":[]},{"tag":"hub","attrs":[["name","x"]],"children":[]}]}]}"#.into(), true),
        ("names not ASCII and very long", format!(r#"{{"format":"marionnet/xforest","version":3,"roots":[{{"tag":"network","attrs":[],"children":[{{"tag":"switch","attrs":[["name","é☃名前"]],"children":[]}},{{"tag":"hub","attrs":[["name","{}"]],"children":[]}}]}}]}}"#, "h".repeat(100_000)), true),
        ("a number where a string is expected", r#"{"format":"marionnet/xforest","version":3,"roots":[{"tag":"network","attrs":[],"children":[{"tag":"switch","attrs":[["name",7]],"children":[]}]}]}"#.into(), true),
    ];
    for (name, text, may_open) in networks {
        let out = dir.join(format!("net-{}.mar", name.replace(' ', "-")));
        let t = text.clone();
        let p = edited(&valid, &out, move |root| {
            std::fs::write(root.join("netmodel/network.json"), t).unwrap();
        });
        cases.push(case(format!("network.json: {name}"), move || {
            let (st, errors) = open(&p);
            if !st.active() {
                return if errors.is_empty() {
                    Err("closed, but no error notification".into())
                } else {
                    Ok(())
                };
            }
            if !may_open {
                return Err("opened an unreadable network".into());
            }
            // repaired: every cable joins two components that exist
            for c in &st.net.cables {
                for (n, _) in [&c.left, &c.right] {
                    if st.net.node_index(n).is_none() {
                        return Err(format!("cable {} names {n}, which does not exist", c.name));
                    }
                }
            }
            Ok(())
        }));
        let t = text.clone();
        cases.push(case(format!("xforest::of_text: {name}"), move || {
            let _ = xforest::of_text(t.as_bytes());
            Ok(())
        }));
    }

    // layout.json: unreadable = no layout (the project opens, as the oracle ignores the file)
    let layouts: Vec<(&str, &str)> = vec![
        ("empty", ""),
        ("not JSON", "{\"format\":"),
        ("another format", r#"{"format":"x","version":1,"nodes":{}}"#),
        (
            "a version from the future",
            r#"{"format":"marionnet-rs/layout","version":2,"nodes":{}}"#,
        ),
        (
            "nodes of the wrong type",
            r#"{"format":"marionnet-rs/layout","version":1,"nodes":[1,2]}"#,
        ),
        (
            "NaN (not JSON)",
            r#"{"format":"marionnet-rs/layout","version":1,"nodes":{"s1":{"x":NaN,"y":1}}}"#,
        ),
        (
            "Infinity (not JSON)",
            r#"{"format":"marionnet-rs/layout","version":1,"nodes":{"s1":{"x":Infinity,"y":1}}}"#,
        ),
        (
            "a number too large for a float",
            r#"{"format":"marionnet-rs/layout","version":1,"nodes":{"s1":{"x":1e999,"y":-1e999}},"view":{"zoom":1e999,"cx":0,"cy":0}}"#,
        ),
        (
            "coordinates that are strings",
            r#"{"format":"marionnet-rs/layout","version":1,"nodes":{"s1":{"x":"10","y":null}}}"#,
        ),
        (
            "a missing coordinate",
            r#"{"format":"marionnet-rs/layout","version":1,"nodes":{"s1":{"x":10}}}"#,
        ),
        (
            "components that do not exist",
            r#"{"format":"marionnet-rs/layout","version":1,"nodes":{"ghost":{"x":1,"y":2},"":{"x":3,"y":4}}}"#,
        ),
        (
            "a zero zoom",
            r#"{"format":"marionnet-rs/layout","version":1,"nodes":{},"view":{"zoom":0,"cx":0,"cy":0}}"#,
        ),
        (
            "a negative zoom",
            r#"{"format":"marionnet-rs/layout","version":1,"nodes":{},"view":{"zoom":-3,"cx":0,"cy":0}}"#,
        ),
    ];
    for (name, text) in layouts {
        let out = dir.join(format!("layout-{}.mar", name.replace(' ', "-")));
        let p = edited(&valid, &out, move |root| {
            std::fs::write(root.join("netmodel/layout.json"), text).unwrap();
        });
        cases.push(case(format!("layout.json: {name}"), move || {
            let (st, _) = open(&p);
            if !st.active() {
                return Err("a bad layout file closed the project".into());
            }
            if let Some(l) = &st.net.layout {
                check_layout(l)?;
            }
            Ok(())
        }));
        cases.push(case(
            format!("Layout::parse: {name}"),
            move || match Layout::parse(text.as_bytes()) {
                Some(l) => check_layout(&l),
                None => Ok(()),
            },
        ));
    }
    // the other files of a project: each parser refuses garbage
    let garbage: Vec<&[u8]> = vec![
        b"",
        b"{",
        b"[1,2,3]",
        b"\xff\xfe\x00",
        b"{\"format\":\"marionnet/treeview\",\"version\":3,\"rows\":7}",
    ];
    for (i, g) in garbage.into_iter().enumerate() {
        cases.push(case(
            format!("treeview/counters/xforest parsers: garbage {i}"),
            move || {
                let _ = treeview::of_text(g);
                let _ = counters::of_text(g);
                let _ = xforest::of_text(g);
                let _ = marionnet_core::dot::parse_plain(&String::from_utf8_lossy(g));
                Ok(())
            },
        ));
    }
    all_clean(cases);
}

/// A layout that is read is usable: finite coordinates, a positive finite zoom.
fn check_layout(l: &Layout) -> Result<(), String> {
    for (n, (x, y)) in &l.nodes {
        if !x.is_finite() || !y.is_finite() {
            return Err(format!("{n} at ({x}, {y})"));
        }
    }
    if let Some(v) = l.view {
        if !(v.zoom.is_finite() && v.zoom > 0.0 && v.cx.is_finite() && v.cy.is_finite()) {
            return Err(format!("view {v:?}"));
        }
    }
    Ok(())
}

// ---- 3. names ---------------------------------------------------------------------------------

fn weird_names() -> Vec<String> {
    vec![
        String::new(),
        " ".into(),
        "a".repeat(10_000),
        "é".repeat(5_000),
        "名前".into(),
        "☃".into(),
        "nul\u{0}byte".into(),
        "tab\there".into(),
        "new\nline".into(),
        "--option".into(),
        "-".into(),
        "a:b".into(),
        ":".into(),
        "../../etc/passwd".into(),
        "{b64}".into(),
        "{b64}!!!".into(),
        "\u{202e}rtl".into(),
        "\u{feff}bom".into(),
    ]
}

#[test]
fn weird_names_get_refusals_from_every_verb() {
    scratch();
    let dir = fresh_dir("names");
    let server = Arc::new(Server::new(State::new(Arc::new(Inventory::default()))).unwrap());
    let (r, _) = server.dispatch(&format!("new {}", dir.join("names.mar").display()));
    assert!(r.is_ok(), "{}", r.to_value());
    for l in [
        "add switch s1",
        "add hub h1",
        "connect c1 s1:port1 h1:port1 --crossover",
    ] {
        assert!(server.dispatch(l).0.is_ok(), "{l}");
    }
    // the verbs, with their argument shapes; {n} is replaced by each weird name
    let shapes = [
        "add switch {n}",
        "add {n} x1",
        "add hub h9 --{n}=1",
        "del {n}",
        "get {n}",
        "get s1 {n}",
        "set {n} label x",
        "set s1 {n} x",
        "set s1 label {n}",
        "set s1 port_no {n}",
        "rename s1 {n}",
        "rename {n} s2",
        "connect {n} s1:port2 h1:port2",
        "connect c9 {n} h1:port3",
        "connect c9 s1:{n} h1:port3",
        "connect c9 {n}:port2 h1:{n}",
        "can {n}",
        "ls --kind={n}",
        "ls --can={n}",
        "rc-get {n}",
        "rc-get s1 {n}",
        "rc-set {n} x",
        "rc-set s1 {n} --field={n}",
        "ifconfig {n}",
        "ifconfig-set {n} eth0 mtu 1500",
        "ifconfig-set s1 {n} mtu 1500",
        "defects {n}",
        "defects-set {n} port1 inward loss 1",
        "defects-set s1 {n} inward loss 1",
        "defects-set s1 port1 {n} loss 1",
        "defects-set s1 port1 inward {n} 1",
        "defects-set s1 port1 inward loss {n}",
        "defects-set c1 {n} loss 1",
        "history {n}",
        "history-start {n}",
        "history-del {n}",
        "history-set {n} comment x",
        "history-export {n} {n}",
        "log {n}",
        "log s1 --file={n}",
        "switch-info {n}",
        "switch-info s1 {n}",
        "start {n}",
        "stop {n}",
        "suspend {n}",
        "resume {n}",
        "poweroff {n}",
        "restart {n}",
        "wait {n} --state=on --timeout=0.05",
        "wait s1 --state={n} --timeout=0.05",
        "wait {n} --ready --timeout=0.05",
        "exec {n} true --timeout=0.05",
        "report {n} --timeout=0.05",
        "open {n}",
        "save-as {n}",
        "notifications --since={n}",
        "help {n}",
        "{n}",
        "{n} {n} {n}",
    ];
    let mut cases = vec![];
    for shape in shapes {
        for n in weird_names() {
            let line = shape.replace("{n}", &n);
            let s = server.clone();
            let shown: String = line.chars().take(60).collect();
            cases.push(case(format!("{shown:?}"), move || {
                let (r, _) = s.dispatch(&line);
                // well formed whatever it says
                let v = r.to_value();
                if !v.is_object() {
                    return Err(format!("reply {v}"));
                }
                Ok(())
            }));
        }
    }
    // set_field: no request line, any value
    for n in weird_names() {
        let s = server.clone();
        cases.push(case(
            format!(
                "set_field with {:?}",
                n.chars().take(20).collect::<String>()
            ),
            move || {
                for (name, field, value) in [
                    (n.as_str(), "label", "x"),
                    ("s1", n.as_str(), "x"),
                    ("s1", "label", n.as_str()),
                    ("s1", "name", n.as_str()),
                    ("s1", "port_no", n.as_str()),
                ] {
                    let _ = s.set_field(name, field, value).to_value();
                }
                // the label may take anything; it is put back
                let _ = s.set_field("s1", "label", "");
                Ok(())
            },
        ));
    }
    all_clean(cases);
    // the names the core takes for a component are well formed ones
    let st = server.lock();
    for n in &st.net.nodes {
        assert!(
            !n.name.is_empty()
                && n.name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
            "a component was made with the name {:?}",
            n.name.chars().take(40).collect::<String>()
        );
    }
}

#[test]
fn the_typed_operations_take_weird_names_and_numbers() {
    let mut cases = vec![];
    for n in weird_names() {
        cases.push(case(
            format!("api with {:?}", n.chars().take(20).collect::<String>()),
            move || {
                let mut st = state();
                let dir = fresh_dir("api");
                st.new_project(&dir.join("api.mar")).unwrap();
                st.net
                    .new_node(Kind::Switch, "s1", None)
                    .map_err(|e| format!("{e:?}"))?;
                marionnet_core::api::set_position(&mut st, &n, 1.0, 2.0);
                marionnet_core::api::set_positions(&mut st, &[(n.clone(), 1.0, 2.0)]);
                let _ = marionnet_core::api::remove_document(&mut st, &n);
                let _ = marionnet_core::api::document_path(&st, &n);
                let _ = marionnet_core::api::import_document(&mut st, Path::new(&n));
                let _ = marionnet_core::wiring::free_ports(&st.net, &n);
                let _ = marionnet_core::wiring::recommended_crossover(&st.net, &n, "s1");
                if st
                    .net
                    .layout
                    .as_ref()
                    .is_some_and(|l| l.nodes.contains_key(&n))
                {
                    return Err("a position was kept for a component that does not exist".into());
                }
                st.close();
                Ok(())
            },
        ));
    }
    // numbers that are not numbers: nothing stored, nothing written
    cases.push(case("non-finite positions and view", || {
        let mut st = state();
        let dir = fresh_dir("api-numbers");
        let p = dir.join("n.mar");
        st.new_project(&p).unwrap();
        st.net
            .new_node(Kind::Switch, "s1", None)
            .map_err(|e| format!("{e:?}"))?;
        marionnet_core::api::set_position(&mut st, "s1", 5.0, 6.0);
        for (x, y) in [
            (f64::NAN, 1.0),
            (1.0, f64::INFINITY),
            (f64::NEG_INFINITY, f64::NAN),
        ] {
            marionnet_core::api::set_position(&mut st, "s1", x, y);
            marionnet_core::api::set_positions(&mut st, &[("s1".into(), x, y)]);
        }
        for v in [
            View {
                zoom: f64::NAN,
                cx: 0.0,
                cy: 0.0,
            },
            View {
                zoom: 0.0,
                cx: 0.0,
                cy: 0.0,
            },
            View {
                zoom: -1.0,
                cx: 0.0,
                cy: 0.0,
            },
            View {
                zoom: 1.0,
                cx: f64::INFINITY,
                cy: 0.0,
            },
        ] {
            marionnet_core::api::set_view(&mut st, v);
        }
        marionnet_core::api::set_dot_options(&mut st, "TB", f64::NAN, false);
        let l = st.net.layout.clone().ok_or("no layout")?;
        check_layout(&l)?;
        if l.nodes.get("s1") != Some(&(5.0, 6.0)) {
            return Err(format!("s1 moved to {:?}", l.nodes.get("s1")));
        }
        if !st.net.dot.nodesep.is_finite() {
            return Err("a NaN spacing was kept".into());
        }
        st.save_project(None).map_err(|e| e.0)?;
        st.close();
        let (st, _) = open(&p);
        check_layout(st.net.layout.as_ref().ok_or("no layout after reopening")?)
    }));
    all_clean(cases);
}
