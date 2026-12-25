// The project archive and its working directory.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The project archive (`.mar`) and the working directory it is unpacked into.
//!
//! Archives are made and unpacked by the system `tar`, with the oracle's exact arguments
//! (`tar -xSvzf <file> -C <dir>`, `tar -cSvzf <file> -C <dir> --exclude tmp
//! [--exclude states/<cow>…] <root>`): what a backend runs on the host is part of the
//! compatibility contract (observed by the differential suite), and `-S` keeps the copy-on-write
//! disk states sparse.

use super::marshal;
use super::{counters, fail, treeview, xforest, Error, Result};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The directories of a project root, in the oracle's order.
pub const SUBDIRS: [&str; 6] = [
    "classtest",
    "hostfs",
    "netmodel",
    "scripts",
    "states",
    "tmp",
];

/// The format version tag of a project (`<root>/version`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Version {
    /// The JSON format, the only one this port reads and writes.
    V3,
    /// `v0`, `v1`, `v2`: OCaml `Marshal` dumps, out of scope for this port.
    Legacy(String),
    /// A tag this binary does not know (e.g. `v4`), or no tag at all.
    Unknown(Option<String>),
}

/// The name of the root directory of an archive, derived from its file name as the oracle
/// does: basename, last extension removed, then every run of characters outside
/// `[a-zA-Z0-9]` replaced by one `_` (measured: `My Lab (v1).é.mar` → `My_Lab_v1_`,
/// `dots.in.name.mar` → `dots_in_name`, `a__b` → `a_b`). But for `tmp`, which [`create`] would
/// leave out: the oracle loses a project of that name.
pub fn root_basename_of(filename: &Path) -> String {
    let base = filename
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = match base.rfind('.') {
        // (`.mar` has no extension: it is all name)
        Some(i) if base[..i].contains(|c| c != '.') => base[..i].to_string(),
        _ => base,
    };
    let mut out = String::with_capacity(name.len());
    let mut in_run = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            in_run = false;
        } else if !in_run {
            out.push('_');
            in_run = true;
        }
    }
    if out == "tmp" {
        out.push('_');
    }
    out
}

/// The paths of an unpacked project (`<working dir>/<root>/…`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectPaths {
    pub root: PathBuf,
}

impl ProjectPaths {
    pub fn new(working_dir: &Path, root_basename: &str) -> Self {
        ProjectPaths {
            root: working_dir.join(root_basename),
        }
    }
    pub fn version_file(&self) -> PathBuf {
        self.root.join("version")
    }
    pub fn network(&self) -> PathBuf {
        self.root.join("netmodel/network.json")
    }
    pub fn dotoptions(&self) -> PathBuf {
        self.root.join("netmodel/dotoptions.json")
    }
    /// The positions of the GUI (`crate::layout`): inside `netmodel/`, never at the root.
    pub fn layout(&self) -> PathBuf {
        self.root.join("netmodel/layout.json")
    }
    pub fn states_dir(&self) -> PathBuf {
        self.root.join("states")
    }
    pub fn ifconfig(&self) -> PathBuf {
        self.root.join("states/ifconfig.json")
    }
    pub fn ifconfig_counters(&self) -> PathBuf {
        self.root.join("states/ifconfig-counters.json")
    }
    pub fn defects(&self) -> PathBuf {
        self.root.join("states/defects.json")
    }
    pub fn states_forest(&self) -> PathBuf {
        self.root.join("states/states-forest.json")
    }
    pub fn texts(&self) -> PathBuf {
        self.root.join("states/texts.json")
    }
    /// The data files of a v0–v2 project. They are removed before archiving, or an older
    /// binary would open them (stale) instead of refusing the v3 project.
    pub fn legacy_data_files(&self) -> Vec<PathBuf> {
        let s = self.states_dir();
        vec![
            self.root.join("netmodel/network.xml"),
            self.root.join("netmodel/dotoptions.marshal"),
            s.join("states-forest"),
            s.join("ifconfig"),
            s.join("ifconfig-counters"),
            s.join("defects"),
            s.join("texts"),
            s.join("ports"),
            s.join("ports-counters"),
        ]
    }

    /// Create the skeleton of a new project (root and subdirectories, mode 0755).
    pub fn create_skeleton(&self) -> Result<()> {
        for d in std::iter::once(self.root.clone()).chain(SUBDIRS.iter().map(|s| self.root.join(s)))
        {
            fs::create_dir_all(&d).map_err(|e| io_error(&d, e))?;
        }
        Ok(())
    }

    /// The version of the project, from `<root>/version` (no newline expected, but a trailing
    /// newline is tolerated). Without a version file, a project carrying
    /// `states/ifconfig.json` is a v3 one, as the oracle infers.
    pub fn version(&self) -> Version {
        match fs::read_to_string(self.version_file()) {
            Ok(tag) => match tag.trim_end_matches('\n') {
                "v3" => Version::V3,
                t @ ("v0" | "v1" | "v2") => Version::Legacy(t.to_string()),
                t => Version::Unknown(Some(t.to_string())),
            },
            Err(_) if self.ifconfig().exists() => Version::V3,
            Err(_) => self.version_of_legacy_files(),
        }
    }
}

impl ProjectPaths {
    /// The oracle's `try_to_understand_in_which_project_version_we_are`, for a project
    /// without a version file: `states/ifconfig` is v2; `states/ports` is v0 or v1, told
    /// apart by the order of the column headers in its first 250 bytes.
    fn version_of_legacy_files(&self) -> Version {
        if self.states_dir().join("ifconfig").exists() {
            return Version::Legacy("v2".into());
        }
        let Ok(b) = fs::read(self.states_dir().join("ports")) else {
            return Version::Unknown(None);
        };
        let head = String::from_utf8_lossy(&b[..b.len().min(250)]).into_owned();
        let in_order = |words: &[&str]| {
            let mut at = 0;
            words.iter().all(|w| match head[at..].find(w) {
                Some(i) => {
                    at += i + w.len();
                    true
                }
                None => false,
            })
        };
        if in_order(&[
            "IPv6 address",
            "IPv4 netmask",
            "IPv4 address",
            "MAC address",
            "MTU",
            "Type",
            "Name",
        ]) {
            Version::Legacy("v0".into())
        } else if in_order(&[
            "IPv6 gateway",
            "IPv6 address",
            "IPv4 gateway",
            "IPv4 address",
            "MAC address",
            "MTU",
            "Type",
        ]) {
            Version::Legacy("v1".into())
        } else {
            Version::Unknown(None)
        }
    }
}

fn io_error(p: &Path, e: std::io::Error) -> Error {
    Error(format!("{}: {e}", p.display()))
}

/// Every JSON document of a v3 project.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Documents {
    pub network: xforest::Forest,
    pub dotoptions: xforest::Forest,
    pub ifconfig: treeview::Document,
    pub ifconfig_counters: counters::Counters,
    pub defects: treeview::Document,
    pub states_forest: treeview::Document,
    pub texts: treeview::Document,
}

fn read(p: &Path) -> Result<Vec<u8>> {
    fs::read(p).map_err(|e| io_error(p, e))
}

fn write(p: &Path, text: &str) -> Result<()> {
    fs::write(p, text).map_err(|e| io_error(p, e))
}

fn named<T>(p: &Path, r: Result<T>) -> Result<T> {
    r.map_err(|e| Error(format!("{}: {}", p.display(), e.0)))
}

impl Documents {
    pub fn load(paths: &ProjectPaths) -> Result<Documents> {
        match paths.version() {
            Version::V3 => {}
            Version::Legacy(t) if t == "v1" || t == "v2" => {
                return Documents::load_marshal(paths, &t)
            }
            Version::Legacy(t) => {
                return fail(format!(
                    "project version {t} (Marionnet 0.90) is not supported: open it with the \
                     original Marionnet and save it once, then open it here"
                ))
            }
            Version::Unknown(t) => {
                return fail(format!(
                    "unsupported project version ({})",
                    t.unwrap_or_else(|| "no version file".into())
                ))
            }
        }
        let tv = |p: PathBuf| named(&p, read(&p).and_then(|b| treeview::of_text(&b)));
        let xf = |p: PathBuf| named(&p, read(&p).and_then(|b| xforest::of_text(&b)));
        Ok(Documents {
            network: xf(paths.network())?,
            dotoptions: xf(paths.dotoptions())?,
            ifconfig: tv(paths.ifconfig())?,
            ifconfig_counters: {
                let p = paths.ifconfig_counters();
                named(&p, read(&p).and_then(|b| counters::of_text(&b)))?
            },
            defects: tv(paths.defects())?,
            states_forest: tv(paths.states_forest())?,
            texts: tv(paths.texts())?,
        })
    }

    /// The documents of a v1 or v2 project, from its `Marshal` files (as the oracle reads
    /// them: a treeview that cannot be read is empty, the network must be read). `states/ports`
    /// and `states/ports-counters` are the v1 names of `ifconfig` and its counters.
    pub fn load_marshal(paths: &ProjectPaths, version: &str) -> Result<Documents> {
        let value = |p: &Path| read(p).and_then(|b| marshal::read(&b));
        let xf = |p: PathBuf| named(&p, value(&p).and_then(|v| marshal::xforest_of(&v)));
        let tv = |p: PathBuf| {
            value(&p)
                .and_then(|v| marshal::treeview_of(&v))
                .unwrap_or_default()
        };
        let s = paths.states_dir();
        let (ifconfig, counters) = if version == "v1" {
            (s.join("ports"), s.join("ports-counters"))
        } else {
            (s.join("ifconfig"), s.join("ifconfig-counters"))
        };
        Ok(Documents {
            network: xf(paths.root.join("netmodel/network.xml"))?,
            dotoptions: xf(paths.root.join("netmodel/dotoptions.marshal")).unwrap_or_default(),
            ifconfig: tv(ifconfig),
            ifconfig_counters: value(&counters)
                .and_then(|v| marshal::counters_of(&v))
                .unwrap_or_default(),
            defects: tv(s.join("defects")),
            states_forest: tv(s.join("states-forest")),
            texts: tv(s.join("texts")),
        })
    }

    /// Write every document, the version tag (`v3`, no newline), and remove the legacy data
    /// files a project opened in an older format may still carry.
    pub fn save(&self, paths: &ProjectPaths) -> Result<()> {
        for d in ["netmodel", "states"] {
            let p = paths.root.join(d);
            fs::create_dir_all(&p).map_err(|e| io_error(&p, e))?;
        }
        write(&paths.network(), &xforest::to_text(&self.network))?;
        write(&paths.dotoptions(), &xforest::to_text(&self.dotoptions))?;
        write(&paths.ifconfig(), &treeview::to_text(&self.ifconfig))?;
        write(
            &paths.ifconfig_counters(),
            &counters::to_text(&self.ifconfig_counters),
        )?;
        write(&paths.defects(), &treeview::to_text(&self.defects))?;
        write(
            &paths.states_forest(),
            &treeview::to_text(&self.states_forest),
        )?;
        write(&paths.texts(), &treeview::to_text(&self.texts))?;
        write(&paths.version_file(), "v3")?;
        for f in paths.legacy_data_files() {
            if f.exists() {
                fs::remove_file(&f).map_err(|e| io_error(&f, e))?;
            }
        }
        Ok(())
    }
}

/// `tar`, and what it complains of when it fails. A Ctrl+C in the terminal is for Marionnet, which
/// ends when the project is written, and not for `tar`: the file would be left half done.
fn tar(args: &[String]) -> std::result::Result<(), String> {
    let st = Command::new("tar")
        .args(args)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("tar: {e}"))?;
    if st.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&st.stderr).trim().to_string())
    }
}

fn run_tar(args: &[String]) -> Result<()> {
    tar(args).map_err(|e| Error(format!("`tar {}` failed: {e}", args.join(" "))))
}

/// A project just unpacked in `working_dir` is made of files and folders of its own, down to
/// the folder each machine shares. A link there would be followed: a machine of a project that
/// someone else made would share a folder of this computer, and a save would write over a file
/// of it; a pipe would be read for ever. Below, what a guest's root left is the guest's
/// (`uml::guest_file`).
pub fn only_its_own(working_dir: &Path) -> Result<()> {
    fn look(dir: &Path, depth: u32) -> Result<()> {
        for e in fs::read_dir(dir).map_err(|e| io_error(dir, e))?.flatten() {
            let p = e.path();
            let t = e.file_type().map_err(|e| io_error(&p, e))?;
            if t.is_dir() && depth > 0 {
                look(&p, depth - 1)?;
            } else if !t.is_dir() && !t.is_file() {
                return fail(
                    "The project has a link, or a special file, in the place of a file or a folder \
                     of its own. Marionnet never makes one, and it could lead to other files of \
                     this computer.",
                );
            }
        }
        Ok(())
    }
    look(working_dir, 2)
}

/// Unpack `archive` into `working_dir` and return the root directory's name, refusing an
/// archive that does not hold exactly one root made of the expected entries.
pub fn extract(archive: &Path, working_dir: &Path) -> Result<String> {
    run_tar(&[
        "-xSvzf".into(),
        archive.display().to_string(),
        "-C".into(),
        working_dir.display().to_string(),
    ])?;
    only_its_own(working_dir)?;
    let entries: Vec<String> = fs::read_dir(working_dir)
        .map_err(|e| io_error(working_dir, e))?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let [root] = entries.as_slice() else {
        return fail("no rootname found in the project directory.");
    };
    let allowed: Vec<&str> = std::iter::once("version").chain(SUBDIRS).collect();
    let content: Vec<String> = fs::read_dir(working_dir.join(root))
        .map_err(|e| io_error(working_dir, e))?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    if !content.iter().all(|c| allowed.contains(&c.as_str())) {
        return fail("no expected content in the project root directory.");
    }
    Ok(root.clone())
}

/// (Re)write `archive` from `<working_dir>/<root>`, leaving out `tmp` and the given disk
/// states of `states/` (those the history does not keep). `Some`: it is whole, but for some
/// files that could not be read, with `tar`'s words. When it cannot be written (a full disk, a
/// quota, a folder that is not there), what it was before the save is what it is.
pub fn create(
    archive: &Path,
    working_dir: &Path,
    root: &str,
    excluded_states: &[String],
) -> Result<Option<String>> {
    let mut args = vec![
        "-cSvzf".to_string(),
        archive.display().to_string(),
        "-C".into(),
        working_dir.display().to_string(),
    ];
    args.push("--exclude".into());
    args.push("tmp".into());
    for s in excluded_states {
        args.push("--exclude".into());
        args.push(format!("states/{s}"));
    }
    args.push(root.to_string());
    let write = || match tar(&args) {
        Ok(()) => keep(archive).map(|()| None),
        // (a truncated archive cannot be listed to its end)
        Err(e) if tar(&["-tzf".into(), archive.display().to_string()]).is_ok() => Ok(Some(e)),
        // the first line is the cause, the others its consequences (and the archive is known)
        Err(e) => {
            let cause = e.lines().next().unwrap_or("tar failed");
            let of_the_archive = format!(": {}: ", archive.display());
            let why = cause.split_once(&of_the_archive).map(|(_, why)| why);
            Err(why.unwrap_or(cause).to_string())
        }
    };
    // the file itself, where the name is a link to it
    let file = fs::canonicalize(archive).unwrap_or_else(|_| archive.to_path_buf());
    let written = if file.is_file() {
        write_beside(&file, write).or_else(|e| write_over(&file, working_dir, write, e))
    } else if file.exists() {
        // (a pipe would be written when somebody reads it, a device would keep nothing)
        Err("it is not a file".into())
    } else {
        // (what the name leads to, where it is a link to a file that was not there)
        write().inspect_err(|_| drop(fs::canonicalize(&file).and_then(fs::remove_file)))
    };
    written.map_err(|e| Error(format!("{} cannot be written ({e})", archive.display())))
}

/// An archive written: `tar`'s words on what it left out, or why it is not there.
type Written = std::result::Result<Option<String>, String>;

/// Have a file that was just written on the disk. Otherwise a computer that goes off in the next
/// half a minute leaves an empty one, and what the project was before is deleted right after.
fn keep(file: &Path) -> std::result::Result<(), String> {
    // (a file system that cannot do it says so with other errors)
    let lost = [libc::EIO, libc::ENOSPC, libc::EDQUOT];
    let file = fs::OpenOptions::new().write(true).open(file);
    match file.and_then(|f| f.sync_all()) {
        Err(e) if e.raw_os_error().is_some_and(|n| lost.contains(&n)) => Err(e.to_string()),
        _ => Ok(()),
    }
}

/// What a file was while it is written anew: its name, this, and the number of the process.
const BEFORE: &str = ".before-";

/// What `file` was before a save that did not end (Marionnet was killed, the computer went off),
/// if it is still beside it.
pub fn before_its_last_save(file: &Path) -> Option<PathBuf> {
    let file = fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    let mut start = file.file_name()?.to_os_string();
    start.push(BEFORE);
    let of_a_process = |e: &fs::DirEntry| {
        let name = e.file_name();
        let number = name.as_bytes().strip_prefix(start.as_bytes());
        number.is_some_and(|n| !n.is_empty() && n.iter().all(u8::is_ascii_digit))
    };
    let all = fs::read_dir(file.parent()?).ok()?.flatten();
    let last = all
        .filter(of_a_process)
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
    last.map(|e| e.path())
}

/// Write `file` anew; what it was waits beside it, and comes back if that fails.
fn write_beside(file: &Path, write: impl Fn() -> Written) -> Written {
    let mut aside = file.to_path_buf().into_os_string();
    aside.push(format!("{BEFORE}{}", std::process::id()));
    let mode = fs::metadata(file).map(|m| m.permissions());
    fs::rename(file, &aside).map_err(|e| e.to_string())?;
    let written = write();
    if written.is_ok() {
        let _ = mode.and_then(|m| fs::set_permissions(file, m));
        let _ = fs::remove_file(&aside);
    } else {
        let _ = fs::rename(&aside, file);
    }
    written
}

/// The same without room for the two of them there (`why`: a full disk, a quota): what the
/// file was waits in the project's temporary folder.
fn write_over(file: &Path, dir: &Path, write: impl Fn() -> Written, why: String) -> Written {
    // (`tar` would leave it as it is, and it would pass for the new one)
    let writable = fs::OpenOptions::new().write(true).open(file);
    writable.map_err(|e| e.to_string())?;
    let copy = dir.join("previous.mar");
    let written = match fs::copy(file, &copy) {
        Ok(_) => write().inspect_err(|_| drop(fs::copy(&copy, file))),
        Err(_) => Err(why),
    };
    let _ = fs::remove_file(&copy);
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persist::treeview::{Item, Row};
    use crate::persist::xforest::Tree;

    #[test]
    fn root_names_as_the_oracle() {
        for (f, r) in [
            ("plain.mar", "plain"),
            ("My Lab (v1).é.mar", "My_Lab_v1_"),
            ("dots.in.name.mar", "dots_in_name"),
            ("noext", "noext"),
            ("a__b-c.mar", "a_b_c"),
            (".mar", "_mar"),
            ("a..mar", "a_"),
            ("tmp.mar", "tmp_"),
        ] {
            assert_eq!(root_basename_of(Path::new(f)), r, "{f}");
        }
    }

    #[test]
    fn save_create_extract_load() {
        let tmp = tempfile::tempdir().unwrap();
        let wd = tmp.path().join("wd");
        fs::create_dir(&wd).unwrap();
        let paths = ProjectPaths::new(&wd, "lab");
        paths.create_skeleton().unwrap();
        fs::write(paths.root.join("netmodel/network.xml"), b"legacy").unwrap();
        fs::write(paths.root.join("tmp/sketch.dot"), b"x").unwrap();
        fs::write(paths.states_dir().join("1-2-3.cow"), b"old").unwrap();
        let docs = Documents {
            network: vec![Tree::new("network").with_attr("name", "lab")],
            dotoptions: vec![Tree::new("dotoptions").with_attr("iconsize", "large")],
            ifconfig: treeview::Document {
                next_identifier: 1,
                rows: vec![Row {
                    fields: vec![("Name".into(), Item::String("m1".into()))],
                    children: vec![],
                }],
            },
            ..Default::default()
        };
        docs.save(&paths).unwrap();
        assert!(
            !paths.root.join("netmodel/network.xml").exists(),
            "legacy file kept"
        );
        let archive = tmp.path().join("lab.mar");
        create(&archive, &wd, "lab", &["1-2-3.cow".to_string()]).unwrap();
        let wd2 = tmp.path().join("wd2");
        fs::create_dir(&wd2).unwrap();
        let root = extract(&archive, &wd2).unwrap();
        assert_eq!(root, "lab");
        let p2 = ProjectPaths::new(&wd2, &root);
        assert!(!p2.root.join("tmp").exists() && !p2.states_dir().join("1-2-3.cow").exists());
        assert_eq!(p2.version(), Version::V3);
        assert_eq!(Documents::load(&p2).unwrap(), docs);
    }

    #[test]
    fn refusals() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("a/surprise")).unwrap();
        let archive = tmp.path().join("x.mar");
        create(&archive, &src, "a", &[]).unwrap();
        let wd = tmp.path().join("wd");
        fs::create_dir(&wd).unwrap();
        assert_eq!(
            extract(&archive, &wd).unwrap_err().0,
            "no expected content in the project root directory."
        );
        let p = ProjectPaths::new(&wd, "a");
        fs::write(p.version_file(), "v4").unwrap();
        assert_eq!(p.version(), Version::Unknown(Some("v4".into())));
        // v2: read from its Marshal files (none here: the network is what must be there)
        fs::write(p.version_file(), "v2").unwrap();
        assert!(Documents::load(&p).unwrap_err().0.contains("network.xml"));
        // v0 (Marionnet 0.90): refused, with the way out
        fs::write(p.version_file(), "v0").unwrap();
        assert!(Documents::load(&p).unwrap_err().0.contains("not supported"));
    }
}
