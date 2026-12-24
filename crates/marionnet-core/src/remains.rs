// What a User-Mode Linux kernel leaves behind when it does not end by itself.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! A kernel that halts takes everything with it. One that is killed does not. The processes of
//! its guest, which it ran step by step (ptrace), are let go: they run on by themselves, on this
//! computer, where what they ask for means something else; most end at once, some turn for ever,
//! a whole processor each. Its threads, its terminal and the port helper sleep for ever. (From
//! Linux 6.13 on, the processes of a guest die with their kernel.)
//!
//! It happens when Marionnet dies without quitting (a crash, the end of the user's session): the
//! kernels are killed with it. And, seldom, at a halt: a process that was ending is forgotten.
//!
//! The original kills, when it quits, the descendants that it has seen, once every four seconds
//! (`descendants_monitor.ml`); nothing is done when it dies (quirk Q-18). Here each kernel is
//! cleaned up after when it ends, and has a guard for the case where it is Marionnet that ends
//! first: a process that waits on a pipe whose other end closes with Marionnet.

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// In the environment of a kernel, hence in that of all it starts: which kernel it is.
pub const VARIABLE: &str = "MARIONNET_UML_ID";

/// The first word given to a guard (`port_helper::dispatch`): then its kernel, and the
/// [`VARIABLE`] of that one.
pub const GUARD: &str = "-guard";

/// What may end by itself (the recorder of a terminal, writing the last words) has so long.
const GRACE: Duration = Duration::from_secs(1);
const LIMIT: Duration = Duration::from_secs(5);

fn boot_id() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// This process, told from any other that has, had or will have its number: what says, in what
/// it could leave behind, whose it is.
pub(crate) fn myself() -> String {
    let pid = std::process::id();
    let start = crate::uml::starttime(pid).unwrap_or(0);
    format!("{pid} {start} {}", boot_id())
}

/// Does the process that [`myself`] told still run? (One that has ended is there until its
/// parent asks how: a few seconds, in a container whose first process is not a real `init`.)
pub(crate) fn is_running(who: &str) -> bool {
    let mut w = who.split_whitespace();
    let (Some(pid), Some(start), boot) = (w.next(), w.next(), w.next()) else {
        return false;
    };
    let Ok(pid) = pid.parse::<u32>() else {
        return false;
    };
    let ended = || {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        let state = stat
            .rsplit_once(") ")
            .map(|(_, rest)| rest.starts_with(['Z', 'X']));
        state.unwrap_or(true)
    };
    let the_same = |t: u64| start.parse() == Ok(t);
    boot == Some(boot_id().as_str()) && crate::uml::starttime(pid).is_some_and(the_same) && !ended()
}

/// The [`VARIABLE`] of a new kernel: no other has it, of this session or of another one.
pub fn new_id() -> String {
    static KERNELS: AtomicU64 = AtomicU64::new(1);
    let me = std::process::id();
    let since = crate::uml::starttime(me).unwrap_or(0);
    let n = KERNELS.fetch_add(1, Ordering::SeqCst);
    format!("{me}-{since}-{n}")
}

/// The processes that come from the kernel `id`, itself included.
fn of_kernel(id: &str) -> Vec<i32> {
    let wanted = format!("{VARIABLE}={id}");
    let from_it = |pid: &i32| {
        std::fs::read(format!("/proc/{pid}/environ"))
            .is_ok_and(|all| all.split(|b| *b == 0).any(|v| v == wanted.as_bytes()))
    };
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .filter(from_it)
        .collect()
}

/// Wait for the end of a child, and leave it as it is: its number is still its own.
pub fn wait_unreaped(pid: u32) {
    loop {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let how = libc::WEXITED | libc::WNOWAIT;
        let r = unsafe { libc::waitid(libc::P_PID, pid, &mut info, how) };
        let e = std::io::Error::last_os_error();
        if r == 0 || e.kind() != std::io::ErrorKind::Interrupted {
            return;
        }
    }
}

/// Kill what the kernel `id` leaves (and itself, if it is there). `pid` is its process, which
/// must not have been reaped, or be that of a Marionnet that has just died.
pub fn clean_up_after(pid: u32, id: &str) {
    // The session that it opens before anything else: the processes of the guest, its own
    // threads, its terminal. (0 and 1 would be everybody's.)
    if pid > 1 {
        unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
    }
    // The rest have sessions of their own: the port helper, the thread that follows the size of
    // the terminal.
    let t0 = Instant::now();
    while t0.elapsed() < LIMIT {
        let left = of_kernel(id);
        if left.is_empty() {
            return;
        }
        if t0.elapsed() >= GRACE {
            for p in left {
                unsafe { libc::kill(p, libc::SIGKILL) };
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The process that cleans up after a kernel if Marionnet ends before it.
pub struct Guard(Option<Child>);

impl Guard {
    /// Without a guard, should it not start, there is only what the original does.
    pub fn over(pid: u32, id: &str) -> Guard {
        let program = crate::config::companion_binary_path("marionnet_uml_port_helper");
        let guard = Command::new(program)
            .args([GUARD, &pid.to_string(), id])
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // what the user's terminal sends to Marionnet is not for it
            .process_group(0)
            .spawn();
        Guard(guard.ok())
    }

    /// The kernel has ended, and has been cleaned up after.
    pub fn dismiss(self) {
        if let Some(mut guard) = self.0 {
            if let Some(mut pipe) = guard.stdin.take() {
                let _ = pipe.write_all(b".");
            }
            let _ = guard.wait();
        }
    }
}

/// The whole life of a guard: `<program> -guard <pid> <id>`. A word on its standard input
/// dismisses it; the end of it without a word is the death of Marionnet.
pub fn guard(args: &[String]) -> ! {
    unsafe {
        for s in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::signal(s, libc::SIG_IGN);
        }
        libc::prctl(libc::PR_SET_NAME, c"marionnet-guard".as_ptr());
    }
    let dismissed = std::io::stdin().read_exact(&mut [0u8]).is_ok();
    if let (false, Some(pid), Some(id)) = (
        dismissed,
        args.get(2).and_then(|p| p.parse().ok()),
        args.get(3),
    ) {
        clean_up_after(pid, id);
    }
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A kernel's likes: a process with one in its session and one in a session of its own,
    /// all of them deaf to what is not SIGKILL.
    fn kernel(id: &str) -> Child {
        let deaf = "trap '' HUP INT TERM; ";
        let script = format!("{deaf} sleep 600 & setsid sleep 600 & exec sleep 600");
        let mut c = Command::new("sh");
        c.args(["-c", &script]).env(VARIABLE, id).process_group(0);
        let c = c.spawn().unwrap();
        let t0 = Instant::now();
        while of_kernel(id).len() < 3 && t0.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(of_kernel(id).len(), 3);
        c
    }

    #[test]
    fn a_process_is_told_from_the_others() {
        let me = myself();
        assert!(is_running(&me));
        let w: Vec<&str> = me.split(' ').collect();
        // its number, in the hands of another one, or before the computer was started again
        assert!(!is_running(&format!("{} 1 {}", w[0], w[2])));
        assert!(!is_running(&format!("{} {} another-boot", w[0], w[1])));
        assert!(!is_running(""));
        let mut c = Command::new("sleep").arg("60").spawn().unwrap();
        let start = crate::uml::starttime(c.id()).unwrap_or(0);
        let who = format!("{} {start} {}", c.id(), w[2]);
        assert!(is_running(&who));
        c.kill().unwrap();
        wait_unreaped(c.id());
        assert!(crate::uml::starttime(c.id()).is_some() && !is_running(&who));
        c.wait().unwrap();
        assert!(!is_running(&who));
    }

    #[test]
    fn nothing_is_left_of_a_kernel_that_was_killed() {
        let (one, other) = (new_id(), new_id());
        assert_ne!(one, other);
        let (mut a, mut b) = (kernel(&one), kernel(&other));
        a.kill().unwrap();
        wait_unreaped(a.id());
        // still there, a zombie: its number is nobody else's
        assert!(crate::uml::starttime(a.id()).is_some());
        assert_eq!(of_kernel(&one).len(), 2);
        clean_up_after(a.id(), &one);
        assert_eq!(of_kernel(&one), Vec::<i32>::new());
        a.wait().unwrap();
        // the other kernel is not concerned
        assert_eq!(of_kernel(&other).len(), 3);
        // the guard finds the kernel alive, or dying
        clean_up_after(b.id(), &other);
        assert_eq!(of_kernel(&other), Vec::<i32>::new());
        b.wait().unwrap();
    }
}
