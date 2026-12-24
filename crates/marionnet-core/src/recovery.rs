// The work of a session that died before it was saved.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! A project lives unpacked in the temporary folder; its file has what was done to it only up
//! to the last save. When Marionnet dies (a crash, the power, the end of the user's session)
//! the working folder stays, with the disks of the machines in it: the next Marionnet says so,
//! and makes a project of it again.
//!
//! The original looks for those folders too, when it starts; but it has to guess which are in
//! use, and the network in them is that of the last save, since its documents are written only
//! then. Here:
//! - whoever uses a working folder holds a lock on it ([`Hold`]): the session, the programs of
//!   the machines that are containers, and the guardians that save their disks. The system
//!   takes it back from who ends, in any way.
//! - the project is written in its folder a moment after every change
//!   (`State::keep_recoverable`), and with it a mark: which file it is of, and whether that
//!   file has it all.
//!
//! A folder without a mark is one of the original, or of a Marionnet before 0.3.0. Nothing says
//! whether it is in use: it is never touched, and made a project of only if the user names it.

use crate::ocaml;
use crate::persist::{mar, xforest};
use crate::project::State;
use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long after a change the project is written in its folder: what a crash may take away.
const PAUSE: Duration = Duration::from_secs(2);
/// How long the disks of the machines of a session that has just died are waited for.
const PATIENCE: Duration = Duration::from_secs(90);
/// The mark of a working folder.
const MARK: &str = ".session";

// ---- whose a folder is ---------------------------------------------------------------------

/// A lock on a working folder. (While somebody has it, `systemd-tmpfiles` leaves the folder
/// alone too, however old its files are.)
pub struct Hold(#[allow(dead_code)] File);

impl Hold {
    /// This program uses the folder, as others may.
    pub(crate) fn shared(dir: &Path) -> Option<Hold> {
        Hold::take(dir, libc::LOCK_SH)
    }

    /// Nobody uses it. (Who has just let it go may have a child that is still a copy of itself,
    /// about to become another program: a moment for that.)
    pub(crate) fn exclusive(dir: &Path) -> Option<Hold> {
        for _ in 0..10 {
            if let Some(hold) = Hold::take(dir, libc::LOCK_EX) {
                return Some(hold);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    fn take(dir: &Path, how: i32) -> Option<Hold> {
        let itself = libc::O_DIRECTORY | libc::O_NOFOLLOW;
        let mut how_to_open = File::options();
        let dir = how_to_open.read(true).custom_flags(itself).open(dir).ok()?;
        let taken = unsafe { libc::flock(dir.as_raw_fd(), how | libc::LOCK_NB) } == 0;
        taken.then_some(Hold(dir))
    }
}

/// What the next Marionnet has to know of a working folder.
#[derive(Debug, Clone, PartialEq)]
struct Mark {
    /// The file of the project.
    project: PathBuf,
    /// Has that file all of it?
    saved: bool,
    /// The session (`remains::myself`), and its computer: a folder may be seen from others.
    session: String,
    computer: String,
}

fn computer() -> String {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    name.trim().to_string()
}

impl Mark {
    fn new(project: PathBuf, saved: bool) -> Mark {
        static HERE: OnceLock<(String, String)> = OnceLock::new();
        let (session, computer) = HERE.get_or_init(|| (crate::remains::myself(), computer()));
        Mark {
            project,
            saved,
            session: session.clone(),
            computer: computer.clone(),
        }
    }

    fn text(&self) -> String {
        serde_json::json!({
            "project": ocaml::string_of_bytes(self.project.as_os_str().as_bytes()),
            "saved": self.saved,
            "session": self.session,
            "computer": self.computer,
        })
        .to_string()
    }

    fn read(dir: &Path) -> Option<Mark> {
        let text = ocaml::string_of_bytes(&std::fs::read(dir.join(MARK)).ok()?);
        let v: serde_json::Value = serde_json::from_str(&text).ok()?;
        let word = |k: &str| v[k].as_str().map(String::from);
        Some(Mark {
            project: std::ffi::OsString::from_vec(ocaml::bytes_of_str(&word("project")?)).into(),
            saved: v["saved"].as_bool()?,
            session: word("session")?,
            computer: word("computer")?,
        })
    }
}

// ---- while the session lives ---------------------------------------------------------------

/// What a session does for the one that may have to recover its work.
#[derive(Default)]
pub struct Keeper {
    dir: PathBuf,
    hold: Option<Hold>,
    /// What was last written of each file, in brief.
    written: HashMap<PathBuf, u64>,
    /// Who writes, a moment after each change.
    changes: Option<SyncSender<()>>,
}

impl Keeper {
    /// A new working folder.
    pub(crate) fn begin(&mut self, dir: &Path) {
        self.dir = dir.to_path_buf();
        self.hold = Hold::shared(dir);
        self.written.clear();
    }

    /// It is about to be removed, on purpose.
    pub(crate) fn forget(&mut self) {
        let _ = std::fs::remove_file(self.dir.join(MARK));
        self.written.clear();
    }

    /// It is not there any more.
    pub(crate) fn end(&mut self) {
        self.hold = None;
    }

    /// Is this a session that somebody may have to recover?
    pub(crate) fn at_work(&self) -> bool {
        self.changes.is_some()
    }

    /// Something in the session may have changed.
    pub(crate) fn tell(&self) {
        if let Some(changes) = &self.changes {
            let _ = changes.try_send(());
        }
    }

    /// Write again the files that are as they were left: others may have touched them.
    pub(crate) fn trust_nothing(&mut self) {
        self.written.clear();
    }

    pub(crate) fn put_text(&mut self, file: PathBuf, text: &str) -> std::io::Result<()> {
        self.put(file, text, || text.to_string())
    }

    /// Write `what`, a piece of the project, in its file, if it is not what is there: `text`
    /// puts it in words, which takes a while for the table of a large network. Whoever stops
    /// this program leaves the file as it was, or the new one.
    pub(crate) fn put<T: Hash + ?Sized>(
        &mut self,
        file: PathBuf,
        what: &T,
        text: impl FnOnce() -> String,
    ) -> std::io::Result<()> {
        let mut sum = DefaultHasher::new();
        what.hash(&mut sum);
        let sum = sum.finish();
        if self.written.get(&file) == Some(&sum) {
            return Ok(());
        }
        let new = self.dir.join(".new");
        let put = std::fs::write(&new, ocaml::bytes_of_str(&text()))
            .and_then(|()| std::fs::rename(&new, &file));
        if put.is_err() {
            let _ = std::fs::remove_file(&new);
        } else {
            self.written.insert(file, sum);
        }
        put
    }
}

impl State {
    /// Write the project as it is in its working folder, for whoever may find it there.
    pub(crate) fn keep_recoverable(&mut self) {
        let known = self.keeper.at_work() && self.loaded();
        let Some(project) = self.filename.clone().filter(|_| known) else {
            return;
        };
        let saved = self.saved();
        // (saved, or just opened, its files are there already; without room, those of before are)
        if !saved {
            let _ = self.write_documents();
        }
        let mark = self.keeper.dir.join(MARK);
        let _ = self
            .keeper
            .put_text(mark, &Mark::new(project, saved).text());
    }
}

/// Keep the project of `server` recoverable, as long as it lives.
pub fn watch(server: &crate::control::Server) {
    let (changes, changed) = sync_channel(1);
    let state = server.shared();
    crate::life::lock(&state).quietly().keeper.changes = Some(changes);
    let state = std::sync::Arc::downgrade(&state);
    let keep = move |changed: Receiver<()>| {
        while changed.recv().is_ok() {
            std::thread::sleep(PAUSE);
            let _ = changed.try_recv();
            let Some(state) = state.upgrade() else { return };
            crate::life::lock(&state).quietly().keep_recoverable();
        }
    };
    let named = std::thread::Builder::new().name("keeper".into());
    let _ = named.spawn(move || keep(changed));
}

// ---- when another one starts ---------------------------------------------------------------

/// The working folder of a session that died.
pub struct Leftover {
    pub dir: PathBuf,
    /// The file of its project: it may not be there, if it was never saved.
    pub project: PathBuf,
    /// When something was last written there.
    pub last: SystemTime,
    /// Is there something that the project's file has not?
    unsaved: bool,
    /// Has it a mark?
    marked: bool,
    _hold: Hold,
}

enum Seen {
    Nothing,
    /// Its session has died; the disk of a machine is still being saved.
    Busy,
    Left(Leftover),
}

/// The working folders in the temporary ones, those of this user only.
fn folders() -> BTreeSet<PathBuf> {
    let me = unsafe { libc::geteuid() };
    let own = |d: &Path| {
        let there = std::fs::symlink_metadata(d);
        there.is_ok_and(|m| m.is_dir() && m.uid() == me)
    };
    crate::model::temporary_directories()
        .iter()
        .filter_map(|parent| std::fs::canonicalize(parent).ok())
        .filter_map(|parent| std::fs::read_dir(parent).ok())
        .flat_map(|entries| entries.flatten())
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with("marionnet-") && name.ends_with(".dir")
        })
        .map(|e| e.path())
        .filter(|d| own(d))
        .collect()
}

/// The root of the project in a working folder.
fn root_in(dir: &Path) -> Option<String> {
    let is_root = |d: &Path| d.join("netmodel").is_dir() && d.join("states").is_dir();
    let entries = std::fs::read_dir(dir).ok()?.flatten();
    let mut roots = entries.filter(|e| is_root(&e.path()));
    let root = roots.next()?.file_name().into_string().ok()?;
    roots.next().is_none().then_some(root)
}

/// The network of the project in a working folder, if one was written there.
fn network_in(dir: &Path, root: &str) -> Option<Result<xforest::Forest, String>> {
    let text = match std::fs::read(mar::ProjectPaths::new(dir, root).network()) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        text => text.map_err(|e| e.to_string()),
    };
    Some(text.and_then(|t| xforest::of_text(&t).map_err(|e| e.0)))
}

/// Is there anything in this project? One that cannot be read (the computer went down while it
/// was being written) may be all of somebody's work.
fn has_components(dir: &Path, root: &str) -> bool {
    let anything = |f: xforest::Forest| f.iter().any(|tree| !tree.children.is_empty());
    network_in(dir, root).is_some_and(|network| network.map_or(true, anything))
}

/// When a file of the project was last written: a document, or the disk of a machine.
fn last_written(dir: &Path, root: &str) -> SystemTime {
    let root = dir.join(root);
    let files = [root.join("netmodel"), root.join("states")];
    let files = files.iter().filter_map(|d| std::fs::read_dir(d).ok());
    let times = files.flat_map(|d| {
        d.flatten()
            .filter_map(|f| f.metadata().ok()?.modified().ok())
    });
    times.max().unwrap_or(UNIX_EPOCH)
}

fn look_at(dir: PathBuf) -> Seen {
    let Some(mark) = Mark::read(&dir).filter(|m| m.computer == computer()) else {
        return Seen::Nothing;
    };
    let Some(hold) = Hold::exclusive(&dir) else {
        return match crate::remains::is_running(&mark.session) {
            true => Seen::Nothing,
            false => Seen::Busy,
        };
    };
    // before it was locked its session may have ended in order, or somebody recovered it
    let Some(mark) = Mark::read(&dir) else {
        return Seen::Nothing;
    };
    let root = root_in(&dir).filter(|root| has_components(&dir, root));
    let last = root.as_ref().map(|r| last_written(&dir, r));
    Seen::Left(Leftover {
        unsaved: root.is_some() && !(mark.saved && mark.project.is_file()),
        last: last.unwrap_or(UNIX_EPOCH),
        project: mark.project,
        marked: true,
        dir,
        _hold: hold,
    })
}

/// The disks of the machines that are containers of a session that died together with their
/// guardians (the computer went down) are in Podman's hands: they are saved where they belong.
fn save_disks() {
    let dead = |dir: &PathBuf| {
        let mark = Mark::read(dir).filter(|m| m.computer == computer());
        mark.is_some_and(|m| !crate::remains::is_running(&m.session))
    };
    let had_containers = |dir: &PathBuf| {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        let mut names = entries.map(|e| e.file_name().to_string_lossy().into_owned());
        names.any(|n| n.ends_with(".container"))
    };
    if folders().iter().any(|d| dead(d) && had_containers(d)) {
        crate::container::end_orphans();
    }
}

/// What the sessions that died have left, the last first. The disks of the machines of one that
/// has just died are waited for, up to `patience`: `waiting` says so to who is there.
fn look(patience: Duration, waiting: impl FnOnce()) -> Vec<Leftover> {
    let t0 = Instant::now();
    let mut waiting = Some(waiting);
    loop {
        let (mut found, mut busy) = (vec![], false);
        for dir in folders() {
            match look_at(dir) {
                Seen::Nothing => {}
                Seen::Busy => busy = true,
                Seen::Left(l) => found.push(l),
            }
        }
        if !busy || t0.elapsed() >= patience {
            found.sort_by_key(|l| std::cmp::Reverse(l.last));
            return found;
        }
        drop(found);
        if let Some(waiting) = waiting.take_if(|_| t0.elapsed() >= Duration::from_secs(2)) {
            waiting();
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// The work that is in no file, if any: a look, and nothing else.
pub fn unsaved_work() -> Vec<Leftover> {
    let mut found = look(Duration::ZERO, || {});
    found.retain(|l| l.unsaved);
    found
}

/// The same for a Marionnet that starts: what the disks need is done and waited for, and the
/// folders that hold nothing more than a saved project go away.
pub fn at_start() -> Vec<Leftover> {
    ready(|| {})
}

fn ready(waiting: impl FnOnce()) -> Vec<Leftover> {
    save_disks();
    let found = look(PATIENCE, waiting);
    let (unsaved, rest): (Vec<_>, Vec<_>) = found.into_iter().partition(|l| l.unsaved);
    for l in rest {
        let _ = l.discard();
    }
    unsaved
}

/// Is a window to ask about it? Not in an exam, nor if the original's setting for this warning
/// has turned it off: the terminal says it then.
pub fn to_be_asked() -> bool {
    let off = crate::config::variable("MARIONNET_DISABLE_WARNING_ORPHAN_RUN_DIRECTORIES");
    !crate::config::options().exam && off.as_deref() != Some("true")
}

/// A project made again.
#[derive(Debug, Clone, PartialEq)]
pub struct Recovered {
    pub file: PathBuf,
    /// What is not in it, if something is not.
    pub missing: Option<String>,
    /// Its working folder, where it stays: something is missing, or it may be in use.
    pub left: Option<PathBuf>,
}

/// `name` without what a recovery adds to it.
fn plain_name(name: &str) -> String {
    let added = r"^recovered-(.+)\.\d{4}-\d\d-\d\d\.\d\dh\d\d(-\d+)?$";
    let added = regex::Regex::new(added).expect("a regular expression");
    added.replace(name, "$1").into_owned()
}

impl Leftover {
    /// The name of its project.
    pub fn name(&self) -> String {
        let name = self.project.file_stem().unwrap_or_default();
        plain_name(&name.to_string_lossy())
    }

    /// When it was last written: `2026-12-24 18:05`.
    pub fn when(&self) -> String {
        let (y, mo, d, h, mi) = self.time();
        format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
    }

    fn time(&self) -> (i32, i32, i32, i32, i32) {
        let since = self.last.duration_since(UNIX_EPOCH).unwrap_or_default();
        let (y, mo, d, h, mi, _) = crate::sim::localtime(since.as_secs() as i64);
        (y, mo, d, h, mi)
    }

    /// Make a project of it, a file of its own: beside the one that it was, or in the user's
    /// home if nothing can be written there. The working folder goes away, if all of it is in
    /// the file.
    pub fn recover(self) -> Result<Recovered, String> {
        let root = root_in(&self.dir).ok_or("there is no project in it")?;
        let states = mar::ProjectPaths::new(&self.dir, &root);
        // the states that a save leaves out are not in the history (an old folder's history is
        // that of the last save: everything goes)
        let history = std::fs::read_to_string(states.states_forest()).ok();
        let history = history.filter(|_| self.marked);
        let not_kept = |name: &String| {
            let named = history.as_ref().is_none_or(|h| h.contains(name.as_str()));
            name.ends_with(".cow") && !named
        };
        let states = std::fs::read_dir(states.states_dir());
        let states = states.into_iter().flatten().flatten();
        let states = states.filter_map(|e| e.file_name().into_string().ok());
        let left_out: Vec<String> = states.filter(not_kept).collect();
        // what a guest's root closed in its shared folder could not be read
        crate::uml::reopen(&self.dir.join(&root).join("hostfs"));
        let network = network_in(&self.dir, &root).and_then(Result::err);
        let network = network.map(|e| format!("the network itself cannot be read: {e}"));

        let beside = self.project.parent().map(Path::to_path_buf);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let mut why = "there is no folder to write it in".to_string();
        for folder in [beside, home].into_iter().flatten().filter(|d| d.is_dir()) {
            let file = self.free_name(&folder);
            match mar::create(&file, &self.dir, &root, &left_out) {
                Ok(not_read) => return Ok(self.recovered(file, network, not_read)),
                Err(e) => why = e.0,
            }
        }
        Err(why)
    }

    fn free_name(&self, folder: &Path) -> PathBuf {
        let (y, mo, d, h, mi) = self.time();
        let name = format!(
            "recovered-{}.{y:04}-{mo:02}-{d:02}.{h:02}h{mi:02}",
            self.name()
        );
        let numbers = (2..).map(|n| format!("-{n}"));
        let mut names = std::iter::once(String::new()).chain(numbers);
        let free = names.find_map(|n| {
            let file = folder.join(format!("{name}{n}.mar"));
            (!file.exists()).then_some(file)
        });
        free.expect("a number that no file has")
    }

    /// It is in `file`, but for what could not be read, or for the disks that were lost.
    fn recovered(
        self,
        file: PathBuf,
        network: Option<String>,
        not_read: Option<String>,
    ) -> Recovered {
        let entries = std::fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let lost = entries.filter_map(|e| crate::container::lost_in(&e.path()));
        let missing = network.into_iter().chain(not_read).chain(lost);
        let missing: Vec<String> = missing.collect();
        let missing = (!missing.is_empty()).then(|| missing.join("\n"));
        let left = (missing.is_some() || !self.marked).then(|| self.dir.clone());
        match &left {
            // told once: it is not found again
            Some(dir) => drop(std::fs::remove_file(dir.join(MARK))),
            None => drop(self.discard()),
        }
        Recovered {
            file,
            missing,
            left,
        }
    }

    /// Remove it.
    pub fn discard(self) -> Result<(), String> {
        if !self.marked {
            return Err(format!(
                "nothing says whether a Marionnet is using {0}: if none is, `rm -r {0}`",
                self.dir.display()
            ));
        }
        crate::uml::reopen(&self.dir);
        // (the last thing to go would be the mark: what is left is not to be found again)
        let _ = std::fs::remove_file(self.dir.join(MARK));
        let removed = std::fs::remove_dir_all(&self.dir);
        removed.map_err(|e| format!("{} cannot be removed ({e})", self.dir.display()))
    }
}

/// What `program` says of it where there is no window. `None`: nothing.
pub fn in_a_line(program: &str, found: &[Leftover]) -> Option<String> {
    let of = |l: &Leftover| format!("{} ({})", l.name(), l.when());
    let names: Vec<String> = found.iter().map(of).collect();
    let names = Some(names.join(", ")).filter(|n| !n.is_empty())?;
    Some(format!(
        "{program}: unsaved work of sessions that ended abruptly: {names}. `{program} recover` \
         makes projects of it\n"
    ))
}

// ---- the command ---------------------------------------------------------------------------

pub const USAGE: &str = "marionnet recover [--list | --discard] [FOLDER]...";

const HELP: &str = "marionnet recover: the work that was not saved when Marionnet ended abruptly
(a crash, the power, the end of your session).

  marionnet recover            make a project of each: recovered-NAME.DATE.mar, beside the
                               project that it was (or in your home, if it cannot be there)
    --list                     say what there is, change nothing
    --discard                  remove it
    FOLDER                     only the work in that folder, as --list names it";

/// A working folder that the user names.
fn named(dir: &str) -> Result<Leftover, String> {
    let dir = std::fs::canonicalize(dir).map_err(|e| format!("{dir}: {e}"))?;
    let root = root_in(&dir).ok_or_else(|| {
        let dir = dir.display();
        format!("{dir}: it is not the working folder of a Marionnet")
    })?;
    let in_use = || format!("{}: a Marionnet is using it", dir.display());
    let hold = Hold::exclusive(&dir).ok_or_else(in_use)?;
    let mark = Mark::read(&dir);
    if mark.is_none() && somebody_names(&dir) {
        return Err(in_use());
    }
    Ok(Leftover {
        last: last_written(&dir, &root),
        unsaved: true,
        marked: mark.is_some(),
        project: mark.map_or_else(|| PathBuf::from(format!("{root}.mar")), |m| m.project),
        dir,
        _hold: hold,
    })
}

/// Is a process at work on this folder, as far as its command line says?
fn somebody_names(dir: &Path) -> bool {
    let me = std::process::id().to_string();
    let processes = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    let mut others = processes.filter(|e| e.file_name().to_string_lossy() != me);
    let dir = dir.as_os_str().as_bytes();
    others.any(|e| {
        let line = std::fs::read(e.path().join("cmdline")).unwrap_or_default();
        line.windows(dir.len()).any(|w| w == dir)
    })
}

/// `marionnet recover`, with these arguments; the exit code.
pub fn command(args: &[String]) -> i32 {
    let (mut list, mut discard, mut dirs) = (false, false, vec![]);
    for a in args {
        match a.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return 0;
            }
            "--list" => list = true,
            "--discard" => discard = true,
            dir if !dir.starts_with('-') => dirs.push(dir),
            other => {
                eprintln!("marionnet recover: unknown argument `{other}`\nusage: {USAGE}");
                return 2;
            }
        }
    }
    let mut failed = false;
    let mut found = vec![];
    if dirs.is_empty() {
        let waiting = || eprintln!("The disks of the machines are still being saved: wait…");
        found = if list { unsaved_work() } else { ready(waiting) };
    } else {
        save_disks();
    }
    for dir in dirs {
        match named(dir) {
            Ok(l) => found.push(l),
            Err(e) => {
                failed = true;
                eprintln!("marionnet recover: {e}");
            }
        }
    }
    if found.is_empty() && !failed {
        println!("There is no unsaved work of a session that ended abruptly.");
    }
    for l in found {
        let (name, when, dir) = (l.name(), l.when(), l.dir.display().to_string());
        let done = if list {
            Ok(format!("{name} ({when}): {dir}"))
        } else if discard {
            l.discard().map(|()| format!("{name} ({when}): removed"))
        } else {
            l.recover().map(|r| {
                let file = r.file.display();
                let left = match (&r.missing, &r.left) {
                    (Some(what), _) => format!("\nNot all of it. {dir} is still there:\n{what}"),
                    (None, Some(_)) => format!("\n{dir} is still there: a Marionnet may use it"),
                    (None, None) => String::new(),
                };
                format!("{name} ({when}): {file}{left}")
            })
        };
        match done {
            Ok(said) => println!("{said}"),
            Err(e) => {
                failed = true;
                eprintln!("marionnet recover: {name} ({when}): {e}");
            }
        }
    }
    i32::from(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::Inventory;
    use crate::model::Kind;
    use std::sync::Arc;

    /// A session at work on `file`, as `serve::new_server` makes one.
    fn session(file: &Path) -> State {
        let mut st = State::new(Arc::new(Inventory::default()));
        st.keeper.changes = Some(sync_channel(1).0);
        st.new_project(file).unwrap();
        st
    }

    /// It dies: nobody holds its folder any more, which stays (and is moved where no Marionnet
    /// that starts just now looks for it).
    fn dies(mut st: State, to: &Path) -> PathBuf {
        st.keeper.end();
        let there = to.join("marionnet-1.dir");
        std::fs::rename(&st.keeper.dir, &there).unwrap();
        there
    }

    fn left(dir: &Path) -> Leftover {
        match look_at(dir.to_path_buf()) {
            Seen::Left(l) => l,
            _ => panic!("{} is not of a session that died", dir.display()),
        }
    }

    fn components(file: &Path) -> Vec<String> {
        let mut st = State::new(Arc::new(Inventory::default()));
        st.open_project(file);
        let names = st.net.nodes.iter().map(|n| n.name.clone()).collect();
        st.close();
        names
    }

    #[test]
    fn the_work_of_a_dead_session_becomes_a_project() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("lab uno.mar");
        let mut st = session(&file);
        // while its session lives, nobody else has it
        let dir = st.keeper.dir.clone();
        assert!(matches!(look_at(dir.clone()), Seen::Nothing));
        assert!(named(dir.to_str().unwrap()).is_err_and(|e| e.contains("is using it")));

        st.net.new_node(Kind::Switch, "saved", None).unwrap();
        st.save_project(None).unwrap_or_else(|e| panic!("{}", e.0));
        st.net.new_node(Kind::Switch, "late", None).unwrap();
        st.dirty = true;
        st.keep_recoverable();
        // a state that a save would leave out, and a program's leavings
        let states = st.net.states_dir();
        std::fs::write(states.join("1-2-3.cow"), b"of nobody").unwrap();
        let dir = dies(st, d.path());

        let l = left(&dir);
        assert!(l.unsaved);
        assert_eq!((l.name().as_str(), &l.project), ("lab uno", &file));
        let when = l.when();
        let done = l.recover().unwrap();
        assert!(!dir.exists());
        let name = format!(
            "recovered-lab uno.{}.mar",
            when.replace(' ', ".").replace(':', "h")
        );
        assert_eq!(done.file, d.path().join(name));
        assert_eq!((done.missing, done.left), (None, None));
        assert_eq!(components(&done.file), ["saved", "late"]);
        assert_eq!(components(&file), ["saved"]);
        let tar = std::process::Command::new("tar")
            .arg("tf")
            .arg(&done.file)
            .output();
        let inside = String::from_utf8(tar.unwrap().stdout).unwrap();
        assert!(
            inside.contains("states-forest.json") && !inside.contains(".cow"),
            "{inside}"
        );
    }

    /// The folder of a session that had saved everything holds nothing to recover, unless the
    /// file of its project is gone.
    #[test]
    fn a_saved_project_is_not_to_be_recovered() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("p.mar");
        let mut st = session(&file);
        st.net.new_node(Kind::Hub, "h1", None).unwrap();
        st.save_project(None).unwrap_or_else(|e| panic!("{}", e.0));
        st.keep_recoverable();
        let dir = dies(st, d.path());
        assert!(!left(&dir).unsaved);
        std::fs::rename(&file, d.path().join("moved.mar")).unwrap();
        assert!(left(&dir).unsaved);
        // a project with nothing in it is nothing to recover either
        assert!(left(&dir).discard().is_ok() && !dir.exists());
        let mut st = session(&file);
        st.keep_recoverable();
        let dir = dies(st, d.path());
        assert!(!left(&dir).unsaved);
        // but what cannot be read may be anything: it is not thrown away as if it were nothing
        let root = root_in(&dir).unwrap();
        let network = mar::ProjectPaths::new(&dir, &root).network();
        std::fs::write(&network, "").unwrap();
        assert!(left(&dir).unsaved);
        let done = left(&dir).recover().unwrap();
        let missing = done.missing.unwrap();
        assert!(missing.starts_with("the network itself"), "{missing}");
        assert!(done.file.is_file() && network.exists());
        // (never written, there was nothing)
        std::fs::remove_file(&network).unwrap();
        assert!(!has_components(&dir, &root));
    }

    /// A folder of the original, or of a Marionnet before 0.3.0, has no mark: it is made a
    /// project of when the user names it, and stays.
    #[test]
    fn a_folder_without_a_mark_is_not_touched() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("old.mar");
        let mut st = session(&file);
        st.net.new_node(Kind::Hub, "h1", None).unwrap();
        st.keep_recoverable();
        let cow = st.net.states_dir().join("1-2-3.cow");
        std::fs::write(cow, b"of whom, nobody knows").unwrap();
        let dir = dies(st, d.path());
        std::fs::remove_file(dir.join(MARK)).unwrap();
        assert!(matches!(look_at(dir.clone()), Seen::Nothing));

        let by_name = || named(dir.to_str().unwrap()).unwrap();
        assert!(by_name().discard().is_err_and(|e| e.contains("rm -r")));
        // (nothing says where its project was: the name is that of its root)
        let mut l = by_name();
        assert_eq!(l.name(), "old");
        l.project = file;
        let done = l.recover().unwrap();
        assert_eq!((done.missing, done.left), (None, Some(dir.clone())));
        assert!(dir.join("old/states/1-2-3.cow").exists());
        let tar = std::process::Command::new("tar")
            .arg("tf")
            .arg(&done.file)
            .output();
        let inside = String::from_utf8(tar.unwrap().stdout).unwrap();
        assert!(inside.contains("1-2-3.cow"), "{inside}");
    }

    /// Two of the same minute, and one that was already recovered once.
    #[test]
    fn a_recovered_project_has_a_name_of_its_own() {
        let d = tempfile::tempdir().unwrap();
        let mut names = vec![];
        for name in ["p.mar", "p.mar", "recovered-p.2026-12-24.18h05-2.mar"] {
            let mut st = session(&d.path().join(name));
            st.net.new_node(Kind::Hub, "h1", None).unwrap();
            st.keep_recoverable();
            let mut l = left(&dies(st, d.path()));
            l.last = UNIX_EPOCH + Duration::from_secs(1_766_600_000);
            assert_eq!(l.name(), "p");
            let made = l.recover().unwrap().file;
            names.push(made.file_name().unwrap().to_string_lossy().into_owned());
        }
        let first = names[0].strip_suffix(".mar").unwrap();
        assert!(first.starts_with("recovered-p.2025-12-24."), "{first}");
        assert_eq!(
            names[1..],
            [format!("{first}-2.mar"), format!("{first}-3.mar")]
        );
    }

    /// The mark carries any name of a file, and what is written is written once.
    #[test]
    fn the_mark_says_whose_a_folder_is() {
        let d = tempfile::tempdir().unwrap();
        let odd = std::ffi::OsString::from_vec(b"/tmp/caf\xe9 \"x\"\n.mar".to_vec());
        let mut keeper = Keeper::default();
        keeper.begin(d.path());
        for saved in [true, false] {
            let mark = Mark::new(PathBuf::from(&odd), saved);
            keeper.put_text(d.path().join(MARK), &mark.text()).unwrap();
            assert_eq!(Mark::read(d.path()), Some(mark));
        }
        let mark = d.path().join(MARK);
        let again = Mark::read(d.path()).unwrap().text();
        std::fs::remove_file(&mark).unwrap();
        keeper.put_text(mark.clone(), &again).unwrap();
        assert!(!mark.exists());
        keeper.trust_nothing();
        keeper.put_text(mark.clone(), &again).unwrap();
        assert!(mark.exists() && !d.path().join(".new").exists());
        // of another computer: nobody here knows whether its session lives
        let mut other = Mark::read(d.path()).unwrap();
        other.computer.push('x');
        keeper.put_text(mark, &other.text()).unwrap();
        keeper.end();
        assert!(matches!(look_at(d.path().to_path_buf()), Seen::Nothing));
    }
}
