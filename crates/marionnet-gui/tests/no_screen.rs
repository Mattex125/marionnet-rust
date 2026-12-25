// The program started where there is no screen.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use std::process::Command;

/// It says so, and how to do without; the control socket it was asked for is not left there, dead.
#[test]
fn without_a_screen_it_says_so_and_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("socket");
    let mut c = Command::new(env!("CARGO_BIN_EXE_marionnet"));
    c.arg("--control-socket").arg(&socket);
    // (Wayland's is looked for in the runtime folder, too)
    for var in ["HOME", "XDG_RUNTIME_DIR", "TMPDIR", "MARIONNET_TMPDIR"] {
        c.env(var, dir.path());
    }
    for var in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "WAYLAND_SOCKET",
        "GDK_BACKEND",
    ] {
        c.env_remove(var);
    }
    let out = c.output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("there is no screen"), "{said}");
    assert!(said.contains("--headless"), "{said}");
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
    assert!(left.is_empty(), "{left:?}");
}
