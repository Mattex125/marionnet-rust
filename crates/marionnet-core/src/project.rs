// The session state: the open project, its working directory, its notifications.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Ported from the oracle's `state.ml` (project lifecycle) and `script_mode.ml` (the
//! notifications a GUI would have shown as dialogs). A project lives unpacked in a fresh
//! working directory `$MARIONNET_TMPDIR/marionnet-<n>.dir/<root>/`; `save` writes every
//! document there and re-creates the archive with `tar`.

use crate::history::preorder;
use crate::inventory::Inventory;
use crate::model::{temporary_directories, why_not_temporary, Network, Severity};
use crate::ocaml::{self, now, Rng};
use crate::persist::{counters, mar, treeview as ptv, xforest};
use crate::treeview::Row;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct NotifItem {
    pub summary: String,
    pub detail: String,
    pub severity: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Notification {
    pub seq: i64,
    pub time: f64,
    pub kind: &'static str,
    pub title: String,
    pub body: String,
    pub items: Vec<NotifItem>,
}

#[derive(Default)]
pub struct Notifications {
    pub list: Vec<Notification>,
    pub last_seq: i64,
}

impl Notifications {
    /// How many are kept, as in the oracle: the last ones.
    const CAPACITY: usize = 200;

    pub fn push(&mut self, kind: &'static str, title: &str, body: &str, items: Vec<NotifItem>) {
        self.last_seq += 1;
        self.list.push(Notification {
            seq: self.last_seq,
            time: now(),
            kind,
            title: title.into(),
            body: body.into(),
            items,
        });
        if self.list.len() > Self::CAPACITY {
            self.list.remove(0);
        }
    }
    pub fn since(&self, seq: i64) -> Vec<Notification> {
        self.list.iter().filter(|n| n.seq > seq).cloned().collect()
    }
    pub fn clear(&mut self) {
        self.list.clear();
    }
}

/// A save that could not complete: the oracle's words (`Printexc.to_string` of the exception).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct SaveError(pub String);

pub struct State {
    pub net: Network,
    pub filename: Option<PathBuf>,
    pub root_basename: Option<String>,
    pub working_dir: Option<PathBuf>,
    pub dirty: bool,
    /// The four tables when the project was last saved, or opened.
    registered: Option<Tables>,
    pub notes: Notifications,
    pub inv: Arc<Inventory>,
    rng: Rng,
    /// A counter that nobody uses any more, which every project has nevertheless.
    obsolete_mac: i64,
    /// The processes of the simulation (absent in a state built without a runtime).
    pub sim: Option<crate::life::SimState>,
    /// What makes its work recoverable should it die (see [`crate::recovery`]).
    pub(crate) keeper: crate::recovery::Keeper,
    /// The subscribers of the session's events (see [`crate::events`]).
    pub events: Arc<crate::events::EventBus>,
    /// What was last published to them.
    pub(crate) published: crate::events::Snapshot,
    /// Bumped at every publication (the `revision` of `ModelChanged`).
    pub revision: u64,
}

/// What is left of a project whose file could not be unpacked: its name.
pub const NOT_LOADED: &str = "the project was not loaded";

/// The rows of the interfaces, of the defects, of the history and of the documents.
type Tables = [Vec<Row>; 4];

fn well_formed_body(filename: &Path) -> String {
    let before = mar::before_its_last_save(filename).map(|before| {
        format!(
            "\n\nThe last time it was saved, the save did not end. The project as it was before is \
             beside it:\n<tt><small>{}</small></tt>\nTo have it back, give it the name of the first.",
            crate::host::markup_escape(&before.display().to_string())
        )
    });
    format!(
        "<tt><small>{}</small></tt>\n\nPlease ensure that the file be well-formed.{}",
        filename.display(),
        before.unwrap_or_default()
    )
}

fn nothing_to_save() -> SaveError {
    SaveError(format!("{NOT_LOADED}: there is nothing to save"))
}

/// Why `tar` could not unpack a file, when it is not the fault of the file.
fn why_not_unpacked(file: &Path, dir: &Path) -> Option<String> {
    if !file.is_file() && file.exists() {
        return Some(format!("{} is not a file.", file.display()));
    }
    if let Err(e) = std::fs::File::open(file) {
        return Some(format!("{} cannot be read ({e}).", file.display()));
    }
    let room = std::fs::write(dir.join("room"), [1; 65536]);
    let why = room.err()?;
    Some(format!("{} cannot hold it ({why}).", dir.display()))
}

impl State {
    pub fn new(inv: Arc<Inventory>) -> State {
        let mut rng = Rng::new();
        State {
            net: Network::new(inv.clone()),
            filename: None,
            root_basename: None,
            working_dir: None,
            dirty: true,
            registered: None,
            notes: Notifications::default(),
            inv,
            obsolete_mac: rng.int(256 * 256 * 256) as i64,
            rng,
            sim: None,
            keeper: Default::default(),
            events: Arc::default(),
            published: crate::events::Snapshot::default(),
            revision: 0,
        }
    }

    /// Look again at what is installed.
    pub fn look_again(&mut self) {
        if let Some(inv) = self.inv.again() {
            self.inv = Arc::new(inv);
            self.net.inv = self.inv.clone();
        }
    }

    pub fn active(&self) -> bool {
        self.filename.is_some()
    }

    pub fn runnable(&self) -> bool {
        self.active() && !self.net.nodes.is_empty()
    }

    /// `project_already_saved`: nothing was edited, and the tables are as they were when the
    /// project was saved or opened. A machine that starts adds a disk state to the history, and
    /// an exam adds documents: the project is to be saved again.
    pub fn saved(&self) -> bool {
        let now = self.net.tables();
        let as_saved = |then: &Tables| then.iter().zip(now).all(|(then, now)| *then == now.rows);
        self.active() && !self.dirty && self.registered.as_ref().is_some_and(as_saved)
    }

    /// What goes with the changes, for whoever is about to discard them: what was done inside
    /// the guests that have run since the project was saved or opened, and the documents added.
    pub fn what_discarding_loses(&self) -> Option<String> {
        let none = Tables::default();
        let [.., disks, documents] = self.registered.as_ref().unwrap_or(&none);
        let kept: HashSet<&str> = preorder(disks).iter().map(|r| r.id.as_str()).collect();
        // (a component has the disk of its filesystem, and under it one for each time it ran)
        let new_ones = |first: &&Row| {
            let mut states = preorder(&first.children).into_iter();
            states.any(|r| !kept.contains(r.id.as_str()))
        };
        let ran = self.net.history.rows.iter().filter(new_ones);
        let ran: Vec<&str> = ran.filter_map(Row::name).collect();
        let names = match &ran[..] {
            [] => None,
            [one] => Some(one.to_string()),
            [some @ .., last] if some.len() < 4 => Some(format!("{} and {last}", some.join(", "))),
            [some @ .., _, _] => {
                let others = ran.len() - 3;
                Some(format!("{} and {others} others", some[..3].join(", ")))
            }
        };
        let inside = names.map(|n| format!("what was done inside {n} since the last save"));
        let added = |d: &&Row| !documents.iter().any(|k| k.id == d.id);
        let papers = match self.net.documents.rows.iter().filter(added).count() {
            0 => None,
            1 => Some("a new document".to_string()),
            n => Some(format!("{n} new documents")),
        };
        let lost: Vec<String> = inside.into_iter().chain(papers).collect();
        (!lost.is_empty()).then(|| format!("Discarding them loses {}.", lost.join(", and ")))
    }

    pub fn changed(&mut self) {
        self.dirty = true;
    }

    /// `register_state_after_save_or_open`.
    fn register(&mut self) {
        self.dirty = false;
        self.registered = Some(self.net.tables().map(|t| t.rows.clone()));
    }

    /// Is there a project to work on? Not after a file that could not be unpacked: the project
    /// has its name, and nothing else (as in the oracle).
    pub fn loaded(&self) -> bool {
        self.active() && self.root_basename.is_some()
    }

    pub fn root_pathname(&self) -> Option<PathBuf> {
        match (&self.working_dir, &self.root_basename) {
            (Some(w), Some(r)) => Some(w.join(r)),
            _ => None,
        }
    }

    /// The working directory of a project, in the first temporary folder that will take it. When
    /// that is not the first of them the user is told, once; why, when there is none.
    fn create_working_directory(&mut self) -> Result<PathBuf, String> {
        let mut refused = vec![];
        for parent in temporary_directories() {
            let made = match why_not_temporary(&parent) {
                None => self.new_directory(&parent).map_err(|e| e.to_string()),
                Some(why) => Err(why),
            };
            match made {
                Ok(d) => {
                    self.keeper.begin(&d);
                    self.tell_of_another_folder(&refused, &parent);
                    self.working_dir = Some(d.clone());
                    return Ok(d);
                }
                Err(why) => refused.push(format!("{}: {why}", parent.display())),
            }
        }
        refused.dedup();
        Err(refused.join("\n"))
    }

    /// `UnixExtra.temp_dir`.
    fn new_directory(&mut self, parent: &Path) -> std::io::Result<PathBuf> {
        use std::os::unix::fs::PermissionsExt;
        loop {
            let d = parent.join(format!("marionnet-{}.dir", self.rng.int(1_000_000_000)));
            match std::fs::create_dir(&d) {
                Ok(()) => {
                    let mode = std::fs::Permissions::from_mode(0o755);
                    let _ = std::fs::set_permissions(&d, mode);
                    return Ok(d);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
    }

    fn tell_of_another_folder(&mut self, refused: &[String], used: &Path) {
        let title = "Another temporary folder is used";
        let body = format!(
            "{}\n\nThe project is unpacked in {} instead.",
            crate::host::markup_escape(&refused.join("\n")),
            crate::host::markup_escape(&used.display().to_string())
        );
        let mut told = self.notes.list.iter();
        if !refused.is_empty() && !told.any(|n| n.title == title && n.body == body) {
            self.notes.push("warning", title, &body, vec![]);
        }
    }

    fn point_network_at_root(&mut self) {
        self.net.working_dir = self.working_dir.clone().unwrap_or_default();
        self.net.root = self.root_pathname().unwrap_or_default();
    }

    pub fn close(&mut self) {
        if !self.active() {
            return;
        }
        crate::life::destroy_everything(self);
        self.net.reset();
        self.filename = None;
        self.root_basename = None;
        self.registered = None;
        self.remove_working_directory();
        self.point_network_at_root();
    }

    /// `reset_and_remove_the_project_working_directory`.
    fn remove_working_directory(&mut self) {
        if let Some(w) = self.working_dir.take() {
            self.keeper.forget();
            crate::uml::reopen(&w);
            crate::uml::system(&format!(
                "rm -rf {}",
                crate::uml::quote(&w.display().to_string())
            ));
            self.keeper.end();
        }
    }

    /// `new`: an empty project, unsaved.
    pub fn new_project(&mut self, filename: &Path) -> Result<(), String> {
        self.close();
        self.net.reset();
        let wd = self.create_working_directory()?;
        let base = mar::root_basename_of(filename);
        if let Err(e) = mar::ProjectPaths::new(&wd, &base).create_skeleton() {
            self.remove_working_directory();
            return Err(e.0);
        }
        self.filename = Some(filename.to_path_buf());
        self.root_basename = Some(base);
        self.point_network_at_root();
        self.dirty = true;
        self.keep_recoverable();
        Ok(())
    }

    /// `open`: unpack, read the treeviews (silently tolerant), rebuild the network (a failure
    /// there closes the project), then the drawing options.
    pub fn open_project(&mut self, filename: &Path) {
        self.close();
        let pwd = match self.create_working_directory() {
            Ok(d) => d,
            Err(why) => {
                let body = format!("There is no folder to unpack it in:\n{why}");
                let body = crate::host::markup_escape(&body);
                self.notes
                    .push("error", "Failed loading the project", &body, vec![]);
                return;
            }
        };
        self.filename = Some(filename.to_path_buf());
        self.dirty = true;
        // extraction
        let untar = || {
            std::process::Command::new("tar")
                .arg("-xSvzf")
                .arg(filename)
                .arg("-C")
                .arg(&pwd)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
        };
        // (it would wait for ever for what may come out of a pipe)
        if !filename.is_file() || !matches!(untar(), Ok(s) if s.success()) {
            let body = match why_not_unpacked(filename, &pwd) {
                Some(why) => crate::host::markup_escape(&why),
                None => well_formed_body(filename),
            };
            self.remove_working_directory();
            self.notes
                .push("error", "Failed loading the project", &body, vec![]);
            return;
        }
        if let Err(e) = mar::only_its_own(&pwd) {
            self.close();
            self.notes
                .push("error", "Failed loading the project", &e.0, vec![]);
            return;
        }
        let entries: Vec<String> = std::fs::read_dir(&pwd)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        let root_ok = match entries.as_slice() {
            [r] => {
                let allowed: Vec<&str> = std::iter::once("version").chain(mar::SUBDIRS).collect();
                std::fs::read_dir(pwd.join(r))
                    .map(|rd| {
                        rd.flatten()
                            .all(|e| allowed.contains(&e.file_name().to_string_lossy().as_ref()))
                    })
                    .unwrap_or(false)
                    .then(|| r.clone())
            }
            _ => None,
        };
        let Some(root) = root_ok else {
            self.close();
            self.notes.push(
                "error",
                "Failed loading the project",
                &well_formed_body(filename),
                vec![],
            );
            return;
        };
        self.root_basename = Some(root.clone());
        self.point_network_at_root();
        let paths = mar::ProjectPaths::new(&pwd, &root);
        let _ = std::fs::create_dir_all(paths.root.join("tmp"));
        // the version: an older one (Marshal files) is read, and saved as v3
        let legacy = match paths.version() {
            mar::Version::Legacy(t) => Some(t),
            _ => None,
        };
        if legacy.is_some() {
            self.notes.push(
                "warning",
                "Project in old file format",
                "This project will be automatically converted in a format not compatible with previous versions of this software. If you want to preserve compatibility, don't save it or save it with another name.",
                vec![],
            );
        }
        let files = ProjectFiles::of(&paths, legacy.as_deref());
        // treeviews: each one on its own; one that cannot be read is empty, and the user is told
        // (the oracle does it for that of the interfaces only, and only when it is not there)
        self.net.reset();
        let mut rng = Rng::new();
        let mut unread: Vec<String> = vec![];
        let mut tv = |what: &str, p: &Path| -> Option<ptv::Document> {
            let content = std::fs::read(p).map_err(|e| e.to_string());
            let read = content.and_then(|b| {
                let read = match legacy {
                    Some(_) => crate::persist::marshal::read(&b)
                        .and_then(|v| crate::persist::marshal::treeview_of(&v)),
                    None => ptv::of_text(&b),
                };
                read.map_err(|e| e.0)
            });
            // (the oldest formats do not have them all)
            let expected = legacy.is_none() || p.exists();
            let name = p.strip_prefix(&paths.root).unwrap_or(p).display();
            match read {
                Err(e) if expected => unread.push(format!("- {what} ({name}: {e})")),
                Err(_) => {}
                Ok(d) => return Some(d),
            }
            None
        };
        if let Some(d) = tv("the settings of the interfaces", &files.ifconfig) {
            self.net.ifconfig.load_document(&d, &mut rng);
            if let Some(c) = std::fs::read(&files.ifconfig_counters)
                .ok()
                .and_then(|b| match legacy {
                    Some(_) => crate::persist::marshal::read(&b)
                        .and_then(|v| crate::persist::marshal::counters_of(&v))
                        .ok(),
                    None => counters::of_text(&b).ok(),
                })
            {
                self.net.ifconfig.next_ipv4 = c.next_ipv4_address_as_int;
                self.net.ifconfig.next_ipv6 = c.next_ipv6_address_as_int;
            }
        }
        if let Some(d) = tv("the saved disks of the machines", &files.states_forest) {
            self.net.history.load_document(&d, &mut rng);
        }
        if let Some(d) = tv("the defects of the cables", &files.defects) {
            self.net.defects.load_document(&d, &mut rng);
        }
        if let Some(d) = tv("the documents", &files.texts) {
            self.net.documents.load_document(&d, &mut rng);
        }
        let xf = |b: &[u8]| match legacy {
            Some(_) => crate::persist::marshal::read(b)
                .and_then(|v| crate::persist::marshal::xforest_of(&v)),
            None => xforest::of_text(b),
        };
        // network
        let forest = std::fs::read(&files.network)
            .map_err(|e| {
                format!(
                    "Sys_error({})",
                    ocaml::q(&format!("{}: {e}", files.network.display()))
                )
            })
            .and_then(|b| xf(&b).map_err(|e| format!("Failure({})", ocaml::q(&e.0))));
        let forest = match forest {
            Ok(f) if !f.is_empty() => Ok(f),
            Ok(_) => Err("Failure(\"Forest.to_tree: empty forest\")".to_string()),
            Err(e) => Err(e),
        };
        match forest {
            Err(e) => {
                let ws: Vec<String> = self
                    .net
                    .import_warnings
                    .drain(..)
                    .map(|w| format!("{}\n{}", w.summary, w.detail))
                    .collect();
                self.net.reset();
                self.close();
                let mut body = ws;
                body.push(e);
                self.notes.push(
                    "error",
                    "Failed loading the project",
                    &body.join("\n\n"),
                    vec![],
                );
                return;
            }
            Ok(forest) => {
                self.net.import_in_progress = true;
                self.net.import_warnings.clear();
                // (saved, it is no longer of its old format: the user is told, and decides)
                self.net.incomplete = legacy.is_some() || !unread.is_empty();
                for child in forest[0].children.clone() {
                    self.net.import_child(&child);
                }
                self.net.import_in_progress = false;
            }
        }
        // a project whose files are named outside its own folder is not opened
        let unsafe_names = self.net.unsafe_file_names();
        if !unsafe_names.is_empty() {
            self.net.reset();
            self.close();
            self.notes.push(
                "error",
                "Failed loading the project",
                &format!(
                    "The project names files outside its own folder ({}): opening it could \
                     read, write or delete other files of this computer.\n\n{}",
                    unsafe_names
                        .iter()
                        .map(|n| format!("{n:?}"))
                        .collect::<Vec<_>>()
                        .join(", "),
                    well_formed_body(filename)
                ),
                vec![],
            );
            return;
        }
        // the GUI's positions: an unreadable file is left as it is (and the project has none)
        self.net.layout = std::fs::read(paths.layout())
            .ok()
            .and_then(|b| crate::layout::Layout::parse(&b));
        if !unread.is_empty() {
            let body = format!(
                "The network is there, but not:\n{}\n\nThe file is as it was. If you save the \
                 project, do it with another name: what could not be read would be lost.",
                unread.join("\n")
            );
            let body = crate::host::markup_escape(&body);
            self.notes.push(
                "warning",
                "Part of the project could not be read",
                &body,
                vec![],
            );
        }
        // drawing options (after the network: they name cables)
        match std::fs::read(&files.dotoptions)
            .ok()
            .and_then(|b| xf(&b).ok())
        {
            Some(f) => self.net.load_dot(&f),
            None => self.net.dot = Default::default(),
        }
        let ws: Vec<_> = std::mem::take(&mut self.net.import_warnings);
        if !ws.is_empty() {
            let items = ws
                .iter()
                .map(|w| NotifItem {
                    summary: w.summary.clone(),
                    detail: w.detail.clone(),
                    severity: match w.severity {
                        Severity::Info => "info",
                        Severity::Warning => "warning",
                    },
                })
                .collect();
            self.notes.push(
                "recap",
                &format!("{} automatic adjustment(s) were applied", ws.len()),
                "To make this old project loadable on the current system, Marionnet adapted it as shown below.\nClick an item to see the details.",
                items,
            );
        }
        self.register();
        self.keep_recoverable();
    }

    /// `copy_project_into` (the "Copy to" menu): the project is saved under another name,
    /// then goes back to its own name and root directory; whether it counts as saved does
    /// not change (the copy is not the project).
    pub fn copy_project_to(&mut self, filename: &Path) -> Result<(), SaveError> {
        let (Some(own), Some(root)) = (self.filename.clone(), self.root_basename.clone()) else {
            return Err(nothing_to_save());
        };
        let was = (self.dirty, self.registered.clone(), self.net.incomplete);
        let r = self.save_project(Some(filename));
        if self.filename.as_ref() != Some(&own) {
            let _ = self.take_name(own, root);
        }
        (self.dirty, self.registered, self.net.incomplete) = was;
        r
    }

    /// `change_filename_and_root_basename`.
    fn take_name(&mut self, filename: PathBuf, root_basename: String) -> Result<(), SaveError> {
        if let (Some(a), Some(w)) = (self.root_pathname(), &self.working_dir) {
            let b = w.join(&root_basename);
            if a != b {
                std::fs::rename(&a, &b).map_err(|e| {
                    SaveError(format!(
                        "Unix.Unix_error(Unix.{}, \"rename\", {})",
                        errno_name(&e),
                        ocaml::q(&a.display().to_string())
                    ))
                })?;
            }
        }
        self.filename = Some(filename);
        self.root_basename = Some(root_basename);
        self.point_network_at_root();
        Ok(())
    }

    /// `save` (and, with a new file name, `save-as`: the root directory is renamed after it).
    /// After a failure the project is as it was, its name too.
    pub fn save_project(&mut self, new_filename: Option<&Path>) -> Result<(), SaveError> {
        let (Some(own), Some(root)) = (self.filename.clone(), self.root_basename.clone()) else {
            return Err(nothing_to_save());
        };
        if let Some(f) = new_filename {
            self.take_name(f.to_path_buf(), mar::root_basename_of(f))?;
        }
        let r = self.write_project();
        if r.is_err() && new_filename.is_some() {
            let _ = self.take_name(own, root);
        }
        r
    }

    fn write_project(&mut self) -> Result<(), SaveError> {
        let (Some(pwd), Some(root), Some(filename)) = (
            self.working_dir.clone(),
            self.root_basename.clone(),
            self.filename.clone(),
        ) else {
            return Err(nothing_to_save());
        };
        let paths = mar::ProjectPaths::new(&pwd, &root);
        // the progress bar of the oracle measures the project first
        crate::uml::run(&format!(
            "du -sk {}",
            crate::uml::quote(&pwd.display().to_string())
        ));
        self.keeper.trust_nothing();
        let written = self.write_documents();
        written.map_err(|e| SaveError(format!("{} cannot be written ({e})", pwd.display())))?;
        if let Some(l) = &mut self.net.layout {
            l.modified = false;
        }
        // what a guest's root closed in its shared folder would be left out
        crate::uml::reopen(&paths.root.join("hostfs"));
        // the oracle ignores a failure of `tar` (`Log.system_or_ignore`): with a full disk it
        // says that the project is saved, and closing it then loses it
        let excluded = self.net.history_files_not_saved();
        let left_out = mar::create(&filename, &pwd, &root, &excluded);
        if let Some(files) = left_out.map_err(|e| SaveError(e.to_string()))? {
            let body = format!("They could not be read:\n{files}");
            let title = "Some files are not in the saved project";
            self.notes.push("warning", title, &body, vec![]);
        }
        self.net.incomplete = false;
        self.register();
        Ok(())
    }

    /// The project as it is now, in the files of its working folder.
    pub(crate) fn write_documents(&mut self) -> std::io::Result<()> {
        let (Some(pwd), Some(root)) = (&self.working_dir, &self.root_basename) else {
            return Ok(());
        };
        let paths = mar::ProjectPaths::new(pwd, root);
        for d in ["netmodel", "states"] {
            std::fs::create_dir_all(paths.root.join(d))?;
        }
        let states = paths.states_dir();
        for (file, content) in self.net.rc_files() {
            self.keeper.put_text(states.join(file), content)?;
        }
        self.net.remove_rc_files_of_nobody();
        let network = xforest::to_text(&self.net.to_forest());
        self.keeper.put_text(paths.network(), &network)?;
        // written only when changed: an untouched file stays byte for byte as it was
        if let Some(l) = self.net.layout.as_ref().filter(|l| l.modified) {
            self.keeper.put_text(paths.layout(), &l.to_json())?;
        }
        let tables = [
            (paths.ifconfig(), self.net.ifconfig.to_document()),
            (
                paths.states_forest(),
                self.net.history_for_saving().to_document(),
            ),
            (paths.defects(), self.net.defects.to_document()),
            (paths.texts(), self.net.documents.to_document()),
        ];
        for (file, table) in tables {
            self.keeper.put(file, &table, || ptv::to_text(&table))?;
        }
        let c = counters::Counters {
            obsolete_mac_address_as_int: self.obsolete_mac,
            next_ipv4_address_as_int: self.net.ifconfig.next_ipv4,
            next_ipv6_address_as_int: self.net.ifconfig.next_ipv6,
        };
        let texts = [
            (paths.dotoptions(), xforest::to_text(&self.net.dot_tree())),
            (paths.ifconfig_counters(), counters::to_text(&c)),
            (paths.version_file(), "v3".to_string()),
        ];
        for (file, text) in texts {
            self.keeper.put_text(file, &text)?;
        }
        for f in paths.legacy_data_files() {
            if f.exists() {
                let _ = std::fs::remove_file(&f);
            }
        }
        Ok(())
    }
}

fn errno_name(e: &std::io::Error) -> &'static str {
    match e.raw_os_error() {
        Some(2) => "ENOENT",
        Some(13) => "EACCES",
        Some(17) => "EEXIST",
        Some(18) => "EXDEV",
        _ => "EUNKNOWNERR",
    }
}

/// The data files a project is read from: the v3 JSON ones, or the `Marshal` ones of a v1 or
/// v2 project (`states/ports` was v1's name of `states/ifconfig`).
struct ProjectFiles {
    network: PathBuf,
    dotoptions: PathBuf,
    ifconfig: PathBuf,
    ifconfig_counters: PathBuf,
    states_forest: PathBuf,
    defects: PathBuf,
    texts: PathBuf,
}

impl ProjectFiles {
    fn of(paths: &mar::ProjectPaths, legacy: Option<&str>) -> ProjectFiles {
        let s = paths.states_dir();
        match legacy {
            None => ProjectFiles {
                network: paths.network(),
                dotoptions: paths.dotoptions(),
                ifconfig: paths.ifconfig(),
                ifconfig_counters: paths.ifconfig_counters(),
                states_forest: paths.states_forest(),
                defects: paths.defects(),
                texts: paths.texts(),
            },
            Some(v) => {
                let ports = matches!(v, "v0" | "v1");
                ProjectFiles {
                    network: paths.root.join("netmodel/network.xml"),
                    dotoptions: paths.root.join("netmodel/dotoptions.marshal"),
                    ifconfig: s.join(if ports { "ports" } else { "ifconfig" }),
                    ifconfig_counters: s.join(if ports {
                        "ports-counters"
                    } else {
                        "ifconfig-counters"
                    }),
                    states_forest: s.join("states-forest"),
                    defects: s.join("defects"),
                    texts: s.join("texts"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::Filesystem;
    use crate::model::Kind;
    use crate::treeview::Item;

    /// A computer where the machines are `epithet`, run by `kernel`.
    fn computer(dir: &Path, epithet: &str, kernel: &str) -> Arc<Inventory> {
        let mut inv = Inventory::default();
        inv.machine.prefix = "machine-".into();
        inv.machine.kernels = vec![kernel.into()];
        inv.machine.default_filesystem = Some(epithet.into());
        inv.machine.filesystems = vec![Filesystem {
            epithet: epithet.into(),
            path: dir.join(epithet),
            supported_kernels: vec![kernel.into()],
            ..Default::default()
        }];
        Arc::new(inv)
    }

    /// The history of `m1`: how many states, on which filesystem, and which files exist.
    fn history(st: &State) -> (usize, String, usize) {
        let ids = st.net.history_row_ids_of("m1");
        let field = |id: &str, f: &str| st.net.history.field(id, f);
        let on_disk = |id: &&String| {
            st.net
                .states_dir()
                .join(field(id.as_str(), "File name"))
                .exists()
        };
        (
            ids.len(),
            ids.first()
                .map(|i| field(i, "Prefixed filesystem"))
                .unwrap_or_default(),
            ids.iter().filter(on_disk).count(),
        )
    }

    /// A project with a saved disk goes from a PC to an ARM computer and back: the machine
    /// stays, without the disk that the other kind of machine cannot read. With a disk of the
    /// same kind, for a filesystem that is not installed, it is the original's refusal, and
    /// the disk is not touched.
    #[test]
    fn a_disk_of_the_other_kind_of_machine_is_left_out() {
        let d = tempfile::tempdir().unwrap();
        let mut tar = vec![b'x'; 512];
        tar[257..262].copy_from_slice(b"ustar");
        let kernel_of = |epithet: &str| match epithet.starts_with("kathara") {
            true => crate::container::KERNEL,
            false => "6.12.95",
        };
        let goes = |from: &str, disk: &[u8], to: &str, stays: bool| {
            let what = format!("{from} -> {to}");
            let file = d.path().join(format!("{from}-{to}-{}.mar", disk.len()));
            let mut st = State::new(computer(d.path(), from, kernel_of(from)));
            st.new_project(&file).unwrap();
            st.net.new_node(Kind::Machine, "m1", None).unwrap();
            let cow = st.net.history_add_state("m1").unwrap();
            std::fs::write(st.net.states_dir().join(cow), disk).unwrap();
            st.save_project(None).unwrap_or_else(|e| panic!("{}", e.0));
            st.close();

            let mut st = State::new(computer(d.path(), to, kernel_of(to)));
            st.open_project(&file);
            let said = |what: &str| {
                let mut items = st.notes.list.iter().flat_map(|n| &n.items);
                items.any(|i| i.severity == "warning" && i.summary.contains(what))
            };
            if stays {
                assert!(said("the saved disks are left out"), "{what}");
                let mut items = st.notes.list.iter().flat_map(|n| &n.items);
                assert!(!items.any(|i| i.detail.contains("no saved disk")), "{what}");
                assert_eq!(history(&st), (1, format!("machine-{to}"), 0), "{what}");
                assert_eq!(st.net.nodes[0].epithet, to, "{what}");
            } else {
                assert!(said("component dropped"), "{what}");
                assert_eq!(history(&st), (2, format!("machine-{from}"), 1), "{what}");
            }
            st.close();
        };
        let uml = b"OOOM and so on";
        goes("trixie-1", uml, "kathara-base", true);
        goes("kathara-base", &tar, "trixie-1", true);
        goes("kathara-base", b"", "trixie-1", true); // never started
        goes("trixie-1", uml, "wheezy-1", false);
        goes("kathara-frr", &tar, "kathara-base", false);
    }

    /// The state made last is the last one, whatever the clock said when it was made: its disk is
    /// the one that is saved, and that the next start goes from.
    #[test]
    fn the_last_disk_is_the_one_made_last() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("clock.mar");
        let mut st = State::new(computer(d.path(), "debian", "6.12.95"));
        st.new_project(&file).unwrap();
        st.net.new_node(Kind::Machine, "m1", None).unwrap();
        let run = |st: &mut State, disk: &str, year: &str| {
            let cow = st.net.history_add_state("m1").unwrap();
            std::fs::write(st.net.states_dir().join(&cow), disk).unwrap();
            let id = st.net.history_row_of_cow(&cow).unwrap().id;
            let date = Item::Str(format!("{year}-10-25 02:30:00"));
            st.net.history.set_field(&id, "Timestamp", date);
            id
        };
        let last = |st: &State| {
            let row = st.net.history_most_recent("m1").unwrap();
            std::fs::read_to_string(st.net.states_dir().join(row.str("File name"))).unwrap()
        };
        run(&mut st, "first", "2031");
        let second = run(&mut st, "second", "2030");
        assert_eq!(last(&st), "second");
        st.save_project(None).unwrap();
        st.open_project(&file);
        assert_eq!((history(&st).0, history(&st).2), (2, 1));
        assert_eq!(last(&st), "second");
        run(&mut st, "third", "2032");
        // "Start in this state": a child of that one, and the last from then on
        st.net.start_from = Some(second.clone());
        let fourth = run(&mut st, "fourth", "2029");
        assert_eq!(last(&st), "fourth");
        let children = &st.net.history.find(&second).unwrap().children;
        assert_eq!(children.last().unwrap().id, fourth);
    }

    /// Whoever discards the changes is told what goes with them: what was done inside the guests
    /// since the last save, and the documents.
    #[test]
    fn what_goes_with_the_changes_is_said() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("lost.mar");
        let mut st = State::new(computer(d.path(), "debian", "6.12.95"));
        st.new_project(&file).unwrap();
        for i in 1..=5 {
            let name = format!("m{i}");
            st.net.new_node(Kind::Machine, &name, None).unwrap();
        }
        assert_eq!(st.what_discarding_loses(), None);
        let run = |st: &mut State, name: &str| {
            let cow = st.net.history_add_state(name).unwrap();
            std::fs::write(st.net.states_dir().join(cow), "a disk").unwrap();
        };
        run(&mut st, "m1");
        st.save_project(None).unwrap();
        assert_eq!(st.what_discarding_loses(), None);
        for (name, inside) in [
            ("m2", "m2"),
            ("m1", "m1 and m2"),
            ("m2", "m1 and m2"),
            ("m4", "m1, m2 and m4"),
            ("m3", "m1, m2, m3 and m4"),
            ("m5", "m1, m2, m3 and 2 others"),
        ] {
            run(&mut st, name);
            let lost = format!("what was done inside {inside} since the last save");
            let said = st.what_discarding_loses().unwrap();
            assert_eq!(said, format!("Discarding them loses {lost}."));
        }
        let paper = d.path().join("notes.txt");
        std::fs::write(&paper, "notes").unwrap();
        crate::api::import_document(&mut st, &paper).unwrap();
        let said = st.what_discarding_loses().unwrap();
        assert!(said.ends_with(" since the last save, and a new document."));
        st.save_project(None).unwrap();
        assert_eq!(st.what_discarding_loses(), None);
        for _ in 0..2 {
            crate::api::import_document(&mut st, &paper).unwrap();
        }
        let said = st.what_discarding_loses().unwrap();
        assert_eq!(said, "Discarding them loses 2 new documents.");
        st.open_project(&file);
        assert_eq!(st.what_discarding_loses(), None);
    }

    /// Without any image installed the machines cannot be loaded: it is said, since saving
    /// the project then would lose them.
    #[test]
    fn a_project_opened_without_images_says_what_it_lost() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("p.mar");
        let mut st = State::new(computer(d.path(), "trixie-1", "6.12.95"));
        st.new_project(&file).unwrap();
        st.net.new_node(Kind::Machine, "m1", None).unwrap();
        st.net.new_node(Kind::Switch, "s1", None).unwrap();
        st.save_project(None).unwrap_or_else(|e| panic!("{}", e.0));
        st.close();
        let mut st = State::new(Arc::new(Inventory::default()));
        st.open_project(&file);
        let names: Vec<_> = st.net.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["s1"]);
        let items: Vec<_> = st.notes.list.iter().flat_map(|n| &n.items).collect();
        assert_eq!(items.len(), 1);
        assert!(items[0].summary.contains("no image is installed"));
        assert!(items[0].detail.contains("machine"));
        st.close();
    }

    fn last_words(st: &State) -> String {
        st.notes
            .list
            .last()
            .map(|n| n.body.clone())
            .unwrap_or_default()
    }

    /// A save that did not end leaves half a project, and what it was before beside it.
    #[test]
    fn what_a_project_was_before_a_save_that_did_not_end() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("my lab.mar");
        let mut st = State::new(computer(d.path(), "trixie-1", "6.12.95"));
        st.new_project(&file).unwrap();
        st.net.new_node(Kind::Switch, "s1", None).unwrap();
        st.save_project(None).unwrap();
        st.close();
        let whole = std::fs::read(&file).unwrap();
        std::fs::write(&file, &whole[..whole.len() / 2]).unwrap();
        st.open_project(&file);
        assert!(st.net.nodes.is_empty());
        assert!(!last_words(&st).contains("the save did not end"));
        for other in [
            "my lab.mar.before-",
            "my lab.mar.before-lunch",
            "my lab.mar~",
        ] {
            std::fs::write(d.path().join(other), "").unwrap();
        }
        assert_eq!(mar::before_its_last_save(&file), None);
        let before = d.path().join("my lab.mar.before-4711");
        std::fs::write(&before, &whole).unwrap();
        st.open_project(&file);
        let said = last_words(&st);
        assert!(said.contains("the save did not end"), "{said}");
        assert!(said.contains(&before.display().to_string()), "{said}");
        std::fs::rename(&before, &file).unwrap();
        st.open_project(&file);
        assert_eq!(st.net.nodes.len(), 1);
        st.close();
    }

    /// What is not a file is neither read nor written: a pipe would keep the program waiting for
    /// somebody at its other end, a device would keep nothing.
    #[test]
    fn a_pipe_is_not_a_project() {
        let d = tempfile::tempdir().unwrap();
        let pipe = d.path().join("pipe.mar");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        let mut st = State::new(computer(d.path(), "trixie-1", "6.12.95"));
        for not_a_file in [&pipe, d.path(), Path::new("/dev/null")] {
            st.open_project(not_a_file);
            assert_eq!(
                last_words(&st),
                format!("{} is not a file.", not_a_file.display())
            );
        }
        let file = d.path().join("lab.mar");
        st.new_project(&file).unwrap();
        st.save_project(None).unwrap();
        for not_a_file in [&pipe, Path::new("/dev/null")] {
            let refused = st.save_project(Some(not_a_file)).unwrap_err().to_string();
            assert!(refused.contains("it is not a file"), "{refused}");
            assert_eq!(st.filename.as_ref(), Some(&file));
        }
        let text = pipe.with_extension("txt");
        std::fs::rename(&pipe, &text).unwrap();
        let refused = crate::documents::import_user_document(&mut st, &text).unwrap_err();
        assert!(refused.contains("is not a file"), "{refused}");
        st.close();
    }
}
