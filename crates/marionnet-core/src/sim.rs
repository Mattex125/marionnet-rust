// The simulation level's processes: spawner, VDE programs, wirefilter, slirpvde, xterm.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Ported from the oracle's `simulation_level.ml` (processes and their command lines) and
//! `switch.ml` (the management-socket conversation of a running `vde_switch`).
//!
//! - **Spawner.** Every long-lived process is forked by ONE permanent thread, through
//!   `setpriv --pdeathsig KILL -- <program> <args>`: the parent-death signal is tied to the
//!   forking thread, so that thread must live as long as the simulation (FASE1 § 2.3).
//! - **Death monitor.** A waiter thread per child reaps it; if the child was still monitored
//!   (it was not terminated on purpose), its pid is sent to the death channel. What a UML
//!   kernel leaves is killed first (`remains`).
//! - **Sockets.** A VDE program is ready when its socket appears in `/proc/net/unix`; the
//!   names are `<working dir>/<prefix><digits>`, as the oracle draws them.

use crate::ocaml::Rng;
use crate::remains;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub type DeathTx = Sender<u32>;

struct SpawnReq {
    program: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    stdout: Option<std::fs::File>,
    uml: bool,
    /// Its component does not go on without it.
    monitored: bool,
}

/// A spawned process.
#[derive(Debug, Clone)]
pub struct Process {
    pub pid: u32,
    pub program: String,
    pub args: Vec<String>,
    pub born: Instant,
    /// How many processes, each dead as soon as it began, it takes the place of.
    pub replaces: u32,
    monitored: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    /// Socket files to remove when the process is terminated.
    pub sockets: Vec<PathBuf>,
}

impl Process {
    pub fn is_alive(&self) -> bool {
        !self.done.load(Ordering::SeqCst)
    }
    pub fn stop_monitoring(&self) {
        self.monitored.store(false, Ordering::SeqCst);
    }
    fn signal(&self, sig: i32) {
        if self.is_alive() {
            unsafe {
                libc::kill(self.pid as i32, sig);
            }
        }
    }
    /// `process#terminate`: SIGINT, then SIGKILL until it is gone (ten tries). (The original
    /// waits 100 ms before the first signal, and after each one: a network has hundreds of
    /// processes, and these end at once.)
    pub fn terminate(&self) {
        self.stop_monitoring();
        self.signal(libc::SIGINT);
        for _ in 0..10 {
            if self.ends_within(Duration::from_millis(100)) {
                break;
            }
            self.signal(libc::SIGKILL);
        }
        for s in &self.sockets {
            let _ = std::fs::remove_file(s);
        }
    }
    pub fn ends_within(&self, time: Duration) -> bool {
        let asked = Instant::now();
        while self.is_alive() && asked.elapsed() < time {
            std::thread::sleep(Duration::from_millis(1));
        }
        !self.is_alive()
    }
    /// SIGSTOP / SIGCONT.
    pub fn stop(&self) {
        self.signal(libc::SIGSTOP);
    }
    pub fn cont(&self) {
        self.signal(libc::SIGCONT);
    }
}

/// The permanent spawner thread.
pub struct Spawner {
    tx: Mutex<Sender<(SpawnReq, Reply)>>,
    plugged: Mutex<Plugged>,
}

type Reply = Sender<std::io::Result<Process>>;

/// The programs plugged into each switch, by the folder of its sockets: has each one ended?
type Plugged = HashMap<PathBuf, Vec<Arc<AtomicBool>>>;

impl Spawner {
    pub fn new(death: DeathTx) -> std::io::Result<Spawner> {
        let (tx, rx) = channel::<(SpawnReq, Reply)>();
        // An input that never sends anything, kept open for the whole run: a vde_switch with
        // a closed stdin would leave its console loop.
        let (rd, wr) = {
            let mut fds = [0i32; 2];
            unsafe {
                libc::pipe(fds.as_mut_ptr());
                (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))
            }
        };
        let setpriv = setpriv_is_usable();
        std::thread::Builder::new()
            .name("spawner".into())
            .spawn(move || {
                let _keep_writer_open = wr;
                while let Ok((r, answer)) = rx.recv() {
                    let stdin = rd
                        .try_clone()
                        .map(Stdio::from)
                        .unwrap_or_else(|_| Stdio::null());
                    let mut cmd = if setpriv {
                        let mut c = Command::new("setpriv");
                        c.args(["--pdeathsig", "KILL", "--", &r.program]);
                        c
                    } else {
                        Command::new(&r.program)
                    };
                    let (out, err) = match &r.stdout {
                        Some(f) => (
                            f.try_clone()
                                .map(Stdio::from)
                                .unwrap_or_else(|_| Stdio::null()),
                            f.try_clone()
                                .map(Stdio::from)
                                .unwrap_or_else(|_| Stdio::null()),
                        ),
                        None => (Stdio::null(), Stdio::null()),
                    };
                    let uml = r.uml.then(remains::new_id);
                    cmd.args(&r.args)
                        .envs(r.env.iter().map(|(k, v)| (k, v)))
                        .envs(uml.iter().map(|id| (remains::VARIABLE, id)))
                        .stdin(stdin)
                        .stdout(out)
                        .stderr(err);
                    if !r.uml {
                        // Ctrl+C in the terminal is said to Marionnet, which may ask what to
                        // do with the project first, and not to a network that is running (a
                        // kernel opens a session for itself).
                        cmd.process_group(0);
                    }
                    let spawned = cmd.spawn().map(|mut child| {
                        let p = Process {
                            pid: child.id(),
                            program: r.program.clone(),
                            args: r.args.clone(),
                            born: Instant::now(),
                            replaces: 0,
                            monitored: Arc::new(AtomicBool::new(r.monitored)),
                            done: Arc::new(AtomicBool::new(false)),
                            sockets: vec![],
                        };
                        let (m, d, pid, death) =
                            (p.monitored.clone(), p.done.clone(), p.pid, death.clone());
                        let uml = uml.map(|id| (remains::Guard::over(pid, &id), id));
                        std::thread::spawn(move || {
                            if let Some((guard, id)) = uml {
                                remains::wait_unreaped(pid);
                                remains::clean_up_after(pid, &id);
                                guard.dismiss();
                            }
                            let _ = child.wait();
                            d.store(true, Ordering::SeqCst);
                            if m.load(Ordering::SeqCst) {
                                let _ = death.send(pid);
                            }
                        });
                        p
                    });
                    let _ = answer.send(spawned);
                }
            })?;
        Ok(Spawner {
            tx: Mutex::new(tx),
            plugged: Mutex::default(),
        })
    }

    pub fn spawn(&self, program: &str, args: &[String]) -> std::io::Result<Process> {
        self.spawn_full(program, args, &[], None, false)
    }

    /// Spawn a program that plugs into these switches (the folders of their sockets), when each
    /// of them has done with whoever plugged into it, or left it, before.
    ///
    /// A `vde_switch` (all of them: 2.3.2, 2.3.3) mistakes one program for another when they
    /// plug in at the same time. When the first of four is slow to say what it wants, the last
    /// one's packets pass for the first one's, and those two never hear each other; when one
    /// leaves meanwhile, its port is lost, or another's connection is closed. The original
    /// starts the cables inside a hub all together: on a busy computer, one hub in forty had
    /// two ports deaf to each other.
    pub fn spawn_plugged(
        &self,
        program: &str,
        args: &[String],
        switches: &[&Path],
    ) -> std::io::Result<Process> {
        let mut plugged = self.plugged.lock().unwrap_or_else(|p| p.into_inner());
        for switch in switches {
            settle(&mut plugged, switch);
        }
        let p = self.spawn(program, args)?;
        for switch in switches {
            let programs = plugged.entry(switch.to_path_buf()).or_default();
            programs.push(p.done.clone());
        }
        Ok(p)
    }

    /// Wait until this switch serves all the programs that were plugged into it.
    pub fn wait_plugged(&self, switch: &Path) {
        let mut plugged = self.plugged.lock().unwrap_or_else(|p| p.into_inner());
        settle(&mut plugged, switch);
    }

    /// The terminal of a component, an xterm in the window's colours. The component does without
    /// it, even when it ends as soon as it began.
    pub fn spawn_terminal(&self, args: Vec<String>) -> std::io::Result<Process> {
        self.ask(SpawnReq {
            program: "xterm".into(),
            args: crate::config::xterm_args(args),
            env: vec![],
            stdout: None,
            uml: false,
            monitored: false,
        })
    }

    /// Spawn with extra environment variables and, optionally, stdout/stderr to a file. `uml`:
    /// it is a UML kernel.
    pub fn spawn_full(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
        stdout: Option<std::fs::File>,
        uml: bool,
    ) -> std::io::Result<Process> {
        self.ask(SpawnReq {
            program: program.into(),
            args: args.to_vec(),
            env: env.to_vec(),
            stdout,
            uml,
            monitored: true,
        })
    }

    fn ask(&self, r: SpawnReq) -> std::io::Result<Process> {
        let (reply, answer) = channel();
        let tx = self.tx.lock().unwrap_or_else(|p| p.into_inner()).clone();
        tx.send((r, reply))
            .map_err(|_| std::io::Error::other("the spawner is gone"))?;
        let p = answer
            .recv()
            .map_err(|_| std::io::Error::other("the spawner is gone"))??;
        wait_exec(&p);
        Ok(p)
    }
}

/// How long a spawn waits for its child to run the program itself (see `wait_exec`).
const EXEC_DEADLINE: Duration = Duration::from_secs(1);

/// The child is forked as a copy of this process, then runs `setpriv`, which runs the
/// program: wait (bounded) until it really runs the program, so that a device declared
/// started has its processes started, and not still on their way (quirk Q-29).
fn wait_exec(p: &Process) {
    let base = Path::new(&p.program)
        .file_name()
        .map(|b| b.to_string_lossy().into_owned())
        .unwrap_or_default();
    // the kernel keeps the first 15 bytes of the name
    let want: String = base.bytes().take(15).map(char::from).collect();
    if want.is_empty() || !base.is_ascii() {
        return;
    }
    let comm = format!("/proc/{}/comm", p.pid);
    let t0 = std::time::Instant::now();
    while t0.elapsed() < EXEC_DEADLINE {
        match std::fs::read_to_string(&comm) {
            Ok(c) if c.trim_end_matches('\n') != want => {}
            _ => return,
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// `setpriv --pdeathsig KILL -- /bin/true`, the oracle's probe (through the shell).
pub fn setpriv_is_usable() -> bool {
    Command::new("sh")
        .arg("-c")
        .arg("setpriv --pdeathsig KILL -- /bin/true 1>/dev/null 2>/dev/null")
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// `Initialization.Path.vde_prefix`.
pub fn vde_prefix() -> String {
    crate::config::variable("MARIONNET_VDE_PREFIX").unwrap_or_default()
}

/// The longest name of a Unix socket.
const LONGEST_SOCKET: usize = 107;

/// The longest name of a switch's folder of sockets: VDE adds to it `/ctl`, `/012.345` for each
/// of its clients, and what a client calls its own, `/.1234567-00000` with the number of its
/// process (VDE 2.3.3, the one of Arch, ends at once when there is no room for it).
const LONGEST_FOLDER: usize = LONGEST_SOCKET - "/.1234567-00000".len();

/// How long a VDE program may take to open its sockets.
const SOCKETS_DEADLINE: Duration = Duration::from_secs(30);

/// A fresh name `<dir>/<prefix><digits>` for a folder of sockets. (The prefix has the name of
/// the component in it: it is cut when there is no room for it.)
pub fn reserve_socket_name(dir: &Path, prefix: &str, rng: &mut Rng) -> PathBuf {
    fresh_name(dir, prefix, LONGEST_FOLDER, rng)
}

/// The same for the socket that a switch takes commands from: nothing is added to its name.
pub fn reserve_management_name(dir: &Path, prefix: &str, rng: &mut Rng) -> PathBuf {
    fresh_name(dir, &format!("{prefix}mgmt-"), LONGEST_SOCKET, rng)
}

fn fresh_name(dir: &Path, prefix: &str, longest: usize, rng: &mut Rng) -> PathBuf {
    let digits = "/999999999".len();
    let room = longest.saturating_sub(dir.as_os_str().len() + digits);
    let prefix = prefix.get(..room).unwrap_or(prefix);
    loop {
        let p = dir.join(format!("{prefix}{}", 100_000 + rng.int(899_900_000)));
        if !p.exists() {
            return p;
        }
    }
}

/// Does somebody listen on the socket of this path, or on one in this folder? Who connects to
/// one is served from then on (it is the last thing that a VDE program does to a socket).
pub fn is_listened_to(path: &Path) -> bool {
    // Bytes, not a string: a running UML kernel binds abstract sockets whose names are binary,
    // so the table is not UTF-8 any more once a guest runs (the oracle greps it). Quirk Q-33.
    let has = |line: &[u8], what: &[u8]| line.windows(what.len()).any(|w| w == what);
    let path = path.as_os_str().as_encoded_bytes();
    // (among the flags, `__SO_ACCEPTCON`)
    let listens = |line: &[u8]| has(line, b" 00010000 ") && has(line, path);
    std::fs::read("/proc/net/unix")
        .is_ok_and(|table| !path.is_empty() && table.split(|b| *b == b'\n').any(listens))
}

/// How long a program that lives may take to be served by the switch it plugs into, and a
/// switch to see that one has left (both take some milliseconds).
const PLUG_DEADLINE: Duration = Duration::from_secs(10);

/// How many programs a switch serves: it makes a socket for each one, `001.12`, among its own.
fn served_by(switch: &Path) -> usize {
    let sockets = std::fs::read_dir(switch).into_iter().flatten().flatten();
    let names = sockets.map(|s| s.file_name().into_encoded_bytes());
    names
        .filter(|n| n.first().is_some_and(u8::is_ascii_digit))
        .count()
}

/// Wait until a switch serves as many programs as are plugged into it: nobody has still to say
/// what it wants, and whoever ended is gone. (Not for ever, though: nor for a switch that ended,
/// or when a program that is not ours is plugged into it.)
fn settle(plugged: &mut Plugged, switch: &Path) {
    let lives = |ended: &Arc<AtomicBool>| !ended.load(Ordering::SeqCst);
    plugged.retain(|_, programs| {
        programs.retain(lives);
        !programs.is_empty()
    });
    let mut programs = plugged.get(switch).cloned().unwrap_or_default();
    let asked = Instant::now();
    while served_by(switch) != programs.len() && asked.elapsed() < PLUG_DEADLINE {
        let long = asked.elapsed() > PLUG_DEADLINE / 100;
        if long && !is_listened_to(switch) {
            break;
        }
        std::thread::sleep(Duration::from_millis(if long { 20 } else { 1 }));
        programs.retain(lives);
    }
}

/// Spawn a program that creates its sockets, and wait for them (while it lives). One that does
/// not create them is killed, and is then a process that died. (The original waits until they
/// are there, then 0.3 s: a switch with four ports has five such programs.)
pub fn spawn_with_sockets(
    sp: &Spawner,
    program: &str,
    args: &[String],
    sockets: &[PathBuf],
) -> std::io::Result<Process> {
    let mut p = sp.spawn(program, args)?;
    p.sockets = sockets.to_vec();
    let asked = std::time::Instant::now();
    while p.is_alive() && !sockets.iter().all(|s| is_listened_to(s)) {
        if asked.elapsed() > SOCKETS_DEADLINE {
            p.signal(libc::SIGKILL);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(p)
}

/// The argv of a `vde_switch` (`vde_switch_process`): `hub` gives `-x`; `fstp` is `None` for
/// the processes built without the option (hubs, hublets, gateways).
pub fn vde_switch_args(
    hub: bool,
    port_no: usize,
    fstp: Option<bool>,
    socket: &Path,
    mgmt: Option<&Path>,
) -> Vec<String> {
    let mut a: Vec<String> = vec![];
    if hub {
        a.push("-x".into());
    }
    a.extend([
        "-n".into(),
        (port_no + 1).to_string(),
        "-mod".into(),
        "777".into(),
    ]);
    if fstp == Some(true) {
        a.push("--fstp".into());
    }
    a.extend(["-unix".into(), socket.display().to_string()]);
    if let Some(m) = mgmt {
        a.extend(["--mgmt".into(), m.display().to_string()]);
    }
    a
}

/// The `vde_switch` of a bridge (`bridge_hub_process`): a switch (not a hub) whose first
/// port is the host tap.
pub fn bridge_hub_args(tap: &str, port_no: usize, socket: &Path) -> Vec<String> {
    vec![
        "-tap".into(),
        tap.into(),
        "-n".into(),
        (port_no + 1).to_string(),
        "-mod".into(),
        "777".into(),
        "-unix".into(),
        socket.display().to_string(),
    ]
}

/// One direction of a wirefilter, as the defects treeview gives it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Defects {
    pub loss: f64,
    pub duplication: f64,
    pub flip: f64,
    pub min_delay: f64,
    pub max_delay: f64,
}

/// `defects_to_command_line_options`: LR is the rightward direction, RL the leftward one.
pub fn defects_options(rightward: &Defects, leftward: &Defects) -> Vec<String> {
    let noise = |f: f64| ((f / 100.0 * 1024.0 * 1024.0 * 8.0).trunc() as i64).to_string();
    let mut v = vec![];
    for (tag, d) in [("LR", rightward), ("RL", leftward)] {
        v.extend([
            "-l".to_string(),
            format!("{tag}{:.6}", d.loss),
            "-D".into(),
            format!("{tag}{:.6}", d.duplication),
            "--noise".into(),
            format!("{tag}{}", noise(d.flip)),
            "-d".into(),
            format!("{tag}{:.6}+{:.6}", d.min_delay, d.max_delay),
        ]);
    }
    v
}

/// The argv of a wirefilter between two sockets, with the blinker of a cable when given.
pub fn wirefilter_args(
    blink: Option<(&Path, &str)>,
    rightward: &Defects,
    leftward: &Defects,
    left: &Path,
    right: &Path,
) -> Vec<String> {
    let mut v = vec![];
    if let Some((socket, id)) = blink {
        v.extend([
            "--blink".to_string(),
            socket.display().to_string(),
            "--blinkid".into(),
            id.to_string(),
        ]);
    }
    v.extend(defects_options(rightward, leftward));
    v.push("-v".into());
    v.push(format!("{}:{}", left.display(), right.display()));
    v
}

/// The world gateway's program: `slirpvde` from VDE, or, where VDE no longer has it (vde2
/// 2.3.3, Arch), the copy the marionnet-rs package builds in `<prefix>/lib/marionnet-rs`.
pub fn slirpvde_program() -> String {
    let named = format!("{}slirpvde", vde_prefix());
    if crate::doctor::which(&named).is_some() {
        return named;
    }
    crate::config::private_program("slirpvde")
        .map(|p| p.display().to_string())
        .unwrap_or(named)
}

/// The console of a switch's management socket: `unixterm`, or `vdeterm`, its name since
/// vde2 2.3.3 (Arch), when only that one is installed.
pub fn unixterm_program() -> String {
    let p = vde_prefix();
    let unixterm = format!("{p}unixterm");
    let vdeterm = format!("{p}vdeterm");
    if crate::doctor::which(&unixterm).is_none() && crate::doctor::which(&vdeterm).is_some() {
        vdeterm
    } else {
        unixterm
    }
}

/// The program of an xterm wrapper around `unixterm` (ledit, rlfe or rlwrap when installed).
pub fn unixterm_command(mgmt: &Path) -> String {
    // (an xterm gives it to a shell)
    let mut socket = mgmt.display().to_string();
    if socket.contains(|c: char| !c.is_alphanumeric() && !"/._-".contains(c)) {
        socket = crate::uml::quote(&socket);
    }
    let base = format!("{} {socket}", unixterm_program());
    let path = std::env::var("PATH").unwrap_or_default();
    for w in ["ledit", "rlfe", "rlwrap"] {
        if path
            .split(':')
            .any(|d| !d.is_empty() && Path::new(d).join(w).is_file())
        {
            return format!("{w} {base}");
        }
    }
    base
}

// ---- the management socket of a vde_switch ------------------------------------------------

pub const VDE_ANSWER_TIMEOUT: f64 = 5.0;
const VDE_PROMPT: &str = "vde$ ";
const VDE_DATA_HEADER: &str = "0000 DATA END WITH '.'";
const MAX_VDE_ANSWER_LINES: usize = 4096;

pub struct VdeAnswer {
    pub data: Vec<String>,
    pub code: i64,
    pub message: String,
}

fn strip_prompt(mut l: &str) -> &str {
    while let Some(r) = l.strip_prefix(VDE_PROMPT) {
        l = r;
    }
    l
}

pub struct Mgmt {
    w: UnixStream,
    r: BufReader<UnixStream>,
}

impl Mgmt {
    pub fn connect(path: &Path, timeout: Option<f64>) -> std::io::Result<Mgmt> {
        let s = UnixStream::connect(path)?;
        if let Some(t) = timeout {
            s.set_read_timeout(Some(Duration::from_secs_f64(t)))?;
        }
        Ok(Mgmt {
            w: s.try_clone()?,
            r: BufReader::new(s),
        })
    }
    pub fn send(&mut self, line: &str) -> std::io::Result<()> {
        self.w.write_all(format!("{line}\n").as_bytes())
    }
    pub fn line(&mut self) -> std::io::Result<String> {
        let mut buf = vec![];
        let n = self.r.read_until(b'\n', &mut buf)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "End_of_file",
            ));
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
        }
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }
    /// `read_vde_switch_answer`.
    pub fn answer(&mut self) -> std::io::Result<VdeAnswer> {
        let mut data = vec![];
        let mut n = 0;
        loop {
            if n > MAX_VDE_ANSWER_LINES {
                return Ok(VdeAnswer {
                    data,
                    code: -1,
                    message: format!("answer longer than {MAX_VDE_ANSWER_LINES} lines, giving up"),
                });
            }
            let raw = self.line()?;
            let line = strip_prompt(&raw).to_string();
            n += 1;
            if line == VDE_DATA_HEADER {
                loop {
                    if n > MAX_VDE_ANSWER_LINES {
                        break;
                    }
                    let l = self.line()?;
                    n += 1;
                    if l.trim() == "." {
                        break;
                    }
                    data.push(l);
                }
                continue;
            }
            let b = line.as_bytes();
            if b.len() >= 5 && b[..4].iter().all(u8::is_ascii_digit) && b[4] == b' ' {
                if let Ok(code) = line[..4].parse::<i64>() {
                    return Ok(VdeAnswer {
                        data,
                        code,
                        message: line[5..].to_string(),
                    });
                }
            }
        }
    }
}

/// The journal of a switch's rc conversation (`<working dir>/<name>-rc_config.log`).
pub fn rc_journal_path(working_dir: &Path, name: &str) -> PathBuf {
    working_dir.join(format!("{name}-rc_config.log"))
}

fn journal_header(name: &str, commands: usize) -> String {
    let (y, mo, d, h, mi, s) = localtime_now();
    format!(
        "# marionnet: journal of the rc of switch {} (journalisation-profonde, episode 4)\n# date: {y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}\n# what follows is what marionnet said to vde_switch, and what vde_switch answered\n# {commands} command(s) to send\n",
        crate::ocaml::q(name)
    )
}

pub fn localtime_now() -> (i32, i32, i32, i32, i32, i32) {
    localtime(unsafe { libc::time(std::ptr::null_mut()) })
}

/// The year, month, day, hour, minute and second here, of a time in seconds.
pub fn localtime(t: i64) -> (i32, i32, i32, i32, i32, i32) {
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        (
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec,
        )
    }
}

pub fn write_rc_journal_without_rc(journal: &Path, name: &str) {
    let _ = std::fs::write(
        journal,
        format!(
            "{}# no rc: this switch has no startup configuration to send\n",
            journal_header(name, 0)
        ),
    );
}

/// `send_commands_to_vde_switch_and_journal`: every non-comment line, one by one.
pub fn send_commands_and_journal(socket: &Path, commands: &str, name: &str, journal: &Path) {
    let lines: Vec<&str> = commands
        .split('\n')
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    let mut out = journal_header(name, lines.len());
    let (mut sent, mut failed) = (0, 0);
    match Mgmt::connect(socket, Some(VDE_ANSWER_TIMEOUT)) {
        Err(e) => {
            out.push_str(&format!(
                "# the exchange with vde_switch was interrupted: {}\n",
                io_exn(&e)
            ));
        }
        Ok(mut m) => {
            for line in &lines {
                out.push_str(&format!("> {line}\n"));
                sent += 1;
                let r = m.send(line).and_then(|_| m.answer());
                match r {
                    Err(e) => {
                        failed += 1;
                        out.push_str(&format!(
                            "!! FAILED (no answer within {VDE_ANSWER_TIMEOUT:.1}s): {line}\n#  {}\n",
                            io_exn(&e)
                        ));
                        out.push_str(&format!(
                            "# the exchange with vde_switch was interrupted: {}\n",
                            io_exn(&e)
                        ));
                        break;
                    }
                    Ok(a) => {
                        for l in &a.data {
                            out.push_str(&format!("{l}\n"));
                        }
                        out.push_str(&format!("{} {}\n", a.code, a.message));
                        if a.code != 1000 {
                            failed += 1;
                            out.push_str(&format!("!! FAILED (status {}): {line}\n", a.code));
                        }
                    }
                }
            }
        }
    }
    out.push_str(&format!(
        "# done: {sent} command(s) sent, {failed} failed\n"
    ));
    let _ = std::fs::write(journal, out);
}

/// An I/O error, as the oracle's `Printexc` shows the Unix ones.
pub fn io_exn(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::UnexpectedEof => "End_of_file".into(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
            "Unix.Unix_error(Unix.EAGAIN, \"read\", \"\")".into()
        }
        _ => format!(
            "Unix.Unix_error(Unix.EUNKNOWNERR {}, \"\", \"\")",
            e.raw_os_error().unwrap_or(0)
        ),
    }
}

// ---- switch-info: the tables of a running vde_switch -----------------------------------------

pub const SNAPSHOT_TABLES: [(&str, &str); 4] = [
    ("ports", "port/print"),
    ("macs", "hash/print"),
    ("vlans", "vlan/print"),
    ("fstp", "fstp/print"),
];

#[derive(Debug, Clone)]
pub enum V {
    S(String),
    I(i64),
    B(bool),
    O(Vec<(String, V)>),
    L(Vec<V>),
}

pub struct VdeTable {
    pub name: String,
    pub command: String,
    pub code: i64,
    pub message: String,
    pub lines: Vec<String>,
    pub entries: Vec<Vec<(String, V)>>,
}

fn blanks(s: &str) -> Vec<String> {
    s.replace('\t', " ")
        .split(' ')
        .filter(|t| !t.is_empty())
        .map(String::from)
        .collect()
}

fn value_of(s: &str) -> V {
    match crate::ocaml::int_of_string_opt(s) {
        Some(i) => V::I(i),
        None => V::S(s.to_string()),
    }
}

fn field_of_token(t: &str) -> Option<(String, V)> {
    match t.find('=') {
        None | Some(0) => None,
        Some(i) => Some((t[..i].to_string(), value_of(&t[i + 1..]))),
    }
}

fn booleanise(fs: Vec<(String, V)>) -> Vec<(String, V)> {
    fs.into_iter()
        .map(|(k, v)| match v {
            V::I(n) if k == "tagged" || k == "active" => (k, V::B(n != 0)),
            v => (k, v),
        })
        .collect()
}

fn value_after(key: &str, tokens: &[String]) -> Option<V> {
    tokens
        .windows(2)
        .find(|w| w[0] == key)
        .map(|w| value_of(&w[1]))
}

fn pairs_of_tokens(t: &[String]) -> Vec<(String, V)> {
    t.chunks(2)
        .filter(|c| c.len() == 2)
        .map(|c| (c[0].clone(), value_of(&c[1])))
        .collect()
}

fn parse_ports(lines: &[String]) -> Vec<Vec<(String, V)>> {
    let mut entries = vec![];
    let mut fields: Vec<(String, V)> = vec![];
    let mut endpoints: Vec<V> = vec![];
    let flush =
        |entries: &mut Vec<Vec<(String, V)>>, fields: &mut Vec<(String, V)>, eps: &mut Vec<V>| {
            if !fields.is_empty() {
                let mut f = std::mem::take(fields);
                f.push(("endpoints".into(), V::L(std::mem::take(eps))));
                entries.push(f);
            }
            fields.clear();
            eps.clear();
        };
    for line in lines {
        let t = blanks(line);
        match t.as_slice() {
            [p, n, tail @ ..] if p == "Port" => {
                flush(&mut entries, &mut fields, &mut endpoints);
                let flags: Vec<&String> = tail
                    .iter()
                    .filter(|x| *x != "-" && field_of_token(x).is_none())
                    .collect();
                fields = vec![
                    ("port".into(), value_of(n)),
                    ("active".into(), V::B(flags.iter().any(|f| *f == "ACTIVE"))),
                ];
                fields.extend(tail.iter().filter_map(|x| field_of_token(x)));
                fields.push((
                    "flags".into(),
                    V::L(flags.iter().map(|f| V::S((*f).clone())).collect()),
                ));
            }
            [h, tail @ ..] if h == "IN:" || h == "OUT:" => {
                let prefix = if h == "IN:" { "in" } else { "out" };
                for key in ["pkts", "bytes"] {
                    if let Some(v) = value_after(key, tail) {
                        fields.push((format!("{prefix}_{key}"), v));
                    }
                }
            }
            [a, b, tail @ ..] if a == "--" && b == "endpoint" => {
                let mut o = vec![];
                for k in ["ID", "module"] {
                    if let Some(v) = value_after(k, tail) {
                        o.push((k.to_lowercase(), v));
                    }
                }
                if let Some(i) = tail.iter().position(|x| x == ":") {
                    o.push(("description".into(), V::S(tail[i + 1..].join(" "))));
                }
                endpoints.push(V::O(o));
            }
            _ => {}
        }
    }
    flush(&mut entries, &mut fields, &mut endpoints);
    entries
}

fn parse_macs(lines: &[String]) -> Vec<Vec<(String, V)>> {
    lines
        .iter()
        .filter_map(|line| {
            let t = blanks(line);
            if t.first().map(String::as_str) != Some("Hash:") {
                return None;
            }
            let mac = value_after("Addr:", &t)?;
            let mut f = vec![("mac".to_string(), mac)];
            for (name, key) in [("vlan", "VLAN"), ("port", "port:"), ("age", "age")] {
                if let Some(v) = value_after(key, &t) {
                    f.push((name.into(), v));
                }
            }
            Some(f)
        })
        .collect()
}

fn parse_grouped(lines: &[String], fstp: bool) -> Vec<Vec<(String, V)>> {
    let mut entries = vec![];
    let mut fields: Vec<(String, V)> = vec![];
    let mut ports: Vec<V> = vec![];
    let flush =
        |entries: &mut Vec<Vec<(String, V)>>, fields: &mut Vec<(String, V)>, ports: &mut Vec<V>| {
            if !fields.is_empty() {
                let mut f = std::mem::take(fields);
                f.push(("ports".into(), V::L(std::mem::take(ports))));
                entries.push(f);
            }
            fields.clear();
            ports.clear();
        };
    for line in lines {
        let t = blanks(line);
        match t.as_slice() {
            [v, n, ..] if !fstp && v == "VLAN" => {
                flush(&mut entries, &mut fields, &mut ports);
                fields = vec![("vlan".into(), value_of(n))];
            }
            [a, b, c, n, flags @ ..] if fstp && a == "FST" && b == "DATA" && c == "VLAN" => {
                flush(&mut entries, &mut fields, &mut ports);
                fields = vec![
                    ("vlan".into(), value_of(n)),
                    (
                        "rootswitch".into(),
                        V::B(flags.iter().any(|f| f == "ROOTSWITCH")),
                    ),
                    (
                        "fstp_enabled".into(),
                        V::B(!flags.iter().any(|f| f == "DISABLED")),
                    ),
                ];
            }
            [pp, tail @ ..] if fstp && pp == "++" => fields.extend(pairs_of_tokens(tail)),
            [a, b, n, tail @ ..] if a == "--" && b == "Port" => {
                let mut o = vec![("port".to_string(), value_of(n))];
                o.extend(booleanise(
                    tail.iter().filter_map(|x| field_of_token(x)).collect(),
                ));
                ports.push(V::O(o));
            }
            _ => {}
        }
    }
    flush(&mut entries, &mut fields, &mut ports);
    entries
}

fn parse_table(name: &str, lines: &[String]) -> Vec<Vec<(String, V)>> {
    match name {
        "ports" => parse_ports(lines),
        "macs" => parse_macs(lines),
        "vlans" => parse_grouped(lines, false),
        "fstp" => parse_grouped(lines, true),
        _ => vec![],
    }
}

/// `ask_vde_switch_snapshot`.
pub fn ask_snapshot(socket: &Path, tables: &[&str]) -> std::io::Result<Vec<VdeTable>> {
    let mut m = Mgmt::connect(socket, Some(VDE_ANSWER_TIMEOUT))?;
    let mut out = vec![];
    for (name, command) in SNAPSHOT_TABLES.iter().filter(|(n, _)| tables.contains(n)) {
        m.send(command)?;
        let a = m.answer()?;
        let entries = if a.code == 1000 {
            parse_table(name, &a.data)
        } else {
            vec![]
        };
        out.push(VdeTable {
            name: name.to_string(),
            command: command.to_string(),
            code: a.code,
            message: a.message,
            lines: a.data,
            entries,
        });
    }
    Ok(out)
}

/// Which cable a blink end `(id, port)` belongs to: written when a cable starts or stops
/// (under the session lock), read by the blinker thread (which never takes that lock).
pub type BlinkMap = Arc<std::sync::RwLock<HashMap<(i64, i64), String>>>;

/// At most one `Traffic` event per cable in this interval.
const TRAFFIC_INTERVAL: Duration = Duration::from_millis(100);

/// The blinker socket the oracle's LED grid listens on; cables send it their activity
/// (`wirefilter --blink`): it becomes `Traffic` events (throttled), published without the
/// session lock. An end whose node has no LED grid (a machine) says `id: -1`: a cable between
/// two such nodes gives no traffic, as in the oracle.
pub struct Blinker {
    pub path: PathBuf,
    pub map: BlinkMap,
}

impl Blinker {
    pub fn start(rng: &mut Rng, bus: Arc<crate::events::EventBus>) -> Blinker {
        let path = reserve_socket_name(Path::new("/tmp"), ".marionnet-blinker-server-socket-", rng);
        let map: BlinkMap = Arc::default();
        if let Ok(sock) = std::os::unix::net::UnixDatagram::bind(&path) {
            let map = map.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 1024];
                let mut last: HashMap<String, std::time::Instant> = HashMap::new();
                while let Ok(n) = sock.recv(&mut buf) {
                    let msg = String::from_utf8_lossy(&buf[..n]);
                    let Some(ends) = parse_blink(&msg) else {
                        continue;
                    };
                    let cable = ends.iter().filter(|(id, _)| *id >= 0).find_map(|k| {
                        map.read()
                            .unwrap_or_else(|p| p.into_inner())
                            .get(k)
                            .cloned()
                    });
                    let Some(cable) = cable else { continue };
                    let now = std::time::Instant::now();
                    let due = last
                        .get(&cable)
                        .map(|t| now.duration_since(*t) >= TRAFFIC_INTERVAL)
                        .unwrap_or(true);
                    if due {
                        last.insert(cable.clone(), now);
                        bus.publish(vec![crate::events::Event::Traffic { cable }]);
                    }
                }
            });
        }
        Blinker { path, map }
    }

    pub fn register(&self, cable: &str, ends: &[(i64, i64)]) {
        let mut m = self.map.write().unwrap_or_else(|p| p.into_inner());
        for k in ends.iter().filter(|(id, _)| *id >= 0) {
            m.insert(*k, cable.to_string());
        }
    }

    pub fn unregister(&self, cable: &str) {
        self.map
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|_, c| c != cable);
    }
}

/// `((id: X; port: P)(id: Y; port: Q))`, the message of `wirefilter --blinkid` (the format
/// `ledgrid_manager.ml` reads).
pub fn parse_blink(msg: &str) -> Option<[(i64, i64); 2]> {
    // `Scanf.sscanf message "((id: %i; port: %i)(id: %i; port: %i))"` reads a prefix: what
    // wirefilter appends after the id (it does) is ignored
    let msg = &msg[..msg.find("))").map(|i| i + 2)?];
    let nums: Vec<i64> = msg
        .split(|c: char| !(c.is_ascii_digit() || c == '-'))
        .filter(|t| !t.is_empty() && *t != "-")
        .map(|t| t.parse().ok())
        .collect::<Option<Vec<i64>>>()?;
    match nums.as_slice() {
        [a, b, c, d] if msg.trim_start().starts_with("((id:") => Some([(*a, *b), (*c, *d)]),
        _ => None,
    }
}

impl Drop for Blinker {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{Event, EventBus};

    #[test]
    fn blink_messages_are_parsed_as_the_ledgrid_reads_them() {
        assert_eq!(
            parse_blink("((id: 7; port: 2)(id: -1; port: -1))"),
            Some([(7, 2), (-1, -1)])
        );
        assert_eq!(
            parse_blink("((id: -1; port: -1)(id: 2; port: 0)) 17\n\0"),
            Some([(-1, -1), (2, 0)])
        );
        assert_eq!(parse_blink("please-die"), None);
        assert_eq!(parse_blink("((id: 7; port: 2))"), None);
    }

    #[test]
    fn the_sockets_of_a_client_have_room_too() {
        // the longest folder in which a project can be unpacked, and the longest pid there is
        let dir = PathBuf::from(format!("/{}/marionnet-123456789.dir", "t".repeat(47)));
        for prefix in ["hublet-12-socket-", "m1-socket-", &"n".repeat(200)] {
            let socket = reserve_socket_name(&dir, prefix, &mut Rng::new());
            assert_eq!(socket.parent(), Some(dir.as_path()));
            for theirs in ["ctl", "012.345", ".4194304-00000"] {
                let path = socket.join(theirs);
                assert!(path.as_os_str().len() <= 107, "{}", path.display());
            }
            let path = reserve_management_name(&dir, prefix, &mut Rng::new());
            assert!(path.as_os_str().len() <= 107, "{}", path.display());
        }
    }

    #[test]
    fn a_socket_is_ready_when_somebody_listens() {
        let d = tempfile::tempdir().unwrap();
        let (folder, socket) = (d.path().join("switch"), d.path().join("switch/ctl"));
        std::fs::create_dir(&folder).unwrap();
        // (there, and nobody listens)
        let other = std::os::unix::net::UnixDatagram::bind(folder.join("001.12")).unwrap();
        assert!(!is_listened_to(&folder));
        let one = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert!(is_listened_to(&folder) && is_listened_to(&socket));
        assert!(!is_listened_to(&folder.join("001.12")));
        drop((one, other));
        // (a program that another test starts has a copy of it for a moment)
        let closed = Instant::now();
        while is_listened_to(&folder) && closed.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!is_listened_to(&folder));
    }

    #[test]
    fn programs_plug_into_a_switch_one_at_a_time() {
        // (as in the next test)
        unsafe { libc::signal(libc::SIGINT, libc::SIG_DFL) };
        let d = tempfile::tempdir().unwrap();
        let switch = d.path().join("switch");
        std::fs::create_dir(&switch).unwrap();
        let _listens = std::os::unix::net::UnixListener::bind(switch.join("ctl")).unwrap();
        let sp = Spawner::new(channel().0).unwrap();
        // it notes how many are served when it begins, and is served itself after a while
        let plug = |port: u32| {
            let script = format!(
                "cd {}; ls | grep -c '^0' >> ../seen; sleep 0.2; : > 00{port}.5; exec sleep 60",
                switch.display()
            );
            sp.spawn_plugged("sh", &["-c".into(), script], &[&switch])
                .unwrap()
        };
        let (one, _two) = (plug(1), plug(2));
        // who leaves is served until the switch has seen it
        one.terminate();
        let left = switch.join("001.5");
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            std::fs::remove_file(left).unwrap();
        });
        let _three = plug(3);
        sp.wait_plugged(&switch);
        assert_eq!(served_by(&switch), 2);
        let seen = std::fs::read_to_string(d.path().join("seen")).unwrap();
        assert_eq!(seen, "0\n1\n1\n");
    }

    #[test]
    fn nobody_waits_for_a_process_that_has_ended() {
        // (started in the background by a script, this test is deaf to SIGINT, and what it starts)
        unsafe { libc::signal(libc::SIGINT, libc::SIG_DFL) };
        let (deaths, dead) = channel();
        let sp = Spawner::new(deaths).unwrap();
        let ended_in = |program: &str, args: &[&str], after: u64| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            let p = sp.spawn(program, &args).unwrap();
            std::thread::sleep(Duration::from_millis(after));
            assert!(p.is_alive());
            let asked = Instant::now();
            p.terminate();
            assert!(!p.is_alive());
            asked.elapsed()
        };
        // (the best of ten: this computer may have other things to do)
        let at_once = (0..10)
            .map(|_| ended_in("sleep", &["60"], 5))
            .min()
            .unwrap();
        assert!(at_once < Duration::from_millis(90), "{at_once:?}");
        // one that does not listen is killed 100 ms later
        let deaf = "trap '' INT; while :; do sleep 0.01; done";
        let killed = ended_in("sh", &["-c", deaf], 500);
        assert!(killed >= Duration::from_millis(100), "{killed:?}");
        assert!(dead.try_recv().is_err(), "these ends were asked for");
    }

    #[test]
    fn traffic_is_published_per_cable_and_throttled() {
        let bus = Arc::new(EventBus::default());
        let rx = bus.subscribe();
        let mut rng = Rng::new();
        let b = Blinker::start(&mut rng, bus.clone());
        b.register("c1", &[(7, 2), (-1, -1)]);
        let s = std::os::unix::net::UnixDatagram::unbound().unwrap();
        for _ in 0..20 {
            s.send_to(b"((id: -1; port: -1)(id: 7; port: 2))", &b.path)
                .unwrap();
        }
        // an end nobody registered, and a machine-machine cable: nothing
        s.send_to(b"((id: 9; port: 0)(id: -1; port: -1))", &b.path)
            .unwrap();
        s.send_to(b"((id: -1; port: -1)(id: -1; port: -1))", &b.path)
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let got: Vec<Event> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(got, vec![Event::Traffic { cable: "c1".into() }]);
        b.unregister("c1");
        assert!(b.map.read().unwrap().is_empty());
    }
}
