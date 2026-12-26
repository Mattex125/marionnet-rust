// The UML console port helper: hands a terminal to a User-Mode Linux console.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// Ported from `bin/uml_tools/port_helper.c` and `rights.c` of the oracle (upstream: the
// port-helper of uml-utilities, (c) Jeff Dike 2002-2004, GPL v2 or later).
//
// The UML kernel opens an xterm console by running `xterm -T … -e port-helper -uml-socket
// <socket>`; `marionnet-uml-xterm` substitutes this binary for `port-helper`. It tells the
// kernel "here is the file descriptor of my stdin, as xterm gave it to me": one datagram on
// the kernel's unix socket, carrying the descriptor (SCM_RIGHTS) and our pid as the message.
// The kernel then reads and writes that terminal, and this process waits to be killed.
//
// Without it the console of a guest never opens, and a guest whose init writes to its
// console does not finish its boot.
//
// Any of our executables can play this part (`dispatch`, the first statement of their
// `main`): a single installed file is enough, and `MARIONNET_UML_PORT_HELPER` names it.

use std::ffi::CString;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

fn die(what: &str) -> ! {
    let e = std::io::Error::last_os_error();
    let _ = writeln!(std::io::stderr(), "{what}: {e}");
    std::process::exit(1)
}

/// `open_socket`: a datagram socket bound to an abstract name (the pid, `%5d`), connected to
/// the socket file of the kernel.
fn open_socket(name: &str) -> i32 {
    unsafe {
        let fd = libc::socket(libc::AF_UNIX, libc::SOCK_DGRAM, 0);
        if fd < 0 {
            die("socket");
        }
        let mut sock: libc::sockaddr_un = std::mem::zeroed();
        sock.sun_family = libc::AF_UNIX as libc::sa_family_t;
        let abstract_name = format!("{:5}", libc::getpid());
        for (i, b) in abstract_name.bytes().enumerate() {
            sock.sun_path[1 + i] = b as libc::c_char;
        }
        let len = std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t;
        if libc::bind(fd, &sock as *const _ as *const libc::sockaddr, len) < 0 {
            die("bind");
        }
        let mut peer: libc::sockaddr_un = std::mem::zeroed();
        peer.sun_family = libc::AF_UNIX as libc::sa_family_t;
        let path = CString::new(name).unwrap_or_default();
        let bytes = path.as_bytes();
        let n = bytes.len().min(peer.sun_path.len() - 1);
        for (i, b) in bytes[..n].iter().enumerate() {
            peer.sun_path[i] = *b as libc::c_char;
        }
        if libc::connect(fd, &peer as *const _ as *const libc::sockaddr, len) != 0 {
            die("connect");
        }
        fd
    }
}

/// `send_fd`: pass `fd` over the connected socket `target`, with `msg` as the payload.
fn send_fd(fd: i32, target: i32, msg: &[u8]) -> i32 {
    unsafe {
        let space = libc::CMSG_SPACE(std::mem::size_of::<i32>() as u32) as usize;
        let mut anc = vec![0u8; space];
        let mut iov = libc::iovec {
            iov_base: msg.as_ptr() as *mut libc::c_void,
            iov_len: msg.len(),
        };
        let mut hdr: libc::msghdr = std::mem::zeroed();
        hdr.msg_iov = &mut iov;
        hdr.msg_iovlen = 1;
        hdr.msg_control = anc.as_mut_ptr() as *mut libc::c_void;
        hdr.msg_controllen = space as _;
        let cmsg = libc::CMSG_FIRSTHDR(&hdr);
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<i32>() as u32) as _;
        std::ptr::write_unaligned(libc::CMSG_DATA(cmsg) as *mut i32, fd);
        hdr.msg_controllen = (*cmsg).cmsg_len as _;
        if libc::sendmsg(target, &hdr, 0) < 0 {
            -std::io::Error::last_os_error().raw_os_error().unwrap_or(1)
        } else {
            0
        }
    }
}

/// How a process ended, if it did: with an error, as far as that is known.
fn ended(pid: &str) -> Option<bool> {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return Some(false);
    };
    // (its state is after its name, its exit code is the last word)
    let mut words = stat.rsplit_once(')')?.1.split_whitespace();
    let is_over = matches!(words.next(), Some("Z" | "X"));
    is_over.then(|| words.next_back().is_some_and(|code| code != "0"))
}

/// How long the window of a terminal may take: of one that has ended, and well (it opens its
/// windows in a process of its own), and of any other one.
const WINDOWS: [Duration; 2] = [Duration::from_secs(20), Duration::from_secs(60)];

/// `-watch <pid> <socket>`: the terminal `pid` was started for the kernel that listens to
/// `socket`, and to run the helper. One that does not (there is nobody at this screen, it does
/// not take its options…) leaves the kernel waiting for ever, halfway through the boot of its
/// machine. What it is given here is no terminal, and it goes on without a console.
fn watch(pid: &str, socket: &str, [of_an_ended_one, of_any]: [Duration; 2]) {
    let begun = Instant::now();
    let mut its_end = None;
    // (the kernel takes its socket away as soon as it has its terminal)
    while Path::new(socket).exists() {
        let in_vain = match ended(pid) {
            Some(badly) => {
                let since = its_end.get_or_insert_with(Instant::now).elapsed();
                badly || since > of_an_ended_one
            }
            None => begun.elapsed() > of_any,
        };
        if in_vain {
            let me = std::process::id().to_ne_bytes();
            send_fd(0, open_socket(socket), &me);
            // (it leaves the file there, when what it is given is no terminal)
            let _ = std::fs::remove_file(socket);
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The helper's whole job, then wait to be killed: never returns. The same program guards a
/// kernel (`remains`), and watches over the terminal that is to run it ([`watch`]).
pub fn run(args: &[String]) -> ! {
    match args.get(1).map(String::as_str) {
        Some(crate::remains::GUARD) => crate::remains::guard(args),
        Some(WATCH) => {
            if let [_, _, pid, socket] = args {
                watch(pid, socket, WINDOWS);
            }
            std::process::exit(0)
        }
        _ => {}
    }
    let fd = if args.len() > 2 && args[1] == "-uml-socket" {
        // inherited a file name, not an open descriptor
        open_socket(&args[2])
    } else {
        // inherited the descriptor of the listening TCP socket
        3
    };
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        if libc::ioctl(0, libc::TIOCNOTTY, 0) < 0 {
            let e = std::io::Error::last_os_error();
            let _ = writeln!(
                std::io::stderr(),
                "TIOCNOTTY failed in port-helper, check UML's exec call for xterm or telnetd: {e}"
            );
        }
        let pid: i32 = libc::getpid();
        send_fd(0, fd, &pid.to_ne_bytes());
        libc::pause();
    }
    std::process::exit(0)
}

/// The word of `marionnet-uml-xterm` for a helper that is to [`watch`].
const WATCH: &str = "-watch";

/// The argv shapes of a port helper: UML runs `port-helper -uml-socket <socket>`, which the
/// xterm wrapper rewrites to our executable; an executable *named* after the helper is one too.
pub fn is_port_helper_call(args: &[String]) -> bool {
    let named = args
        .first()
        .and_then(|a| std::path::Path::new(a).file_name())
        .map(|n| n == "marionnet_uml_port_helper")
        .unwrap_or(false);
    let ours = ["-uml-socket", crate::remains::GUARD, WATCH];
    named || (args.len() > 2 && ours.contains(&&*args[1]))
}

/// To be called first in `main`, before any thread, logging or use of stdout (fd 0 is the
/// console's terminal): if this process was started as a port helper, be one and never return.
pub fn dispatch() {
    let args: Vec<String> = std::env::args().collect();
    if is_port_helper_call(&args) {
        run(&args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_calls_of_uml_and_of_the_wrapper_are_recognized() {
        assert!(is_port_helper_call(&v(&[
            "/usr/bin/marionnet",
            "-uml-socket",
            "/tmp/xterm-pipeX"
        ])));
        assert!(is_port_helper_call(&v(&[
            "/opt/bin/marionnet_uml_port_helper"
        ])));
        assert!(!is_port_helper_call(&v(&[
            "marionnet-rs",
            "--control-socket",
            "/tmp/s"
        ])));
        assert!(is_port_helper_call(&v(&["marionnet", "-guard", "7", "a"])));
        assert!(is_port_helper_call(&v(&["marionnet", "-watch", "7", "a"])));
        assert!(!is_port_helper_call(&v(&["marionnet-rs", "-uml-socket"])));
        assert!(!is_port_helper_call(&v(&["marionnet"])));
    }

    /// The others are in tests/terminals.rs: this one waits for a screen that does not answer.
    #[test]
    fn a_kernel_does_not_wait_for_ever_for_a_terminal_that_goes_on() {
        let socket = std::env::temp_dir().join(format!("mrn-watch-{}", std::process::id()));
        let kernel = std::os::unix::net::UnixDatagram::bind(&socket).unwrap();
        let mut terminal = std::process::Command::new("sleep");
        let mut terminal = terminal.arg("30").spawn().unwrap();
        let [now, later] = [300, 60_000].map(Duration::from_millis);
        let pid = terminal.id().to_string();
        watch(&pid, socket.to_str().unwrap(), [later, now]);
        kernel.set_nonblocking(true).unwrap();
        assert_eq!(kernel.recv(&mut [0; 8]).unwrap(), 4);
        assert_eq!(terminal.try_wait().unwrap(), None);
        assert!(!socket.exists());
        terminal.kill().unwrap();
        terminal.wait().unwrap();
    }
}
