// The terminal of a machine's console, opened as its kernel does: through our script, and waiting
// for what runs in it to answer.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

const SCRIPT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/scripts/marionnet-uml-xterm.sh"
);

/// What a kernel is handed (`xterm_fd`, in arch/um/drivers): by whom, and whether it is a terminal.
/// `None`: nothing, in the time that it has.
fn handed(kernel: &UnixDatagram, time: Duration) -> Option<(i32, bool)> {
    kernel.set_read_timeout(Some(time)).unwrap();
    let mut by = [0u8; 4];
    let mut ancillary = [0u64; 8];
    unsafe {
        let mut text = libc::iovec {
            iov_base: by.as_mut_ptr().cast(),
            iov_len: by.len(),
        };
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut text;
        message.msg_iovlen = 1;
        message.msg_control = ancillary.as_mut_ptr().cast();
        message.msg_controllen = std::mem::size_of_val(&ancillary) as _;
        if libc::recvmsg(kernel.as_raw_fd(), &mut message, 0) != 4 {
            return None;
        }
        let what = libc::CMSG_DATA(libc::CMSG_FIRSTHDR(&message)).cast::<i32>();
        let what = std::ptr::read_unaligned(what);
        let is_a_terminal = libc::isatty(what) == 1;
        libc::close(what);
        Some((i32::from_ne_bytes(by), is_a_terminal))
    }
}

/// A console is opened in the terminal that this script is, which is told to run "$@". What the
/// kernel is handed, and nothing after it.
fn console_in(dir: &Path, terminal: &str) -> Option<bool> {
    let (program, socket) = (dir.join("terminal"), dir.join("xterm-pipe"));
    let words = "while [ \"$1\" != -e ]; do shift; done; shift";
    std::fs::write(&program, format!("#!/bin/bash\n{words}\n{terminal}\n")).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let kernel = UnixDatagram::bind(&socket).unwrap();
    let mut begun = Command::new("bash")
        .args([SCRIPT, "-T", "Virtual Console #0 (m1)", "-e"])
        .args(["/usr/lib//uml/port-helper", "-uml-socket"])
        .arg(&socket)
        .env("MARIONNET_UML_XTERM_NEXT", &program)
        .env(
            "MARIONNET_UML_PORT_HELPER",
            env!("CARGO_BIN_EXE_marionnet_uml_port_helper"),
        )
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let first = handed(&kernel, Duration::from_secs(15));
    let _ = std::fs::remove_file(&socket); // as a kernel does, when it is a terminal
    let second = handed(&kernel, Duration::from_millis(500));
    assert_eq!(second, None, "{terminal}: another one, after {first:?}");
    if let Some((by, true)) = first {
        // (what runs in a terminal waits for that)
        unsafe { libc::kill(by, libc::SIGKILL) };
    }
    begun.wait().unwrap();
    first.map(|(_, is_a_terminal)| is_a_terminal)
}

// A kernel waits for its terminal for ever: one that cannot open would stop its machine halfway
// through the boot, as it does in the original.
#[test]
fn a_terminal_that_does_not_open_does_not_stop_a_kernel() {
    let dir = std::env::temp_dir().join(format!("mrn-terminals-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // (`script` gives what it runs a terminal, without any window)
    let opens = r#"script -qec "$(printf '%q ' "$@")" /dev/null > /dev/null"#;
    assert_eq!(console_in(&dir, opens), Some(true), "one that opens");
    let of_another = format!("(sleep 1; {opens}) &");
    let one = console_in(&dir, &of_another);
    assert_eq!(one, Some(true), "one that ends, and leaves its window");
    assert_eq!(console_in(&dir, "exit 1"), Some(false), "a broken one");
    std::fs::remove_dir_all(&dir).unwrap();
}
