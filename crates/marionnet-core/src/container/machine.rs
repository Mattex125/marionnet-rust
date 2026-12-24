// The machine that is a container: what `marionnet-container` runs in a kernel's place.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The life of one machine, in the terms of a User-Mode Linux kernel: its command line, its
//! control socket (mconsole), its hostfs, its COW file. See the module above for the design.
//!
//! - **Files.** What the machine and this program share is in the hostfs, where the machine's
//!   root can write; what this program relies on is in a folder of its own (`control=`): the
//!   control socket, the pid of the machine, the log, the reason of a failure.
//! - **Network.** One `vde_plug2tap` per interface, on the same VDE hublet a kernel would
//!   plug into, run in the network of the container; the addresses are set from outside
//!   ([`super::net`]) before the machine's scripts run.
//! - **Disk.** The COW file is a tar of what changed over the image (the overlay's upper
//!   directory): unpacked before the start, packed again once the machine has ended, whoever
//!   ended it.
//! - **Death.** This program is killed with Marionnet (parent-death signal). A guardian, a
//!   small process of its own, holds the other end of a pipe: when this program is gone it
//!   removes the container, whose disk it saves first if this program could not. Marionnet's
//!   working folder is locked as long as one of the two lives ([`crate::recovery`]).
//! - **Failure.** Why it does not run, or what it lost, is said in a file
//!   ([`super::error_of`], [`super::lost_of`]), which Marionnet adds to its own message.

use super::net;
use crate::uml::{guest_file, new_guest_file, reopen};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

const INIT: &str = include_str!("../scripts/marionnet-container-init.sh");

/// What a machine may do as root — inside its own user namespace: what Docker gives a
/// container and Kathará adds to it. None of it reaches this computer.
const CAPABILITIES: &str =
    "NET_ADMIN,NET_RAW,NET_BROADCAST,NET_BIND_SERVICE,SYS_ADMIN,AUDIT_WRITE,MKNOD";

/// The label by which the containers of a dead `marionnet-container` are recognized.
const OWNER_LABEL: &str = "org.marionnet.owner";
/// Those that say where what is on their disk goes ([`Rest`]).
const COW_LABEL: &str = "org.marionnet.disk";
const HOSTFS_LABEL: &str = "org.marionnet.hostfs";
const CONTROL_LABEL: &str = "org.marionnet.control";

/// How long a machine may take to shut down before it is killed (Marionnet's own limit, for
/// any machine, is `uml::UML_HIERARCHY_KILL_DEADLINE`).
const STOP_DEADLINE: Duration = Duration::from_secs(65);
/// How long the network cards may take to appear in the container: far more than they need, for
/// a computer that is slow, or busy with many machines that start together. A plug that cannot
/// work ends by itself, at once.
const PLUG_DEADLINE: Duration = Duration::from_secs(60);
/// How long Podman may take for one thing: it does those of all the machines in turn.
const PODMAN_DEADLINE: Duration = Duration::from_secs(120);
/// How long to answer a question, when somebody waits for it.
const QUESTION_DEADLINE: Duration = Duration::from_secs(20);
/// How long once the machine that needs it has been told to end.
const GRACE: Duration = Duration::from_secs(5);

/// The machine has been told to end.
static TOLD: AtomicBool = AtomicBool::new(false);
/// It has started, or it cannot: from now on what it is told is listened to at once.
static BOOTED: AtomicBool = AtomicBool::new(false);

/// Was this machine told to end before it was up? Nothing that it still waits for is of use.
fn told_to_end() -> bool {
    TOLD.load(Ordering::Relaxed) && !BOOTED.load(Ordering::Relaxed)
}

// ---- the command line ----------------------------------------------------------------------

/// The command line of a User-Mode Linux kernel: `key=value` words; the last one wins.
#[derive(Debug, Default)]
pub struct CommandLine(BTreeMap<String, String>);

impl CommandLine {
    pub fn new(args: &[String]) -> CommandLine {
        CommandLine(
            args.iter()
                .filter_map(|a| a.split_once('='))
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        )
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }
}

/// A network card: `ethN=daemon,<mac>,unix,<hublet>/ctl`.
#[derive(Debug, PartialEq)]
struct Card {
    mac: String,
    hublet: PathBuf,
}

fn cards(line: &CommandLine) -> Vec<Card> {
    (0..)
        .map_while(|i| {
            let v = line.get(&format!("eth{i}"))?;
            let mut f = v.splitn(4, ',');
            let (_, mac, _, socket) = (f.next()?, f.next()?, f.next()?, f.next()?);
            Some(Card {
                mac: mac.to_string(),
                hublet: Path::new(socket).parent()?.to_path_buf(),
            })
        })
        .collect()
}

/// The name of a machine as that of a computer, which has a limit of its own (64 bytes for the
/// kernel, 63 in a network).
fn host_name(name: &str) -> &str {
    name.get(..63).unwrap_or(name)
}

/// The words of the command line that the guest's scripts can read, as they do in a UML guest
/// (which exports its whole /proc/cmdline).
fn guest_parameters(line: &CommandLine, image: &str) -> String {
    let mut out = String::new();
    for key in [
        "console_no",
        "debug_mode",
        "exam",
        "guestkind",
        "hostname",
        "keyboard_layout",
        "numeric_TZ",
        "timezone",
        "umid",
    ] {
        let value = line.get(key).unwrap_or("");
        let value = match key {
            "hostname" => host_name(value),
            _ => value,
        };
        out.push_str(&format!("export {key}={}\n", crate::uml::quote(value)));
    }
    out.push_str(&format!(
        "export virtual_disk={}\n",
        crate::uml::quote(image)
    ));
    out
}

// ---- small tools of the kernel's -----------------------------------------------------------

fn io_error(what: &str) -> String {
    format!("{what}: {}", std::io::Error::last_os_error())
}

/// Be killed when Marionnet dies. It asks for it already (`setpriv --pdeathsig`), but the
/// request does not survive entering an AppArmor profile, as this program does on Ubuntu.
fn die_with_the_parent() {
    unsafe {
        let parent = libc::getppid();
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
        // it may have died in between
        if libc::getppid() != parent {
            libc::_exit(1);
        }
    }
}

fn kill(pid: i32, signal: i32) {
    if pid > 1 {
        unsafe {
            libc::kill(pid, signal);
        }
    }
}

/// The namespaces of a running container, to run programs of this computer in its network.
#[derive(Clone)]
struct Namespaces {
    /// `None` when the container has this very user namespace (Podman run by root).
    user: Option<Arc<File>>,
    net: Arc<File>,
}

impl Namespaces {
    fn of(pid: i32) -> Result<Namespaces, String> {
        let open = |ns: &str| {
            let path = format!("/proc/{pid}/ns/{ns}");
            File::open(&path)
                .map(Arc::new)
                .map_err(|e| format!("{path}: {e}"))
        };
        let link = |pid: &str| std::fs::read_link(format!("/proc/{pid}/ns/user")).ok();
        Ok(Namespaces {
            user: (link("self") != link(&pid.to_string()))
                .then(|| open("user"))
                .transpose()?,
            net: open("net")?,
        })
    }

    /// Join them (async-signal-safe: also between fork and exec).
    fn join(&self) -> std::io::Result<()> {
        let fds = self
            .user
            .iter()
            .map(|f| (f.as_raw_fd(), libc::CLONE_NEWUSER))
            .chain([(self.net.as_raw_fd(), libc::CLONE_NEWNET)]);
        for (fd, kind) in fds {
            if unsafe { libc::setns(fd, kind) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }

    /// `program` of this computer, in the network of the container; it dies with this one.
    fn command(&self, program: &str) -> Command {
        let ns = self.clone();
        let mut c = Command::new(program);
        unsafe {
            c.pre_exec(move || {
                ns.join()?;
                // after the change of credentials, which forgets it
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                Ok(())
            });
        }
        c
    }
}

// ---- podman --------------------------------------------------------------------------------

const NO_PODMAN: &str = "podman is not installed: it is what runs the machines on this computer \
                         (`marionnet doctor` says how to install it)";

/// `podman ARGS`: its output, or the reason it gives.
pub(crate) fn podman<S: AsRef<std::ffi::OsStr>>(args: &[S]) -> Result<String, String> {
    outcome(run_podman(args, PODMAN_DEADLINE)?)
}

/// The same, for a question that somebody waits the answer of.
pub(crate) fn ask_podman<S: AsRef<std::ffi::OsStr>>(args: &[S]) -> Result<String, String> {
    outcome(run_podman(args, QUESTION_DEADLINE)?)
}

fn outcome(out: Output) -> Result<String, String> {
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(reason(&out))
    }
}

/// `podman ARGS`, however it ends: but it does end, by `limit`.
fn run_podman<S: AsRef<std::ffi::OsStr>>(args: &[S], limit: Duration) -> Result<Output, String> {
    let podman = Command::new("podman")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => NO_PODMAN.to_string(),
            _ => format!("podman: {e}"),
        })?;
    let (pid, t0) = (podman.id(), Instant::now());
    let (tx, rx) = channel();
    std::thread::spawn(move || tx.send(podman.wait_with_output()));
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(out) => return out.map_err(|e| format!("podman: {e}")),
            Err(_) if t0.elapsed() > if told_to_end() { GRACE } else { limit } => break,
            Err(_) => {}
        }
    }
    let waited = t0.elapsed().as_secs();
    // in order, if it can
    kill(pid as i32, libc::SIGTERM);
    if rx.recv_timeout(Duration::from_secs(2)).is_err() {
        crate::uml::kill_descendants_then(pid);
    }
    let verb = args.first().map(|a| a.as_ref().to_string_lossy());
    let verb = verb.unwrap_or_default();
    Err(format!(
        "{NO_ANSWER}: `podman {verb}` was given {waited} seconds"
    ))
}

pub(crate) const NO_ANSWER: &str = "Podman does not answer";

/// What Podman complains of, in its own words: `Error: …`, or an error in the lines of its log
/// (`time="…" level=error msg="…"`), whose warnings say nothing of the outcome.
fn complaint(stderr: &str) -> Option<String> {
    let lines = || stderr.lines().map(str::trim);
    let logged = |l: &str| {
        let (_, text) = l.split_once(" level=error msg=")?;
        let quoted = text.strip_prefix('"').and_then(|t| t.strip_suffix('"'));
        Some(quoted.map_or(text.into(), |t| t.replace("\\\"", "\"")))
    };
    lines()
        .find_map(|l| l.strip_prefix("Error: ").map(str::to_string))
        .or_else(|| lines().rev().find_map(logged))
}

/// Why it failed: what it complains of, or else its last word.
fn reason(out: &Output) -> String {
    let err = String::from_utf8_lossy(&out.stderr);
    complaint(&err)
        .or_else(|| {
            let mut said = err.lines().map(str::trim).filter(|l| !l.is_empty());
            said.next_back().map(str::to_string)
        })
        .unwrap_or_else(|| format!("podman: {}", out.status))
}

/// Is the image on this computer? Podman's own troubles are not a no, even if it ends in the
/// same way when it has some.
pub(crate) fn has_image(reference: &str) -> Result<bool, String> {
    let out = run_podman(&["image", "exists", reference], QUESTION_DEADLINE)?;
    let trouble = complaint(&String::from_utf8_lossy(&out.stderr));
    match (out.status.code(), trouble) {
        (Some(0), _) => Ok(true),
        (Some(1), None) => Ok(false),
        _ => Err(reason(&out)),
    }
}

/// The time zone of a machine, for Podman: the one asked for, else this computer's. None (the
/// image's own, UTC) where this computer has no zone set, as an Arch just installed: Podman
/// would not start the container.
fn time_zone<'a>(asked: Option<&'a str>, root: &Path) -> Option<&'a str> {
    asked
        .filter(|z| root.join("usr/share/zoneinfo").join(z).is_file())
        .or_else(|| root.join("etc/localtime").exists().then_some("local"))
}

/// One field of a `--mount`, which is a line of CSV.
fn csv(field: &str) -> String {
    format!("\"{}\"", field.replace('"', "\"\""))
}

/// `tar` on the files of a container, seen with the container's own users.
fn tar(args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let mut c = if unsafe { libc::geteuid() } == 0 {
        Command::new("tar")
    } else {
        let mut c = Command::new("podman");
        c.args(["unshare", "tar"]);
        c
    };
    let out = c
        .args(["--xattrs", "--xattrs-include=*", "--numeric-owner"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("tar: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        // the last line of tar's only says that it gives up
        let mut lines = err.lines().rev();
        let last = lines.next().unwrap_or("tar failed");
        let why = lines.next().filter(|l| l.starts_with("tar: "));
        Err(why.unwrap_or(last).to_string())
    }
}

// ---- the guardian --------------------------------------------------------------------------

/// What a container leaves, whose program is gone.
struct Rest {
    container: String,
    cow: Option<PathBuf>,
    hostfs: PathBuf,
    control: PathBuf,
}

impl Rest {
    /// As the labels of the container say.
    fn of(container: &str) -> Option<Rest> {
        let labels = podman(&[
            "container",
            "inspect",
            "-f",
            "{{json .Config.Labels}}",
            container,
        ])
        .ok()?;
        let labels: serde_json::Value = serde_json::from_str(&labels).ok()?;
        let path = |l: &str| labels[l].as_str().map(PathBuf::from);
        Some(Rest {
            container: container.to_string(),
            cow: path(COW_LABEL).filter(|p| !p.as_os_str().is_empty()),
            hostfs: path(HOSTFS_LABEL)?,
            control: path(CONTROL_LABEL)?,
        })
    }

    fn labels(&self) -> [(&str, String); 3] {
        let cow = self.cow.clone().unwrap_or_default();
        [
            (COW_LABEL, cow.display().to_string()),
            (HOSTFS_LABEL, self.hostfs.display().to_string()),
            (CONTROL_LABEL, self.control.display().to_string()),
        ]
    }

    /// Save the disk of the machine. If it was not up yet there is nothing new on it, and
    /// perhaps not all that there was.
    fn save(&self) {
        let (Some(cow), true) = (&self.cow, pid_of(&self.control).is_some()) else {
            return;
        };
        // nothing moves any more (one that is suspended cannot be stopped as it is)
        let _ = podman(&["unpause", &self.container]);
        let _ = podman(&["stop", "-t", "0", &self.container]);
        let saved = upper_of(&self.container).and_then(|upper| pack(&upper, cow));
        if let Err(e) = saved {
            let name = self.control.file_stem().unwrap_or_default();
            let why = format!("the disk of {} was not saved: {e}\n", name.display());
            let _ = std::fs::write(self.control.join(super::LOST_FILE), why);
        }
        let _ = own(&self.hostfs);
    }

    fn remove(&self) {
        let _ = podman(&["rm", "-f", "-t", "0", "--ignore", &self.container]);
    }
}

/// Start the process that removes the container when this one is gone: not a child of ours (it
/// must outlive a `kill` of our descendants), waiting on a pipe whose other end closes with us.
/// A word on that pipe says that the disk is saved, or that there is nothing to save. To be
/// called before any thread starts.
fn start_guardian(rest: Rest) -> Result<File, String> {
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(io_error("pipe"));
    }
    match unsafe { libc::fork() } {
        -1 => Err(io_error("fork")),
        0 => unsafe {
            libc::setsid();
            if libc::fork() != 0 {
                libc::_exit(0);
            }
            libc::close(fds[1]);
            for s in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                libc::signal(s, libc::SIG_IGN);
            }
            // let go of Marionnet's files (the console journal, its end of a test's pipe)
            let null = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
            for fd in 0..3 {
                libc::dup2(null, fd);
            }
            libc::prctl(libc::PR_SET_NAME, c"marionnet-guard".as_ptr());
            let mut pipe = File::from_raw_fd(fds[0]);
            let in_order = pipe.read_exact(&mut [0u8]).is_ok();
            // the signals back to what podman expects
            for s in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                libc::signal(s, libc::SIG_DFL);
            }
            if !in_order {
                rest.save();
            }
            rest.remove();
            libc::_exit(0)
        },
        child => unsafe {
            libc::waitpid(child, std::ptr::null_mut(), 0);
            libc::close(fds[0]);
            Ok(File::from_raw_fd(fds[1]))
        },
    }
}

/// [`end_orphans`], once in a while, not at every start, where the user has a private place to
/// remember it.
fn look_for_orphans() {
    if let Some(run) = std::env::var_os("XDG_RUNTIME_DIR") {
        let mark = Path::new(&run).join("marionnet-container");
        let age = std::fs::metadata(&mark)
            .and_then(|m| m.modified())
            .map(|t| t.elapsed().unwrap_or_default());
        if age.is_ok_and(|a| a < Duration::from_secs(600)) {
            return;
        }
        let _ = std::fs::write(&mark, b"");
    }
    end_orphans();
}

/// Remove the containers whose `marionnet-container` died together with its guardian (the
/// computer went down, say); the disk of one whose working folder is still there is saved in it.
pub fn end_orphans() {
    let format = format!("{{{{.Names}}}}\t{{{{index .Labels \"{OWNER_LABEL}\"}}}}");
    let filter = format!("label={OWNER_LABEL}");
    let Ok(list) = podman(&["ps", "-a", "--filter", &filter, "--format", &format]) else {
        return;
    };
    for line in list.lines() {
        let Some((name, owner)) = line.split_once('\t') else {
            continue;
        };
        if crate::remains::is_running(owner) {
            continue;
        }
        let Some(rest) = Rest::of(name) else {
            let _ = podman(&["rm", "-f", "-t", "0", "--ignore", name]);
            continue;
        };
        let folder = rest.control.parent().filter(|d| d.is_dir());
        // somebody has that folder: its guardian, which is at work
        let hold = folder.map(crate::recovery::Hold::exclusive);
        if matches!(hold, Some(None)) {
            continue;
        }
        // (which has just finished, perhaps: the container is gone then, its disk is saved)
        if hold.is_some() && Rest::of(name).is_some() {
            rest.save();
        }
        rest.remove();
    }
}

/// Where the changes of the disk of a container are.
fn upper_of(container: &str) -> Result<PathBuf, String> {
    let field = "{{.GraphDriver.Data.UpperDir}}";
    let upper = podman(&["container", "inspect", "-f", field, container])?;
    if upper.starts_with('/') {
        Ok(PathBuf::from(upper))
    } else {
        Err(
            "Podman's storage on this computer is not an overlay, which the disks of the \
             machines need (`marionnet doctor` says more)"
                .into(),
        )
    }
}

/// Pack the changes of a disk into the COW file. The machine has ended: nothing moves.
fn pack(upper: &Path, cow: &Path) -> Result<(), String> {
    let mut part = cow.as_os_str().to_owned();
    part.push(".part");
    let done = tar(&[
        "--exclude=./run/*".as_ref(),
        "--exclude=./tmp/*".as_ref(),
        "-C".as_ref(),
        upper.as_os_str(),
        "-cf".as_ref(),
        &part,
        ".".as_ref(),
    ])
    .and_then(|_| std::fs::rename(&part, cow).map_err(|e| e.to_string()));
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

/// What the machine's other users own in its shared folder is not, on this side, this user's:
/// it could be neither archived with the project nor removed. A User-Mode Linux guest has no
/// such files (its `chown` is refused).
fn own(hostfs: &Path) -> Result<(), String> {
    if reopen(hostfs) || unsafe { libc::geteuid() } == 0 {
        return Ok(());
    }
    let folder = hostfs.display().to_string();
    podman(&["unshare", "chown", "-R", "-h", "0:0", &folder])?;
    reopen(hostfs);
    Ok(())
}

// ---- the control socket --------------------------------------------------------------------

const MAGIC: u32 = 0xcafe_babe;
const HEADER: usize = 12;
const MAX_DATA: usize = 512;

/// The words of an mconsole request (`struct mconsole_request`); `None` when it is none.
fn request(datagram: &[u8]) -> Option<String> {
    let word = |i: usize| Some(u32::from_ne_bytes(datagram.get(i..i + 4)?.try_into().ok()?));
    if word(0)? != MAGIC {
        return None;
    }
    let len = (word(8)? as usize).min(datagram.len().saturating_sub(HEADER));
    Some(String::from_utf8_lossy(&datagram[HEADER..HEADER + len]).into_owned())
}

/// An mconsole reply (`struct mconsole_reply`), in one part.
fn reply(result: Result<&str, &str>) -> Vec<u8> {
    let text = result.unwrap_or_else(|e| e).as_bytes();
    let n = text.len().min(MAX_DATA - 1);
    let mut b = vec![0u8; HEADER + MAX_DATA];
    b[0..4].copy_from_slice(&u32::from(result.is_err()).to_ne_bytes());
    b[8..12].copy_from_slice(&(n as u32).to_ne_bytes());
    b[HEADER..HEADER + n].copy_from_slice(&text[..n]);
    b
}

fn answer(socket: &UnixDatagram, to: &SocketAddr, result: Result<&str, &str>) {
    let _ = if to.as_pathname().is_some() || to.as_abstract_name().is_some() {
        socket.send_to_addr(&reply(result), to)
    } else {
        Ok(0)
    };
}

// ---- the machine ---------------------------------------------------------------------------

enum Event {
    /// A request on the control socket.
    Request(String, SocketAddr),
    /// SIGINT or SIGTERM.
    PowerOff,
    /// The container has ended.
    Ended,
}

struct Machine {
    line: CommandLine,
    umid: String,
    container: String,
    image: String,
    cow: Option<PathBuf>,
    hostfs: PathBuf,
    control: PathBuf,
    cards: Vec<Card>,
    log: Option<File>,
    started: Instant,
    /// Where the changes of its disk are.
    upper: Option<PathBuf>,
    // once it runs
    pid: i32,
    /// A handle on that very process, never on a later one with the same number.
    pidfd: Option<Arc<OwnedFd>>,
    /// Our end of the pipe where its init waits for the network cards: open as long as the
    /// machine lives, since a reader that comes late to a pipe without a writer waits for ever.
    go: Option<File>,
    plugs: Vec<Child>,
    suspended: bool,
    /// How much of the boot's log went to Marionnet's console journal.
    journalled: u64,
}

impl Machine {
    fn log(&mut self, what: &str) {
        let t = self.started.elapsed().as_millis();
        if let Some(f) = &mut self.log {
            let _ = writeln!(f, "{t:>6} ms  {what}");
        }
    }

    /// Say (in `file`) why the machine does not run, or what it lost.
    fn complain(&mut self, file: &str, why: &str) {
        self.log(why);
        eprintln!("marionnet-container: {}: {why}", self.umid);
        let _ = std::fs::write(self.control.join(file), format!("{why}\n"));
    }

    fn new(line: CommandLine) -> Result<Machine, String> {
        let umid = line.get("umid").ok_or("no umid= given")?.to_string();
        let hostfs = PathBuf::from(line.get("hostfs").ok_or("no hostfs= given")?);
        let control = PathBuf::from(line.get("control").ok_or("no control= given")?);
        let (cow, image_file) = line
            .get("ubda")
            .and_then(|v| v.rsplit_once(','))
            .ok_or("no ubda=COW,IMAGE given")?;
        let image = super::image_of_file(Path::new(image_file))
            .ok_or_else(|| format!("{image_file} names no container image"))?;
        std::fs::create_dir_all(&control).map_err(|e| format!("{}: {e}", control.display()))?;
        for stale in [super::ERROR_FILE, super::LOST_FILE, "mconsole", "pid"] {
            let _ = std::fs::remove_file(control.join(stale));
        }
        Ok(Machine {
            container: format!("marionnet-{umid}-{}", std::process::id()),
            image,
            cow: (!cow.is_empty()).then(|| PathBuf::from(cow)),
            cards: cards(&line),
            log: File::create(control.join("log")).ok(),
            started: Instant::now(),
            upper: None,
            pid: 0,
            pidfd: None,
            go: None,
            plugs: vec![],
            suspended: false,
            journalled: 0,
            umid,
            hostfs,
            control,
            line,
        })
    }

    /// Send a signal to the first process of the machine.
    fn signal(&self, signal: i32) {
        if let Some(fd) = &self.pidfd {
            let none = std::ptr::null::<libc::siginfo_t>();
            unsafe {
                libc::syscall(libc::SYS_pidfd_send_signal, fd.as_raw_fd(), signal, none, 0);
            }
        }
    }

    /// Create the container; where the changes of its disk will be.
    fn create(&self) -> Result<PathBuf, String> {
        let hostfs = self.hostfs.display().to_string();
        let mount = format!(
            "type=bind,{},target=/mnt/hostfs",
            csv(&format!("source={hostfs}"))
        );
        let forward = match self.line.get("guestkind") {
            Some("router") => 1,
            _ => 0,
        };
        let owner = format!("{OWNER_LABEL}={}", crate::remains::myself());
        let pidfile = self.control.join("pid").display().to_string();
        let mut args: Vec<String> = [
            "create",
            // one of this very name is an orphan: its process had the number of this one
            "--replace",
            "--name",
            &self.container,
            "--label",
            &owner,
            "--hostname",
            host_name(&self.umid),
            // the image is downloaded beforehand, never by a start
            "--pull=never",
            "--network=none",
            "--no-hosts",
            "--systemd=false",
            // its processes are its own, and the init is the first, whatever Podman's
            // configuration says: at the end it signals all those it sees
            "--pid=private",
            "--init=false",
            "--user=0:0",
            "--log-driver=none",
            "--pidfile",
            &pidfile,
            // no volume: all that the machine writes is on its disk
            "--image-volume=ignore",
            "--mount",
            &mount,
            "--tmpfs=/run:rw,mode=755,tmpcopyup",
            "--cap-add",
            CAPABILITIES,
            // /proc/sys can be written: it is the machine's own network
            "--security-opt=unmask=/proc/sys",
            // this computer's proxy, and its password, are not the machine's
            "--http-proxy=false",
            "--security-opt=label=disable",
            // a plain Linux's limits (Quagga's daemons do not start with more than 1024)
            "--ulimit=nofile=1024:1024",
        ]
        .map(String::from)
        .to_vec();
        for (label, value) in self.rest().labels() {
            args.extend(["--label".into(), format!("{label}={value}")]);
        }
        if let Some(zone) = time_zone(self.line.get("timezone"), Path::new("/")) {
            args.extend(["--tz".into(), zone.into()]);
        }
        // a kernel's own defaults, not those of this computer's network
        let mut settings = vec![
            format!("net.ipv4.ip_forward={forward}"),
            "net.ipv4.conf.all.rp_filter=0".into(),
            "net.ipv4.conf.default.rp_filter=0".into(),
        ];
        if super::has_ipv6() {
            settings.extend([
                format!("net.ipv6.conf.all.forwarding={forward}"),
                "net.ipv6.conf.all.disable_ipv6=0".into(),
                "net.ipv6.conf.default.disable_ipv6=0".into(),
            ]);
        }
        for s in settings {
            args.extend(["--sysctl".into(), s]);
        }
        if std::fs::metadata("/dev/net/tun").is_ok_and(|m| m.file_type().is_char_device()) {
            args.push("--device=/dev/net/tun".into());
        }
        args.extend(
            [
                "--entrypoint=/bin/bash",
                &self.image,
                "/mnt/hostfs/marionnet-container-init",
            ]
            .map(String::from),
        );
        podman(&args).map_err(|e| {
            if e == NO_PODMAN || e.starts_with(NO_ANSWER) {
                e
            } else if has_image(&self.image) == Ok(false) {
                format!(
                    "the image {0} is not on this computer: `marionnet images fetch {0}` \
                     downloads it",
                    super::images::short_name(&self.image)
                )
            } else {
                format!("Podman cannot create the machine: {e}")
            }
        })?;
        upper_of(&self.container)
    }

    /// Unpack the disk's state, if there is one, into the container just created.
    fn restore(&mut self) -> Result<(), String> {
        let (Some(cow), Some(upper)) = (self.cow.clone(), self.upper.clone()) else {
            return Ok(());
        };
        let size = match std::fs::metadata(&cow) {
            Ok(m) => m.len(),
            // it exists from the start, as a kernel's does: the history copies it
            Err(_) => return std::fs::write(&cow, b"").map_err(|e| e.to_string()),
        };
        if size == 0 {
            return Ok(());
        }
        if !super::is_container_disk(&cow) {
            return Err(
                "the saved disk of this machine belongs to a User-Mode Linux guest: a container \
                 cannot read it"
                    .into(),
            );
        }
        tar(&[
            "-C".as_ref(),
            upper.as_os_str(),
            "-xf".as_ref(),
            cow.as_os_str(),
        ])
        .map_err(|e| format!("the saved disk cannot be unpacked ({e})"))?;
        self.log(&format!("disk state restored: {size} bytes"));
        Ok(())
    }

    fn save(&mut self) -> Result<(), String> {
        let (Some(cow), Some(upper)) = (self.cow.clone(), self.upper.clone()) else {
            return Ok(());
        };
        pack(&upper, &cow)?;
        let size = std::fs::metadata(&cow).map(|m| m.len()).unwrap_or(0);
        self.log(&format!("disk state saved: {size} bytes"));
        Ok(())
    }

    /// What it leaves when this program is gone.
    fn rest(&self) -> Rest {
        Rest {
            container: self.container.clone(),
            cow: self.cow.clone(),
            hostfs: self.hostfs.clone(),
            control: self.control.clone(),
        }
    }

    /// Plug the network cards into their hublets and give them their addresses.
    fn plug(&mut self) -> Result<(), String> {
        if self.cards.is_empty() {
            return Ok(());
        }
        let ns = Namespaces::of(self.pid)?;
        let program = format!("{}vde_plug2tap", crate::sim::vde_prefix());
        for (i, c) in self.cards.iter().enumerate() {
            let plug = ns
                .command(&program)
                .arg("-s")
                .arg(&c.hublet)
                .arg(format!("eth{i}"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("{program}: {e}"))?;
            self.plugs.push(plug);
        }
        // the cards as the container sees them
        let t0 = Instant::now();
        let dev = format!("/proc/{}/net/dev", self.pid);
        loop {
            let there = std::fs::read_to_string(&dev).unwrap_or_default();
            let missing = (0..self.cards.len()).find(|i| {
                !there
                    .lines()
                    .any(|l| l.trim_start().starts_with(&format!("eth{i}:")))
            });
            let Some(i) = missing else { break };
            let gone = self.plugs[i].try_wait().ok().flatten();
            if gone.is_some() || t0.elapsed() > PLUG_DEADLINE {
                return Err(format!(
                    "eth{i} cannot be plugged: vde_plug2tap {} (is /dev/net/tun usable? \
                     `marionnet doctor` checks it)",
                    gone.map_or("does not answer".to_string(), |s| format!("ended, {s}"))
                ));
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        let parameters = std::fs::read(self.hostfs.join("boot_parameters"))
            .map(|b| net::parameters(&String::from_utf8_lossy(&b)))
            .unwrap_or_default();
        let macs: Vec<String> = self.cards.iter().map(|c| c.mac.clone()).collect();
        // One by one, and what one refuses (a gateway out of reach) does not stop the others.
        // `ip -force -batch` goes on after the refusals of the kernel only: at a text that it
        // cannot read, half an IPv6 address, it ends, and the cards after that one had nothing.
        for line in net::commands(&macs, &parameters) {
            let out = ns
                .command("ip")
                .args(line.split(' '))
                .stdin(Stdio::null())
                .output()
                .map_err(|e| format!("ip: {e}"))?;
            if !out.status.success() {
                let why = String::from_utf8_lossy(&out.stderr);
                let why: Vec<&str> = why.split_whitespace().collect();
                self.log(&format!("refused: ip {line} ({})", why.join(" ")));
            }
        }
        Ok(())
    }

    fn boot(&mut self, events: &Sender<Event>) -> Result<(), String> {
        let h = self.hostfs.clone();
        let put = |name: &str, text: &str| {
            new_guest_file(&h.join(name), text, 0o666).map_err(|e| format!("{}: {e}", h.display()))
        };
        put("marionnet-container-init", INIT)?;
        put(
            "container-parameters",
            &guest_parameters(&self.line, &self.image),
        )?;
        put("container-boot.log", "")?;
        // the machine's init waits for a line in this pipe before it runs anything
        let plugged = h.join("container.plugged");
        let _ = std::fs::remove_file(&plugged);
        let path = std::ffi::CString::new(plugged.as_os_str().as_bytes())
            .map_err(|_| "a directory with a NUL in its name")?;
        if unsafe { libc::mkfifo(path.as_ptr(), 0o600) } != 0 {
            return Err(io_error("mkfifo"));
        }
        let mut go = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&plugged)
            .map_err(|e| format!("{}: {e}", plugged.display()))?;

        self.upper = Some(self.create()?);
        self.log(&format!("created from {}", self.image));
        self.restore()?;
        podman(&["start", &self.container])
            .map_err(|e| format!("Podman cannot start the machine: {e}"))?;
        self.pid = pid_of(&self.control).ok_or("the machine ended as soon as it started")?;
        self.log(&format!("started, process {}", self.pid));
        self.pidfd = Some(watch_the_end(self.pid, events.clone())?);
        self.plug()?;
        self.log(&format!("{} network cards plugged", self.cards.len()));
        go.write_all(b"go\n").map_err(|e| e.to_string())?;
        self.go = Some(go);
        Ok(())
    }

    /// Open the window of a console: the terminal emulator Marionnet asks for, with a
    /// shell of the machine in it.
    fn open_terminal(&mut self) -> Result<(), String> {
        let spec = self.line.get("xterm").unwrap_or("xterm,-T,-e").to_string();
        let v: Vec<&str> = spec.split(',').collect();
        let [emulator, title, exec] = v[..] else {
            return Err(format!("xterm={spec}: not three words"));
        };
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut window = Command::new(emulator)
            .arg(title)
            .arg(format!(
                "{} ({})",
                self.umid,
                super::images::short_name(&self.image)
            ))
            .arg(exec)
            .arg(me)
            .arg("terminal")
            .arg(&self.container)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("{emulator}: {e}"))?;
        std::thread::spawn(move || {
            let _ = window.wait();
        });
        Ok(())
    }

    /// Every process of the container.
    fn processes(&self) -> Vec<i32> {
        let ns = |pid: &str| std::fs::read_link(format!("/proc/{pid}/ns/pid")).ok();
        let ours = ns(&self.pid.to_string());
        std::fs::read_dir("/proc")
            .map(|d| {
                d.flatten()
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
                    .filter(|n| ours.is_some() && ns(n) == ours)
                    .filter_map(|n| n.parse().ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Suspend or resume. The kernel answers for a frozen machine (a ping, say): its network
    /// cards stop with it.
    fn suspend(&mut self, on: bool) {
        if on == self.suspended {
            return;
        }
        let signal = if on { libc::SIGSTOP } else { libc::SIGCONT };
        for p in &self.plugs {
            kill(p.id() as i32, signal);
        }
        let verb = if on { "pause" } else { "unpause" };
        if let Err(e) = podman(&[verb, &self.container]) {
            // no freezer for this user (a session without systemd): the processes one by one
            self.log(&format!("podman {verb}: {e}; by signals"));
            for p in self.processes() {
                kill(p, signal);
            }
        }
        self.suspended = on;
        self.log(if on { "suspended" } else { "resumed" });
    }

    /// The boot's log, as it grows, to the console journal when Marionnet keeps one.
    fn journal(&mut self) {
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let kept = unsafe { libc::fstat(1, &mut st) } == 0
            && matches!(st.st_mode & libc::S_IFMT, libc::S_IFREG | libc::S_IFIFO);
        if !kept {
            return;
        }
        let Some(mut f) = guest_file(&self.hostfs.join("container-boot.log")) else {
            return;
        };
        let mut new = vec![];
        if f.seek(SeekFrom::Start(self.journalled)).is_ok() && f.read_to_end(&mut new).is_ok() {
            self.journalled += new.len() as u64;
            let _ = std::io::stdout().write_all(&new);
            let _ = std::io::stdout().flush();
        }
    }

    /// Serve the control socket until the machine has ended.
    fn live(&mut self, socket: &UnixDatagram, events: &std::sync::mpsc::Receiver<Event>) {
        let mut stopping: Option<Instant> = None;
        loop {
            let event = events.recv_timeout(Duration::from_secs(1));
            self.journal();
            if stopping.is_some_and(|t| t.elapsed() > STOP_DEADLINE) {
                self.log("the shutdown takes too long: killed");
                self.signal(libc::SIGKILL);
            }
            let (request, from) = match event {
                Ok(Event::Ended) => return,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
                Ok(Event::PowerOff) => {
                    self.log("asked to end");
                    self.signal(libc::SIGKILL);
                    continue;
                }
                Ok(Event::Request(r, from)) => (r, from),
            };
            let done: Result<String, String> = match request.split_whitespace().next() {
                Some("version") => Ok(format!("marionnet-container {}", self.container)),
                Some("cad") => {
                    self.log("stop");
                    self.suspend(false);
                    stopping.get_or_insert_with(Instant::now);
                    self.signal(libc::SIGTERM);
                    Ok(String::new())
                }
                Some("halt" | "reboot") => {
                    self.log("power off");
                    self.signal(libc::SIGKILL);
                    Ok(String::new())
                }
                // what precedes a `halt`: it does all of it
                Some("sysrq") => Ok(String::new()),
                // the answer first: Marionnet waits for it with its session locked, and the
                // machine is cut off at once, frozen a moment later
                Some(verb @ ("stop" | "go")) => {
                    answer(socket, &from, Ok(""));
                    self.suspend(verb == "stop");
                    continue;
                }
                Some("config") if request.ends_with("=xterm") => {
                    self.open_terminal().map(|_| String::new())
                }
                _ => Err("Unknown command".into()),
            };
            answer(
                socket,
                &from,
                done.as_ref().map(String::as_str).map_err(String::as_str),
            );
        }
    }

    fn run(&mut self) -> i32 {
        // of this program, and of its guardian after it
        let folder = self.control.parent();
        let _hold = folder.and_then(crate::recovery::Hold::shared);
        // before any thread: a guardian that keeps no lock of one
        let mut guardian = match start_guardian(self.rest()) {
            Ok(g) => g,
            Err(e) => {
                self.complain(super::ERROR_FILE, &e);
                return 1;
            }
        };
        let (tx, rx) = channel();
        forward_signals(tx.clone());
        let socket = match UnixDatagram::bind(self.control.join("mconsole")) {
            Ok(s) => Arc::new(s),
            Err(e) => {
                let why = format!("{}: {e}", self.control.display());
                self.complain(super::ERROR_FILE, &why);
                return 1;
            }
        };
        let (requests, reader) = (tx.clone(), socket.clone());
        std::thread::spawn(move || {
            let mut b = [0u8; HEADER + MAX_DATA];
            while let Ok((n, from)) = reader.recv_from(&mut b) {
                if let Some(r) = request(&b[..n]) {
                    if ["cad", "halt", "reboot"].iter().any(|v| r.starts_with(v)) {
                        TOLD.store(true, Ordering::Relaxed);
                    }
                    if requests.send(Event::Request(r, from)).is_err() {
                        return;
                    }
                }
            }
        });
        let booted = self.boot(&tx);
        BOOTED.store(true, Ordering::Relaxed);
        let status = match booted {
            Ok(()) => {
                for i in 0.. {
                    match self.line.get(&format!("con{i}")) {
                        Some("xterm") => {
                            if let Err(e) = self.open_terminal() {
                                self.log(&e);
                            }
                        }
                        Some(_) => {}
                        None => break,
                    }
                }
                std::thread::spawn(look_for_orphans);
                self.live(&socket, &rx);
                self.log("ended");
                self.journal();
                if let Err(e) = self.save() {
                    let why = format!("the disk of {} was not saved: {e}", self.umid);
                    self.complain(super::LOST_FILE, &why);
                }
                if let Err(e) = own(&self.hostfs) {
                    self.log(&format!("the shared folder: {e}"));
                }
                0
            }
            Err(e) => {
                self.complain(super::ERROR_FILE, &e);
                1
            }
        };
        for p in &mut self.plugs {
            let _ = p.kill();
            let _ = p.wait();
        }
        for f in ["mconsole", "pid"] {
            let _ = std::fs::remove_file(self.control.join(f));
        }
        self.log("done");
        let _ = guardian.write_all(b".");
        status
    }
}

/// The first process of the machine whose folder is `control`, as Podman wrote it.
fn pid_of(control: &Path) -> Option<i32> {
    let text = std::fs::read_to_string(control.join("pid")).ok()?;
    text.trim().parse().ok()
}

/// Tell when the process `pid` has ended (the container's first: it ends with it); a handle
/// on it.
fn watch_the_end(pid: i32, events: Sender<Event>) -> Result<Arc<OwnedFd>, String> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
    if fd < 0 {
        return Err("the machine ended as soon as it started".into());
    }
    let fd = Arc::new(unsafe { OwnedFd::from_raw_fd(fd) });
    let watched = fd.clone();
    std::thread::spawn(move || {
        let mut p = libc::pollfd {
            fd: watched.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        while unsafe { libc::poll(&mut p, 1, -1) } < 0 {}
        let _ = events.send(Event::Ended);
    });
    Ok(fd)
}

/// Signals that are waited for, not handled; to be made before the threads, which inherit it
/// (what [`Command`] runs does not).
struct Signals(libc::sigset_t);

impl Signals {
    fn block(signals: &[i32]) -> Signals {
        let mut set: libc::sigset_t = unsafe { std::mem::zeroed() };
        unsafe {
            libc::sigemptyset(&mut set);
            for &s in signals {
                libc::sigaddset(&mut set, s);
            }
            libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        }
        Signals(set)
    }

    fn wait(&self) -> i32 {
        let mut signal = 0;
        while unsafe { libc::sigwait(&self.0, &mut signal) } != 0 {}
        signal
    }
}

/// SIGINT and SIGTERM, received by a thread of their own.
fn forward_signals(events: Sender<Event>) {
    let signals = Signals::block(&[libc::SIGINT, libc::SIGTERM]);
    std::thread::spawn(move || loop {
        signals.wait();
        TOLD.store(true, Ordering::Relaxed);
        if events.send(Event::PowerOff).is_err() {
            return;
        }
    });
}

/// A machine, from its command line to its end.
pub fn run(args: &[String]) -> i32 {
    die_with_the_parent();
    match Machine::new(CommandLine::new(args)) {
        Ok(mut m) => m.run(),
        Err(e) => {
            eprintln!("marionnet-container: {e}");
            2
        }
    }
}

// ---- what the windows run ------------------------------------------------------------------

/// `marionnet-container terminal CONTAINER`: the inside of a console's window.
///
/// The shell waits for the end of the startup configuration, as a guest's login prompt does.
/// When the window is closed, the shell gets the hang-up a real terminal would give it: Podman
/// would leave it running.
pub fn terminal(container: &str) -> i32 {
    let signals = Signals::block(&[libc::SIGHUP, libc::SIGCHLD]);
    let mark = format!("/run/marionnet-terminal.{}", std::process::id());
    let shell = format!(
        "echo $$ > {mark}\n\
         for ((i = 0; i < 300; i++)); do\n\
         \x20 [[ ! -e /run/marionnet-booted ]] || break\n\
         \x20 ((i != 20)) || echo 'The startup configuration is still running...'\n\
         \x20 sleep 0.1\n\
         done\n\
         cd; exec bash -l"
    );
    let term = std::env::var("TERM").unwrap_or_else(|_| "xterm".into());
    let podman_exec = Command::new("podman")
        .args(["exec", "-it", "--detach-keys="])
        .args(["-e", &format!("TERM={term}"), "-e", "HOME=/root"])
        .args([container, "bash", "-c", &shell])
        .spawn();
    let mut child = match podman_exec {
        Ok(c) => c,
        Err(e) => {
            eprintln!("podman: {e}");
            std::thread::sleep(Duration::from_secs(5));
            return 1;
        }
    };
    loop {
        if signals.wait() == libc::SIGHUP {
            let hang_up = format!("read -r p < {mark} && kill -HUP $p; rm -f {mark}");
            let _ = podman(&["exec", container, "bash", "-c", &hang_up]);
            let _ = child.kill();
            let _ = child.wait();
            return 0;
        }
        // the student left the shell, or the machine has ended
        if let Ok(Some(s)) = child.try_wait() {
            return s.code().unwrap_or(0);
        }
    }
}

/// `marionnet-container telnet CONTROL PORT TIMEOUT`: a telnet to a daemon that listens on the
/// machine itself (a Quagga terminal), from inside its network; it waits for the machine and
/// for the daemon, like `marionnet_telnet.sh`.
pub fn telnet(control: &Path, port: u16, timeout: u64) -> i32 {
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let umid = control
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let give_up = |why: &str| {
        println!("{why}");
        println!("Press Enter to close.");
        let _ = std::io::stdin().read_line(&mut String::new());
        1
    };
    let pid = loop {
        match pid_of(control) {
            Some(p) => break p,
            None if Instant::now() > deadline => {
                return give_up(&format!("{umid} did not start within {timeout} s"))
            }
            None => std::thread::sleep(Duration::from_millis(200)),
        }
    };
    if let Err(e) = Namespaces::of(pid).and_then(|ns| ns.join().map_err(|e| e.to_string())) {
        return give_up(&format!("the network of {umid} cannot be entered: {e}"));
    }
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        if Instant::now() > deadline {
            return give_up(&format!(
                "{umid}: nothing answers on port {port} after {timeout} s"
            ));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    let e = Command::new("telnet")
        .args(["127.0.0.1", &port.to_string()])
        .exec();
    give_up(&match e.kind() {
        // "denied" comes from a folder of the PATH this user cannot enter, when no other has it
        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied => {
            "telnet is not installed on this computer (`marionnet doctor` says how)".to_string()
        }
        _ => format!("telnet: {e}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(words: &[&str]) -> CommandLine {
        CommandLine::new(&words.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn the_time_zone_is_the_one_asked_for_or_the_computer_s_if_it_has_one() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        assert_eq!(time_zone(None, root), None);
        assert_eq!(time_zone(Some("Europe/Rome"), root), None);
        std::fs::create_dir_all(root.join("usr/share/zoneinfo/Europe")).unwrap();
        std::fs::write(root.join("usr/share/zoneinfo/Europe/Rome"), "TZif").unwrap();
        assert_eq!(time_zone(Some("Europe/Rome"), root), Some("Europe/Rome"));
        std::fs::create_dir(root.join("etc")).unwrap();
        // a link to a zone that is not there is no zone
        std::os::unix::fs::symlink("../usr/share/zoneinfo/Mars", root.join("etc/localtime"))
            .unwrap();
        assert_eq!(time_zone(None, root), None);
        std::fs::remove_file(root.join("etc/localtime")).unwrap();
        std::fs::write(root.join("etc/localtime"), "TZif").unwrap();
        assert_eq!(time_zone(None, root), Some("local"));
        assert_eq!(time_zone(Some("Mars/Olympus"), root), Some("local"));
    }

    #[test]
    fn what_podman_complains_of() {
        let warning =
            r#"time="2026-12-23T21:37:15Z" level=warning msg="\"/\" is not a shared mount""#;
        assert_eq!(complaint(""), None);
        assert_eq!(complaint(warning), None);
        let error = "Error: creating container storage: no space left on device";
        let said = complaint(&format!("{warning}\n{error}\n"));
        assert_eq!(said.as_deref(), Some(&error[7..]));
        // all that it ran was killed, and it has not seen it: it ends as for an image it lacks
        let lost = r#"time="2026-12-23T21:37:15Z" level=error msg="invalid internal status, try resetting the pause process with \"podman system migrate\": cannot re-exec process to join the existing user namespace""#;
        assert_eq!(
            complaint(&format!("{warning}\n{lost}\n")).as_deref(),
            Some(
                "invalid internal status, try resetting the pause process with \"podman system \
                 migrate\": cannot re-exec process to join the existing user namespace"
            )
        );
    }

    #[test]
    fn a_uml_command_line() {
        let l = line(&[
            "console_no=2",
            "eth0=daemon,02:04:06:00:00:01,unix,/tmp/m/hublet-1/ctl",
            "eth1=daemon,02:04:06:00:00:02,unix,/tmp/a,b/hublet-2/ctl",
            "ubda=/tmp/x/m1.cow,/usr/share/f/machine-kathara-base",
            "umid=m1",
            "root=98:0",
            "debug_mode=",
            "con0=xterm",
            "con1=xterm",
        ]);
        assert_eq!(l.get("umid"), Some("m1"));
        assert_eq!(l.get("debug_mode"), None);
        assert_eq!(
            cards(&l),
            vec![
                Card {
                    mac: "02:04:06:00:00:01".into(),
                    hublet: "/tmp/m/hublet-1".into()
                },
                Card {
                    mac: "02:04:06:00:00:02".into(),
                    hublet: "/tmp/a,b/hublet-2".into()
                }
            ]
        );
        let p = guest_parameters(&l, "docker.io/kathara/base");
        assert!(p.contains("export console_no='2'\n"));
        assert!(p.contains("export exam=''\n"));
        assert!(p.contains("export virtual_disk='docker.io/kathara/base'\n"));
    }

    #[test]
    fn the_control_socket_speaks_the_kernel_s_protocol() {
        let mut d = vec![0u8; HEADER + MAX_DATA];
        d[0..4].copy_from_slice(&MAGIC.to_ne_bytes());
        d[4..8].copy_from_slice(&2u32.to_ne_bytes());
        d[8..12].copy_from_slice(&3u32.to_ne_bytes());
        d[HEADER..HEADER + 3].copy_from_slice(b"cad");
        assert_eq!(request(&d).as_deref(), Some("cad"));
        d[0] ^= 1;
        assert_eq!(request(&d), None);
        assert_eq!(request(b"short"), None);
        // a length beyond the datagram's end
        let mut d = MAGIC.to_ne_bytes().to_vec();
        d.extend([0; 4]);
        d.extend(500u32.to_ne_bytes());
        d.extend(b"go");
        assert_eq!(request(&d).as_deref(), Some("go"));
        let r = reply(Err("Unknown command"));
        assert_eq!(r.len(), HEADER + MAX_DATA);
        assert_eq!(r[0..4], 1u32.to_ne_bytes());
        assert_eq!(&r[HEADER..HEADER + 7], b"Unknown");
        assert_eq!(reply(Ok(""))[0..12], [0u8; 12]);
        assert_eq!(reply(Ok(&"x".repeat(900))).len(), HEADER + MAX_DATA);
    }

    #[test]
    fn mount_fields_are_csv() {
        assert_eq!(csv("source=/a b,c:d"), "\"source=/a b,c:d\"");
        assert_eq!(csv("source=/a\"b"), "\"source=/a\"\"b\"");
    }

    #[test]
    fn the_init_parses_with_bash() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("init");
        std::fs::write(&f, INIT).unwrap();
        assert!(Command::new("bash")
            .arg("-n")
            .arg(&f)
            .status()
            .unwrap()
            .success());
    }

    #[test]
    fn a_process_s_end_is_seen() {
        let mut child = Command::new("sleep").arg("0.2").spawn().unwrap();
        let (tx, rx) = channel();
        watch_the_end(child.id() as i32, tx).unwrap();
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(Event::Ended)
        ));
        let _ = child.wait();
    }
}
