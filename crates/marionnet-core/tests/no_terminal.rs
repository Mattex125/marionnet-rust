// On a computer without xterm (needs the programs of VDE; skipped without them, but not on GitHub).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use marionnet_core::api::open_console;
use marionnet_core::control::Server;
use marionnet_core::doctor::which;
use marionnet_core::inventory::Inventory;
use marionnet_core::project::State;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn a_switch_does_without_its_terminal_and_that_is_said() {
    let dir = std::env::temp_dir().join(format!("mrn-no-terminal-{}", std::process::id()));
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for program in ["vde_switch", "wirefilter", "setpriv", "sh"] {
        let Some(installed) = which(program) else {
            assert!(std::env::var_os("CI").is_none(), "{program} is missing");
            eprintln!("skipped: {program} not installed");
            return;
        };
        std::os::unix::fs::symlink(installed, bin.join(program)).unwrap();
    }
    std::env::set_var("PATH", &bin);
    if which("xterm").is_some() {
        eprintln!("skipped: /usr/sbin is /usr/bin here, and has an xterm");
        return;
    }
    std::env::set_var("DISPLAY", ":0");
    std::env::set_var("MARIONNET_TMPDIR", &dir);
    let server = Server::new(State::new(Arc::new(Inventory::default()))).unwrap();
    let ok = |line: &str| {
        let (r, _) = server.dispatch(line);
        assert!(r.is_ok(), "{line}: {}", r.to_value());
    };
    ok(&format!("new {}", dir.join("t.mar").display()));
    ok("add switch s1");
    ok("set s1 show_vde_terminal true");
    ok("start s1");
    ok("wait s1 --state=on --timeout=20");
    // the terminal ends as soon as it begins, and the switch does not
    std::thread::sleep(Duration::from_millis(500));
    ok("wait s1 --state=on --timeout=1");
    let notes = server.lock().notes.list.clone();
    let titles: Vec<&str> = notes.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(titles, ["The terminals of switches and routers"]);
    // the double click on it
    let why = "the terminal of s1 does not open: xterm is not installed on this computer";
    assert_eq!(open_console(&server, "s1"), Err(why.to_string()));
    ok("close --no-save");
    let _ = std::fs::remove_dir_all(&dir);
}
