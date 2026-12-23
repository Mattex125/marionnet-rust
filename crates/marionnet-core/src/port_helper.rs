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

/// The helper's whole job, then wait to be killed: never returns. The same program guards a
/// kernel (`remains`).
pub fn run(args: &[String]) -> ! {
    if args.get(1).is_some_and(|a| a == crate::remains::GUARD) {
        crate::remains::guard(args)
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

/// The argv shapes of a port helper: UML runs `port-helper -uml-socket <socket>`, which the
/// xterm wrapper rewrites to our executable; an executable *named* after the helper is one too.
pub fn is_port_helper_call(args: &[String]) -> bool {
    let named = args
        .first()
        .and_then(|a| std::path::Path::new(a).file_name())
        .map(|n| n == "marionnet_uml_port_helper")
        .unwrap_or(false);
    named || (args.len() > 2 && ["-uml-socket", crate::remains::GUARD].contains(&&*args[1]))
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
        assert!(!is_port_helper_call(&v(&["marionnet-rs", "-uml-socket"])));
        assert!(!is_port_helper_call(&v(&["marionnet"])));
    }
}
