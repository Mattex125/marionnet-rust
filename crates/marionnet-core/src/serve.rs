// Serving the control protocol on a Unix socket.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! `--control-socket <path>`: the oracle's control protocol on a Unix socket (one request
//! line, one JSON reply line, as many exchanges per connection as the client wants, at most 8
//! connections at a time). Shared by the headless `marionnet-rs` and the GUI `marionnet`,
//! which serves it from its own session, as the oracle's GUI does.

use crate::control::{After, Server};
use crate::inventory::Inventory;
use crate::ocaml;
use crate::project::State;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const MAX_SESSIONS: usize = 8;

/// The path that fits in the address of a Unix socket (`sun_path`, less its final NUL).
const LONGEST_PATH: usize = 107;

/// The socket this process serves, to be removed when it leaves.
static SOCKET: Mutex<Option<PathBuf>> = Mutex::new(None);

/// The `--control-socket` of a command line (`--control-socket P` or `--control-socket=P`).
pub fn socket_path_of(args: &[String]) -> Option<PathBuf> {
    let mut it = args.iter();
    let mut socket = None;
    while let Some(a) = it.next() {
        if a == "--control-socket" {
            socket = it.next().cloned();
        } else if let Some(v) = a.strip_prefix("--control-socket=") {
            socket = Some(v.to_string());
        }
    }
    socket.map(PathBuf::from)
}

/// Can this path name a control socket? Asked before anything else is done, as the oracle
/// does: who drives a session gets its refusal at once.
pub fn check_path(path: &Path) -> Result<(), String> {
    let length = path.as_os_str().len();
    if !path.is_absolute() {
        Err(format!(
            "an absolute path is required (got {})",
            ocaml::q(&path.display().to_string())
        ))
    } else if length > LONGEST_PATH {
        Err(format!("the path is {length} bytes long, more than the {LONGEST_PATH} bytes a unix socket address (sun_path) can hold"))
    } else {
        Ok(())
    }
}

fn prepare(path: &Path) -> Result<(), String> {
    let dir = path.parent().unwrap_or(Path::new("."));
    match std::fs::metadata(dir) {
        Err(_) => {
            std::fs::create_dir(dir).map_err(|e| {
                format!(
                    "cannot create {}: {e}",
                    ocaml::q(&dir.display().to_string())
                )
            })?;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(m) if !m.is_dir() => {
            return Err(format!(
                "{} is not a directory",
                ocaml::q(&dir.display().to_string())
            ))
        }
        Ok(m) => {
            let mode = m.permissions().mode();
            if mode & 0o022 != 0 && mode & 0o1000 == 0 {
                return Err(format!(
                    "{} is writable by group or others without the sticky bit (mode 0{:o}): refusing to put a control socket there",
                    ocaml::q(&dir.display().to_string()),
                    mode & 0o7777
                ));
            }
        }
    }
    if path.exists() {
        if UnixStream::connect(path).is_ok() {
            return Err(format!(
                "{} is already served by a live process",
                ocaml::q(&path.display().to_string())
            ));
        }
        std::fs::remove_file(path).map_err(|e| {
            format!(
                "cannot remove the stale {}: {e}",
                ocaml::q(&path.display().to_string())
            )
        })?;
    }
    Ok(())
}

fn session(server: Arc<Server>, stream: UnixStream) {
    let mut out = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let mut buf = vec![];
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
        }
        let line = ocaml::string_of_bytes(&buf);
        let (reply, after) = server.dispatch(&line);
        if out.write_all(&reply.to_line()).is_err() {
            return;
        }
        let _ = out.flush();
        if let After::Quit = after {
            quit(&server);
        }
    }
}

/// The checks the oracle runs when it starts (`marionnet.ml`, `talking.ml`,
/// `tap_provider.ml`): can the temporary directory hold sparse files, can taps be made
/// without a password (then those of the sessions that were killed go away, and here their NAT
/// bridges too), are the VDE tools and Graphviz installed. Their verdicts matter to the
/// simulation of machines; what they run on the host is part of the observable behaviour.
pub fn startup_probes() {
    let quiet = |c: &mut Command| {
        let c = c.stdin(Stdio::null()).stdout(Stdio::null());
        c.stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    };
    let tmp = crate::model::temporary_directory();
    quiet(
        Command::new("bash")
            .arg("-c")
            .arg(include_str!("scripts/can-directory-host-sparse-files.sh"))
            .arg("can-directory-host-sparse-files")
            .arg(&tmp),
    );
    if Path::new("/dev/net/tun").exists() {
        let script = crate::config::gate("marionnet-tap.sh", "MARIONNET_TAP_SCRIPT");
        let probe = format!("sudo -n '{script}' probe");
        if quiet(Command::new("sh").arg("-c").arg(probe)) {
            crate::uml::purge_orphan_taps();
        }
    }
    crate::host::purge_orphan_bridges();
    let prefix = crate::sim::vde_prefix();
    for tool in [
        format!("{prefix}vde_switch"),
        format!("{prefix}slirpvde"),
        "dot".into(),
    ] {
        let base = tool.rsplit('/').next().unwrap_or(&tool).to_string();
        quiet(Command::new("sh").arg("-c").arg(format!("which {base}")));
    }
}

/// What root is told, in the words of the original, which goes on too.
const TO_ROOT: (&str, &str) = (
    "You should not be root!",
    "Marionnet is running with UID 0; this is bad from a security point of view... Continuing \
     anyway.",
);

fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

/// The notices about the images that have not the date of what was published, in the words of the
/// original too.
fn wrong_dates(inv: &Inventory) -> Vec<(&'static str, String)> {
    let mut out = vec![];
    for kind in [&inv.machine, &inv.router] {
        for f in &kind.filesystems {
            let Some((there, published)) = f.wrong_date() else {
                continue;
            };
            let file = f.path.canonicalize().unwrap_or_else(|_| f.path.clone());
            let command = crate::doctor::date_command(&file, published);
            let body = format!(
                "The filesystem `{}{}' has the mtime {there}, but the expected value was \
                 {published}.\nPlease run the command:\n\n<tt><small>{}</small></tt>\n\nin order \
                 to fix this inconsistency. Otherwise, machines or routers with this filesystem \
                 defined in a project created elsewhere can not be restarted.",
                kind.prefix,
                f.epithet,
                crate::host::markup_escape(&command),
            );
            out.push(("Modification time (MTIME) inconsistency", body));
        }
    }
    out
}

/// The session of a new process: options from the command line, the installed images, the
/// runtime threads.
pub fn new_server(args: &[String]) -> Result<Arc<Server>, String> {
    crate::config::set_options(crate::config::Options::from_args(args));
    let inv = Arc::new(Inventory::discover());
    let mut state = State::new(inv);
    if is_root() {
        let (title, body) = TO_ROOT;
        state.notes.push("warning", title, body, vec![]);
    }
    for (title, body) in wrong_dates(&state.inv) {
        state.notes.push("warning", title, &body, vec![]);
    }
    let server =
        Server::new(state).map_err(|e| format!("cannot start the simulation threads: {e}"))?;
    crate::recovery::watch(&server);
    Ok(Arc::new(server))
}

/// Make the socket file ready and bind it (mode 0600).
pub fn bind(path: &Path) -> Result<UnixListener, String> {
    prepare(path).map_err(|d| format!("cannot serve {}: {d}", path.display()))?;
    let listener = UnixListener::bind(path)
        .map_err(|e| format!("cannot serve {}: bind failed: {e}", path.display()))?;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    *socket() = Some(path.to_path_buf());
    Ok(listener)
}

fn socket() -> std::sync::MutexGuard<'static, Option<PathBuf>> {
    SOCKET.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a process that ends by itself leaves tidy: the bridges (the `at_exit` of the two
/// bridge hosts) and the socket file, whose absence says that the session is over.
pub fn at_exit() {
    crate::host::at_exit();
    if let Some(path) = socket().take() {
        let _ = std::fs::remove_file(path);
    }
}

/// The slot of a session, given back however the session ends.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A session slot, if one is free or frees itself within `grace`: a client that sends its
/// requests one connection after the other has closed the previous ones, but their threads
/// may not have seen it yet on a loaded host; those slots are about to be given back.
fn enter(sessions: &Arc<AtomicUsize>, grace: std::time::Duration) -> Option<Slot> {
    let t0 = std::time::Instant::now();
    loop {
        let n = sessions.load(Ordering::SeqCst);
        if n < MAX_SESSIONS {
            if sessions
                .compare_exchange(n, n + 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return Some(Slot(sessions.clone()));
            }
            continue;
        }
        if t0.elapsed() >= grace {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Accept connections for ever (each in its own thread). At most 8 sessions at a time, as
/// the oracle; a ninth gets its refusal (after a short grace for a slot being given back).
pub fn serve(server: Arc<Server>, listener: UnixListener) {
    accept(listener, move |stream| session(server.clone(), stream));
}

fn accept(listener: UnixListener, session: impl Fn(UnixStream) + Send + Sync + 'static) {
    let (session, sessions) = (Arc::new(session), Arc::new(AtomicUsize::new(0)));
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else { continue };
        let (session, sessions) = (session.clone(), sessions.clone());
        std::thread::spawn(move || {
            let Some(_slot) = enter(&sessions, std::time::Duration::from_secs(2)) else {
                let _ = stream.write_all(
                    format!(
                        "{{\"ok\":false,\"error\":\"internal\",\"detail\":\"too many concurrent control sessions (max {MAX_SESSIONS})\"}}\n"
                    )
                    .as_bytes(),
                );
                return;
            };
            session(stream);
        });
    }
}

/// Where [`tell`] writes.
static TOLD: AtomicI32 = AtomicI32::new(-1);

/// The last of the ending signals.
static ENDING: AtomicI32 = AtomicI32::new(0);

/// The signal that has asked this process to end, if one has: known at once, before whoever
/// listens (`on_ending_signals`) has its turn.
pub fn told_to_end() -> Option<i32> {
    Some(ENDING.load(Ordering::Relaxed)).filter(|s| *s != 0)
}

/// A signal handler: it may only do this much.
extern "C" fn tell(signal: i32) {
    ENDING.store(signal, Ordering::Relaxed);
    unsafe {
        let errno = *libc::__errno_location();
        libc::write(
            TOLD.load(Ordering::Relaxed),
            [signal as u8].as_ptr().cast(),
            1,
        );
        *libc::__errno_location() = errno;
    }
}

/// Call `f` (in a thread of its own) at each signal that asks this process to end: Ctrl+C in
/// its terminal, `kill`, the terminal that is closed. Those that whoever started it chose to
/// ignore stay ignored (`nohup`, `&` in a script). The programs that it runs are not concerned.
pub fn on_ending_signals(mut f: impl FnMut(i32) + Send + 'static) {
    use std::os::fd::FromRawFd;
    let mut ends = [0; 2];
    if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return;
    }
    let mut pipe = unsafe { std::fs::File::from_raw_fd(ends[0]) };
    TOLD.store(ends[1], Ordering::Relaxed);
    std::thread::spawn(move || {
        let mut signal = [0u8];
        while pipe.read_exact(&mut signal).is_ok() {
            f(signal[0].into());
        }
    });
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, std::ptr::null(), &mut action);
            if action.sa_sigaction != libc::SIG_IGN {
                action.sa_sigaction = tell as extern "C" fn(i32) as usize;
                action.sa_flags = libc::SA_RESTART;
                libc::sigaction(signal, &action, std::ptr::null_mut());
            }
        }
    }
}

/// Quit in order at the first of the ending signals, at once at the second.
fn quit_when_told(prog: &str, server: &Arc<Server>) {
    let (prog, server) = (prog.to_string(), server.clone());
    let mut told = false;
    on_ending_signals(move |signal| {
        if std::mem::replace(&mut told, true) {
            std::process::exit(128 + signal);
        }
        let (prog, server) = (prog.clone(), server.clone());
        std::thread::spawn(move || {
            // whoever sits an exam loses nothing: leaving is saving, as in the original
            if crate::config::options().exam {
                let r = server.close(Some(true)).to_value();
                if r["ok"] != true && r["error"] != "no_active_project" {
                    let why = r["detail"].as_str().unwrap_or_default();
                    let _ = writeln!(std::io::stderr(), "{prog}: {why}");
                    return;
                }
            }
            let lost = {
                let st = server.lock();
                let to_save = st.loaded() && !st.saved();
                st.filename.clone().filter(|_| to_save)
            };
            if let Some(file) = lost {
                let what = format!("{prog}: {} had unsaved changes\n", file.display());
                let _ = std::io::stderr().write_all(what.as_bytes());
            }
            quit(&server)
        });
    });
}

/// Say, where there is no window for it, what the sessions that died have left.
pub fn tell_of_unsaved_work(prog: &str) {
    let prog = prog.to_string();
    std::thread::spawn(move || {
        let found = crate::recovery::at_start();
        if let Some(line) = crate::recovery::in_a_line(&prog, &found) {
            let _ = std::io::stderr().write_all(line.as_bytes());
        }
    });
}

/// A headless process serving `path`, in the oracle's order: options, start-up probes, the
/// socket, the session (`prog` names the program in its error messages).
pub fn run_headless(prog: &str, args: &[String], path: &Path) -> ! {
    let refuse = |d: String| -> ! {
        eprintln!("{prog}: --control-socket: {d}");
        std::process::exit(1)
    };
    if let Err(d) = check_path(path) {
        refuse(d);
    }
    crate::config::set_options(crate::config::Options::from_args(args));
    startup_probes();
    let listener = bind(path).unwrap_or_else(|d| refuse(d));
    if is_root() {
        eprintln!("{prog}: {} {}", TO_ROOT.0, TO_ROOT.1);
    }
    let server = match new_server(args) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{prog}: {e}");
            std::process::exit(1);
        }
    };
    quit_when_told(prog, &server);
    tell_of_unsaved_work(prog);
    serve(server, listener);
    std::process::exit(0)
}

/// `quit`: close the project (its components are powered off) and leave. At once: this is the
/// thread of whoever asked it, and at an `exit` the libraries put away what the window, in its
/// own thread, still draws with.
pub fn quit(server: &Server) -> ! {
    {
        let mut st = server.lock();
        st.close();
    }
    at_exit();
    let _ = std::io::stdout().flush();
    unsafe { libc::_exit(0) }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_control_socket_has_an_absolute_path_that_fits_its_address() {
        let of = |n: usize| PathBuf::from(format!("/{}", "s".repeat(n - 1)));
        assert_eq!(check_path(&of(107)), Ok(()));
        let e = check_path(&of(108)).unwrap_err();
        assert!(e.contains("108 bytes long, more than the 107 bytes"), "{e}");
        let e = check_path(Path::new("here.sock")).unwrap_err();
        assert_eq!(e, "an absolute path is required (got \"here.sock\")");
    }

    /// The test that is running, started once more as a program of its own which does `what` and
    /// ends: its exit code. (There, this does not return.)
    pub(crate) fn alone(what: impl FnOnce()) -> Option<i32> {
        const ALONE: &str = "MARIONNET_TEST_ALONE";
        if std::env::var_os(ALONE).is_some() {
            what();
            unreachable!("it does not end");
        }
        let test = std::thread::current().name().unwrap().to_string();
        let mut again = Command::new(std::env::current_exe().unwrap());
        again.args(["--exact", &test]).env(ALONE, "1");
        again.stdout(Stdio::null()).status().unwrap().code()
    }

    #[test]
    fn to_quit_does_not_put_away_what_the_window_draws_with() {
        extern "C" fn put_away() {
            unsafe { libc::_exit(7) }
        }
        let code = alone(|| {
            unsafe { libc::atexit(put_away) };
            let server = Server::new(State::new(Arc::default())).unwrap();
            let _ = std::thread::spawn(move || quit(&server)).join();
        });
        assert_eq!(code, Some(0));
    }

    #[test]
    fn an_ending_signal_is_known_before_who_listens_has_its_turn() {
        let code = alone(|| {
            on_ending_signals(|_| std::thread::sleep(Duration::from_secs(60)));
            assert_eq!(told_to_end(), None);
            unsafe { libc::raise(libc::SIGTERM) };
            std::process::exit(told_to_end().unwrap_or(0));
        });
        assert_eq!(code, Some(libc::SIGTERM));
    }

    #[test]
    fn a_slot_given_back_soon_is_waited_for_a_ninth_session_is_refused() {
        let n = Arc::new(AtomicUsize::new(MAX_SESSIONS));
        let n2 = n.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            n2.fetch_sub(1, Ordering::SeqCst);
        });
        let slot = enter(&n, Duration::from_secs(2));
        t.join().unwrap();
        assert_eq!(n.load(Ordering::SeqCst), MAX_SESSIONS);
        let t0 = Instant::now();
        assert!(enter(&n, Duration::from_millis(200)).is_none());
        assert!(t0.elapsed() >= Duration::from_millis(200));
        drop(slot);
        assert!(enter(&n, Duration::ZERO).is_some());
    }

    #[test]
    fn a_session_that_fails_gives_its_slot_back() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("socket");
        let listener = UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            accept(listener, |mut stream| {
                stream.write_all(b"heard").unwrap();
                panic!("a session that fails, for the test");
            })
        });
        for n in 0..3 * MAX_SESSIONS {
            let mut said = String::new();
            let mut client = UnixStream::connect(&path).unwrap();
            client.read_to_string(&mut said).unwrap();
            assert_eq!(said, "heard", "after {n} sessions");
        }
    }
}
