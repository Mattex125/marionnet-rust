// One driven Marionnet session: its own Xvfb, HOME, TMPDIR, control socket and spy log.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// A session is isolated from every other one, so that L1/L2 scenarios can run in parallel:
// nothing is shared but the installed images (read-only) and the host network (L3 only, which
// therefore runs sequentially). Teardown follows the oracle's own bench rules
// (driven-sessions/README.md): `quit` through the channel, else SIGKILL by the session's own
// pid (SIGTERM is deliberately neutralised by Marionnet), then every process that carries this
// session's marker in its environment.

use crate::ctl::{Client, Reply};
use crate::env::Env;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// Which implementation answers on the control socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backend {
    /// The OCaml original, frozen at a13af26.
    Oracle,
    /// The Rust port (Phase 3+): a binary that accepts the same command line.
    Rust(PathBuf),
    /// The Rust GUI (Phase 4+), `marionnet`: its window opens on the session's Xvfb, and its
    /// own session is driven through the control socket it serves.
    Gui(PathBuf),
}

impl Backend {
    pub fn name(&self) -> &'static str {
        match self {
            Backend::Oracle => "oracle",
            Backend::Rust(_) => "rust",
            Backend::Gui(_) => "gui",
        }
    }
    pub fn from_name(s: &str) -> Result<Backend, String> {
        match s {
            "oracle" => Ok(Backend::Oracle),
            "rust" => Ok(Backend::Rust(
                std::env::var("MARIONNET_RS_BIN")
                    .map(PathBuf::from)
                    .unwrap_or_else(|_| PathBuf::from("marionnet-rs")),
            )),
            "gui" => Ok(Backend::Gui(
                std::env::var("MARIONNET_GUI_BIN")
                    .map(PathBuf::from)
                    .unwrap_or_else(|_| PathBuf::from("marionnet")),
            )),
            other => Err(format!("unknown backend `{other}` (oracle|rust|gui)")),
        }
    }
}

/// Which UML kernels the session sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kernels {
    /// The installed ones (L3).
    Real,
    /// Fake kernels (`mrn-fake-uml`) under the given names (L2).
    Fake(Vec<String>),
}

/// The tools the shims intercept. `setpriv` sees every long-lived spawn (the oracle's spawner
/// thread runs `setpriv --pdeathsig KILL -- <program> ...` through PATH).
pub const SPIED_TOOLS: &[&str] = &[
    "setpriv", "sudo", "tar", "dd", "mkswap", "cp", "du", "rm", "dot", "xhost", "xauth", "xset",
    "date", "which", "ip", "xterm",
];

#[derive(Debug, Clone)]
pub struct LaunchOpts {
    pub spy: bool,
    pub kernels: Kernels,
    /// Route vde_switch/wirefilter/slirpvde/unixterm through spies with MARIONNET_VDE_PREFIX.
    pub vde_prefix_spy: bool,
    /// Executables to use INSTEAD of a tool (`tool name -> stub path`), the real one being
    /// passed to the stub in MRN_SPY_REAL.
    pub stubs: BTreeMap<String, PathBuf>,
    pub extra_args: Vec<String>,
    pub extra_env: Vec<(String, String)>,
    /// The user's own configuration file, `~/.marionnet/marionnet.conf`.
    pub user_conf: Option<String>,
    /// Run the program in this network namespace (`ip netns add`): what it does to the network
    /// of its computer stays in there.
    pub netns: Option<String>,
    /// Started by root, not by the run user: for what the program says to root.
    pub as_root: bool,
    pub ready_timeout: Duration,
}

impl Default for LaunchOpts {
    fn default() -> Self {
        LaunchOpts {
            spy: false,
            kernels: Kernels::Real,
            vde_prefix_spy: false,
            stubs: BTreeMap::new(),
            extra_args: vec![],
            extra_env: vec![],
            user_conf: None,
            netns: None,
            as_root: false,
            ready_timeout: Duration::from_secs(90),
        }
    }
}

static SEQ: AtomicU32 = AtomicU32::new(0);

/// Start a program in the network namespace NAME: from a thread that moves there, as only the
/// thread that asks does.
fn spawn_in(name: &str, cmd: &mut Command) -> std::io::Result<Child> {
    let ns = fs::File::open(Path::new("/run/netns").join(name))?;
    std::thread::scope(|threads| {
        let there = threads.spawn(|| {
            if unsafe { libc::setns(ns.as_raw_fd(), libc::CLONE_NEWNET) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            cmd.spawn()
        });
        there.join().expect("the thread that starts the program")
    })
}

pub struct Session {
    pub id: String,
    pub dir: PathBuf,
    pub socket: PathBuf,
    pub client: Client,
    pub backend: Backend,
    env: Env,
    xvfb: Option<Child>,
    pub display: String,
    child: Option<Child>,
    pub pid: u32,
    pub keep: bool,
}

fn chown(p: &Path, uid: u32, gid: u32) {
    if let Ok(c) = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()) {
        unsafe {
            libc::chown(c.as_ptr(), uid, gid);
        }
    }
}

pub fn mkdir_owned(p: &Path, env: &Env) -> std::io::Result<()> {
    fs::create_dir_all(p)?;
    fs::set_permissions(p, fs::Permissions::from_mode(0o755))?;
    chown(p, env.run_uid, env.run_gid);
    Ok(())
}

/// A line of a case, for guests that are containers. A guest is one also where it is not said
/// which: with both kinds of images on the computer, the default is the UML guest.
fn in_containers(line: &str) -> String {
    let mut line = line
        .replace("=debian-wheezy-08367", "=kathara-base")
        .replace("=guignol-18474", "=kathara-quagga");
    if !line.contains("--distrib=") {
        if line.starts_with("add router ") {
            line.push_str(" --distrib=kathara-quagga");
        } else if line.starts_with("add machine ") {
            line.push_str(" --distrib=kathara-base");
        }
    }
    line
}

pub fn chown_tree(p: &Path, env: &Env) {
    chown(p, env.run_uid, env.run_gid);
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            let path = e.path();
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                chown_tree(&path, env);
            } else {
                chown(&path, env.run_uid, env.run_gid);
            }
        }
    }
}

/// Start an Xvfb on a free display; returns (child, ":N").
pub fn start_xvfb(dir: &Path) -> Result<(Child, String), String> {
    let (rfd, wfd) = {
        let mut fds = [0i32; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err("pipe".into());
        }
        (fds[0], fds[1])
    };
    let log = fs::File::create(dir.join("xvfb.log")).map_err(|e| e.to_string())?;
    let mut cmd = Command::new("Xvfb");
    cmd.args([
        "-displayfd",
        &wfd.to_string(),
        "-nolisten",
        "tcp",
        "-ac",
        "-screen",
        "0",
        "1600x1000x24",
    ])
    .stdin(Stdio::null())
    .stdout(log.try_clone().unwrap())
    .stderr(log);
    unsafe {
        cmd.pre_exec(move || {
            libc::close(rfd);
            Ok(())
        });
    }
    let child = cmd.spawn().map_err(|e| format!("Xvfb: {e}"))?;
    unsafe { libc::close(wfd) };
    let mut f = unsafe { <fs::File as std::os::fd::FromRawFd>::from_raw_fd(rfd) };
    let mut s = String::new();
    let mut buf = [0u8; 16];
    let t0 = Instant::now();
    while !s.contains('\n') && t0.elapsed() < Duration::from_secs(20) {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => s.push_str(&String::from_utf8_lossy(&buf[..n])),
            Err(_) => break,
        }
    }
    let n = s.trim();
    if n.is_empty() {
        return Err("Xvfb did not report a display".into());
    }
    Ok((child, format!(":{n}")))
}

impl Session {
    pub fn launch(env: &Env, backend: &Backend, opts: &LaunchOpts) -> Result<Session, String> {
        let id = format!(
            "s{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        );
        let mut started = env.sessions.lock().unwrap_or_else(|p| p.into_inner());
        started.push(id.clone());
        drop(started);
        let dir = env.scratch.join(&id);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&env.scratch).map_err(|e| e.to_string())?;
        fs::set_permissions(&env.scratch, fs::Permissions::from_mode(0o1777)).ok();
        for sub in [
            "",
            "home",
            "tmp",
            "work",
            "shims",
            "stubs",
            "vde",
            "kernels",
            "filesystems",
        ] {
            mkdir_owned(&dir.join(sub), env).map_err(|e| e.to_string())?;
        }
        let socket = dir.join("ctl.sock");
        let spylog = dir.join("spy.jsonl");
        fs::write(&spylog, b"").map_err(|e| e.to_string())?;
        chown(&spylog, env.run_uid, env.run_gid);

        let (xvfb, display) = start_xvfb(&dir)?;

        // Shims.
        let mut path_dirs: Vec<PathBuf> = vec![];
        if opts.spy {
            for t in SPIED_TOOLS {
                let _ = symlink(env.helper("mrn-spy"), dir.join("shims").join(t));
            }
            path_dirs.push(dir.join("shims"));
        }
        for (tool, stub) in &opts.stubs {
            let _ = symlink(stub, dir.join("stubs").join(tool));
        }
        path_dirs.extend(env.oracle_path.iter().cloned());
        let base_path =
            std::env::var("PATH").unwrap_or_else(|_| "/usr/sbin:/usr/bin:/sbin:/bin".into());
        let path = format!(
            "{}:{}",
            path_dirs
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(":"),
            base_path
        );
        let mut filesystems_dir = env.filesystems_dir();
        let kernels_dir = match &opts.kernels {
            // no UML guest beside the containers, as on a computer that is not x86
            Kernels::Real if env.containers.is_some() => {
                filesystems_dir = dir.join("filesystems");
                dir.join("kernels")
            }
            Kernels::Real => env.kernels_dir(),
            Kernels::Fake(names) => {
                // Copies, not symlinks: the oracle resolves symlinked kernels as aliases of one
                // another (bin/disk.ml, epithets sharing a realpath).
                for n in names {
                    let dst = dir.join("kernels").join(n);
                    fs::copy(env.helper("mrn-fake-uml"), &dst)
                        .map_err(|e| format!("fake kernel {n}: {e}"))?;
                    fs::set_permissions(&dst, fs::Permissions::from_mode(0o755)).ok();
                    let real_cfg = env.kernels_dir().join(format!("{n}.config"));
                    if real_cfg.exists() {
                        let _ = fs::copy(real_cfg, dir.join("kernels").join(format!("{n}.config")));
                    }
                }
                dir.join("kernels")
            }
        };
        if opts.vde_prefix_spy {
            for t in ["vde_switch", "wirefilter", "slirpvde", "unixterm"] {
                let _ = symlink(env.helper("mrn-spy"), dir.join("vde").join(t));
            }
        }

        let bin = match backend {
            Backend::Oracle => env.oracle_bin.clone(),
            Backend::Rust(p) | Backend::Gui(p) => p.clone(),
        };
        let out = fs::File::create(dir.join("session.stdout")).map_err(|e| e.to_string())?;
        let err = fs::File::create(dir.join("session.stderr")).map_err(|e| e.to_string())?;
        let mut cmd = Command::new(&bin);
        cmd.arg("--control-socket").arg(&socket);
        cmd.args(&opts.extra_args);
        cmd.env_clear()
            .env("PATH", &path)
            .env("HOME", dir.join("home"))
            .env("USER", &env.run_user)
            .env("LOGNAME", &env.run_user)
            .env("DISPLAY", &display)
            .env("LANGUAGE", "C")
            .env("LC_ALL", "C")
            .env("LANG", "C")
            // the goldens' time zone, whatever this computer's
            .env("TZ", "Etc/UTC")
            .env("TMPDIR", dir.join("tmp"))
            .env("MARIONNET_TMPDIR", dir.join("tmp"))
            .env("UML_DIR", dir.join("home/.uml"))
            .env("MARIONNET_KERNELS_PATH", &kernels_dir)
            .env("MARIONNET_FILESYSTEMS_PATH", &filesystems_dir)
            .env("MARIONNET_DISABLE_WARNING_OTHER_MARIONNET_SESSIONS", "true")
            .env("MARIONNET_DISABLE_WARNING_ORPHAN_RUN_DIRECTORIES", "true")
            .env(
                "MARIONNET_DISABLE_WARNING_TEMPORARY_WORKING_DIRECTORY_AUTOMATICALLY_SET",
                "true",
            )
            // The privileged half of the NAT bridge is the root-owned gate the sudoers rule
            // names (Env::gates): a testing installation would otherwise call the copy in its
            // opam prefix, which no rule covers (the oracle's own variable, see
            // bin/nat_bridge_host.ml).
            .env(
                "MARIONNET_NATBRIDGE_SCRIPT",
                env.gates.join("marionnet-natbridge.sh"),
            )
            .env("MRN_SESSION", &id)
            .env("MRN_SPY_LOG", &spylog)
            .env("MRN_SPY_SHIMS", dir.join("shims"))
            .env("MRN_SPY_STUBS", dir.join("stubs"))
            .env("MRN_SPY_VDE", dir.join("vde"))
            .env("MRN_SPY_HOSTFS_ROOT", dir.join("tmp"))
            .current_dir(dir.join("work"))
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err);
        if !opts.as_root {
            cmd.uid(env.run_uid).gid(env.run_gid);
        }
        if let Backend::Gui(_) = backend {
            // the session's Xvfb has no GL and no accessibility bus
            cmd.env("GDK_BACKEND", "x11")
                .env("GSK_RENDERER", "cairo")
                .env("NO_AT_BRIDGE", "1")
                .env("GTK_A11Y", "none");
        }
        if opts.vde_prefix_spy {
            cmd.env(
                "MARIONNET_VDE_PREFIX",
                format!("{}/", dir.join("vde").display()),
            );
        }
        if let Some(containers) = env.containers_dir() {
            let mut own = dir.join("home");
            for sub in [".local", "share", "marionnet"] {
                own.push(sub);
                mkdir_owned(&own, env).map_err(|e| e.to_string())?;
            }
            symlink(containers, own.join("containers")).map_err(|e| e.to_string())?;
            cmd.envs(env.podman_env());
        }
        for (k, v) in &opts.extra_env {
            cmd.env(k, v);
        }
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                // a shell makes what it starts in the background deaf to Ctrl+C
                for signal in [libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGHUP] {
                    libc::signal(signal, libc::SIG_DFL);
                }
                Ok(())
            });
        }
        if let Some(conf) = &opts.user_conf {
            let own = dir.join("home/.marionnet");
            mkdir_owned(&own, env).map_err(|e| e.to_string())?;
            fs::write(own.join("marionnet.conf"), conf).map_err(|e| e.to_string())?;
        }
        let child = match &opts.netns {
            None => cmd.spawn(),
            Some(name) => spawn_in(name, &mut cmd),
        }
        .map_err(|e| format!("cannot start {}: {e}", bin.display()))?;
        let pid = child.id();
        let client = match backend {
            Backend::Oracle => Client::of_the_original(&socket, env.copies.clone()),
            _ => Client::new(&socket),
        };
        let mut s = Session {
            id,
            dir,
            socket,
            client,
            backend: backend.clone(),
            env: env.clone(),
            xvfb: Some(xvfb),
            display,
            child: Some(child),
            pid,
            keep: std::env::var("MRN_KEEP").is_ok(),
        };
        let mut alive = || crate::session::pid_alive(pid);
        if let Err(e) = s.client.wait_ready(opts.ready_timeout, &mut alive) {
            s.keep = true;
            return Err(format!("{e} (session dir {})", s.dir.display()));
        }
        Ok(s)
    }

    /// The folder of the port under test, when its gates are beside it: a package installed it.
    pub fn own_gates(&self) -> Option<PathBuf> {
        let (Backend::Rust(program) | Backend::Gui(program)) = &self.backend else {
            return None;
        };
        let folder = program.canonicalize().ok()?.parent()?.to_path_buf();
        folder.join("marionnet-tap.sh").is_file().then_some(folder)
    }

    pub fn ctl(&self, line: &str) -> Result<Reply, String> {
        let line = &self.for_its_guests(line);
        self.client.request(line).map_err(|e| self.whose(e))
    }
    pub fn ok(&self, line: &str) -> Result<Reply, String> {
        let line = &self.for_its_guests(line);
        self.client.ok(line).map_err(|e| self.whose(e))
    }
    /// The cases name the UML guests of their goldens; the containers that stand for them.
    fn for_its_guests(&self, line: &str) -> String {
        if self.env.containers.is_none() {
            return line.to_string();
        }
        in_containers(line)
    }
    /// A transport failure names the backend of the session (a case may drive both), says
    /// whether its process still runs, and gives the end of its stderr: why it stopped.
    fn whose(&self, e: String) -> String {
        if e.starts_with("no reply") || e.starts_with("sending") || e.contains("connection") {
            let state = if pid_alive(self.pid) {
                "still running"
            } else {
                "gone"
            };
            let stderr = fs::read_to_string(self.dir.join("session.stderr")).unwrap_or_default();
            let lines: Vec<&str> = stderr.lines().collect();
            let tail = lines[lines.len().saturating_sub(12)..].join("\n    ");
            format!(
                "[{} session] {e} (its process is {state}; the end of its stderr:\n    {})",
                self.backend.name(),
                if tail.is_empty() { "(empty)" } else { &tail }
            )
        } else {
            e
        }
    }
    /// Play the lines of a `.mrn` script; stops at the first refusal.
    pub fn play(&self, script: &str) -> Result<Vec<Reply>, String> {
        let mut out = vec![];
        for cmd in crate::mrn::parse(script) {
            out.push(self.ok(&cmd)?);
        }
        Ok(out)
    }
    pub fn work(&self) -> PathBuf {
        self.dir.join("work")
    }
    pub fn spy_log(&self) -> PathBuf {
        self.dir.join("spy.jsonl")
    }
    pub fn env(&self) -> &Env {
        &self.env
    }
    pub fn is_alive(&self) -> bool {
        pid_alive(self.pid)
    }

    /// The program of this session run once more beside it, in the same environment, with
    /// other arguments: for those it refuses.
    pub fn once_more(&self, args: &[&str]) -> std::io::Result<std::process::Output> {
        use std::os::unix::ffi::OsStrExt;
        let proc = PathBuf::from(format!("/proc/{}", self.pid));
        let environ = fs::read(proc.join("environ"))?;
        let mut cmd = Command::new(fs::read_link(proc.join("exe"))?);
        cmd.args(args).env_clear().stdin(Stdio::null());
        for var in environ.split(|b| *b == 0) {
            if let Some(i) = var.iter().position(|b| *b == b'=') {
                let of = std::ffi::OsStr::from_bytes;
                cmd.env(of(&var[..i]), of(&var[i + 1..]));
            }
        }
        cmd.current_dir(self.work())
            .uid(self.env.run_uid)
            .gid(self.env.run_gid)
            .output()
    }

    /// SIGKILL the session process alone (robustness scenarios).
    pub fn kill_session_process(&mut self) {
        unsafe {
            libc::kill(self.pid as i32, libc::SIGKILL);
        }
        if let Some(mut c) = self.child.take() {
            let _ = c.wait();
        }
    }

    /// Every live process of this session (marker in the environment), the session excepted.
    pub fn session_processes(&self) -> Vec<(u32, String)> {
        processes_with_marker(&self.id)
            .into_iter()
            .filter(|(p, _)| *p != self.pid)
            .collect()
    }

    pub fn quit(&mut self) {
        if self.child.is_some() && self.is_alive() {
            let _ = self
                .client
                .request_with_timeout("quit", Duration::from_secs(20));
            let t0 = Instant::now();
            while self.is_alive() && t0.elapsed() < Duration::from_secs(15) {
                std::thread::sleep(Duration::from_millis(100));
            }
            let ended = self.child.as_mut().and_then(|c| c.try_wait().ok()?);
            if let (Some(how), false) = (ended, matches!(self.backend, Backend::Oracle)) {
                if !how.success() {
                    let mut fallen = self.env.fallen.lock().unwrap_or_else(|p| p.into_inner());
                    fallen.push(format!("a session told to quit ended with {how}"));
                }
            }
        }
        self.teardown();
    }

    fn teardown(&mut self) {
        unsafe {
            libc::kill(-(self.pid as i32), libc::SIGKILL);
            libc::kill(self.pid as i32, libc::SIGKILL);
        }
        if let Some(mut c) = self.child.take() {
            let _ = c.wait();
        }
        // a machine that is a container has a guardian, which removes it: let it finish, on a
        // slow computer too. A container whose processes are gone without Podman's knowing takes
        // Podman itself from the sessions that follow
        let guarded = || {
            processes_with_marker(&self.id)
                .iter()
                .any(|m| is_guard(m.0))
        };
        let t0 = Instant::now();
        while guarded() && t0.elapsed() < Duration::from_secs(300) {
            cut_off(&self.id);
            std::thread::sleep(Duration::from_millis(100));
        }
        for _ in 0..3 {
            if kill_marked(&self.id, |_| true) == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        // Host network state a killed session cannot undo by itself: its NAT bridges (collected
        // by the gate's own `gc', which removes those of dead owners) and its taps.
        let natbridge = self.env.gates.join("marionnet-natbridge.sh");
        if natbridge.exists() {
            let _ = Command::new("runuser")
                .args(["-u", &self.env.run_user, "--"])
                .arg(&natbridge)
                .arg("gc")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        if let Ok(out) = Command::new("ip").args(["-o", "link", "show"]).output() {
            let prefix = format!("mtap{}-", self.pid);
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if let Some(name) = line
                    .split(": ")
                    .nth(1)
                    .map(|n| n.split('@').next().unwrap_or(n))
                {
                    if name.starts_with(&prefix) {
                        let _ = Command::new("ip").args(["link", "del", name]).status();
                    }
                }
            }
        }
        if let Some(mut x) = self.xvfb.take() {
            let _ = x.kill();
            let _ = x.wait();
        }
        if !self.keep {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.child.is_some() || self.xvfb.is_some() {
            self.quit();
        }
    }
}

/// Kill the processes of session `id` that `which` selects; how many they were.
fn kill_marked(id: &str, which: impl Fn(u32) -> bool) -> usize {
    let marked = processes_with_marker(id);
    let chosen: Vec<u32> = marked.iter().map(|m| m.0).filter(|p| which(*p)).collect();
    for p in &chosen {
        unsafe {
            libc::kill(*p as i32, libc::SIGCONT);
            libc::kill(*p as i32, libc::SIGKILL);
        }
    }
    chosen.len()
}

/// Kill the processes of session `id`, but for those that remove its containers.
pub fn cut_off(id: &str) {
    kill_marked(id, |p| !is_guard(p));
}

pub fn pid_alive(pid: u32) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(s) => {
            // state is the field after the parenthesised comm
            let st = s
                .rsplit(')')
                .next()
                .unwrap_or("")
                .trim_start()
                .chars()
                .next()
                .unwrap_or('X');
            st != 'Z' && st != 'X'
        }
        Err(_) => false,
    }
}

pub fn ppid(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields = stat.rsplit(')').next()?;
    fields.split_whitespace().nth(1)?.parse().ok()
}

fn comm(pid: u32) -> String {
    let name = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    name.trim().to_string()
}

/// The process that outlives a `marionnet-container` to remove its container, or one at work
/// for it (`podman rm`).
fn is_guard(pid: u32) -> bool {
    std::iter::successors(Some(pid), |p| ppid(*p)).any(|p| comm(p) == "marionnet-guard")
}

/// The process that keeps the namespace of all the containers of a user, `cmd` its command
/// line: it has the environment of the command of Podman's that happened to start it, and
/// belongs to no session.
fn is_podmans_pause(pid: u32, cmd: &str) -> bool {
    cmd == "catatonit -P" || comm(pid) == "podman pause"
}

/// Processes whose environment holds MRN_SESSION=<id>, with their command line.
pub fn processes_with_marker(id: &str) -> Vec<(u32, String)> {
    let needle = format!("MRN_SESSION={id}");
    let mut v = vec![];
    if let Ok(rd) = fs::read_dir("/proc") {
        for e in rd.flatten() {
            let name = e.file_name();
            let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if pid == std::process::id() {
                continue;
            }
            if let Ok(envb) = fs::read(format!("/proc/{pid}/environ")) {
                if envb.split(|b| *b == 0).any(|kv| kv == needle.as_bytes()) && pid_alive(pid) {
                    let cmd = fs::read(format!("/proc/{pid}/cmdline"))
                        .map(|b| {
                            String::from_utf8_lossy(&b)
                                .replace('\0', " ")
                                .trim()
                                .to_string()
                        })
                        .unwrap_or_default();
                    if !is_podmans_pause(pid, &cmd) {
                        v.push((pid, cmd));
                    }
                }
            }
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::in_containers;

    #[test]
    fn a_guest_that_is_a_container_is_asked_by_name() {
        for (line, theirs) in [
            ("add router r1", "add router r1 --distrib=kathara-quagga"),
            ("add machine m1", "add machine m1 --distrib=kathara-base"),
            (
                "add router r1 --distrib=guignol-18474",
                "add router r1 --distrib=kathara-quagga",
            ),
            (
                "add machine m1 --distrib=debian-wheezy-08367",
                "add machine m1 --distrib=kathara-base",
            ),
            ("add switch s1", "add switch s1"),
            ("start r1", "start r1"),
        ] {
            assert_eq!(in_containers(line), theirs);
        }
    }
}
