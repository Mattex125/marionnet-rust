// On a computer where some program is not installed (needs those of VDE; skipped without them, but
// not on GitHub).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use marionnet_core::api::open_console;
use marionnet_core::control::Server;
use marionnet_core::doctor::which;
use marionnet_core::inventory::Inventory;
use marionnet_core::project::State;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
fn what_is_not_installed_is_said_and_nobody_waits_for_it() {
    let dir = std::env::temp_dir().join(format!("mrn-missing-{}", std::process::id()));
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
    if which("env").is_some() {
        eprintln!("skipped: /usr/sbin is /usr/bin here, and nothing in it can be hidden");
        return;
    }
    std::env::set_var("DISPLAY", ":0");
    std::env::set_var("MARIONNET_TMPDIR", &dir);
    let server = Server::new(State::new(Arc::new(Inventory::default()))).unwrap();
    let ok = |line: &str| {
        let (r, _) = server.dispatch(line);
        assert!(r.is_ok(), "{line}: {}", r.to_value());
    };
    let notes = || server.lock().notes.list.clone();
    ok(&format!("new {}", dir.join("t.mar").display()));

    // xterm: the terminal of a switch ends as soon as it begins, and the switch does not
    ok("add switch s1");
    ok("set s1 show_vde_terminal true");
    ok("start s1");
    ok("wait s1 --state=on --timeout=20");
    std::thread::sleep(Duration::from_millis(500));
    ok("wait s1 --state=on --timeout=1");
    let titles: Vec<String> = notes().into_iter().map(|n| n.title).collect();
    assert_eq!(titles, ["The terminals of switches and routers"]);
    // the double click on it
    let why = "the terminal of s1 does not open: xterm is not installed on this computer";
    assert_eq!(open_console(&server, "s1"), Err(why.to_string()));

    // wirefilter: no port of a switch is taken, and nobody waits for that
    std::fs::remove_file(bin.join("wirefilter")).unwrap();
    ok("add switch s2");
    ok("set s2 show_vde_terminal true");
    let asked = Instant::now();
    ok("start s2");
    let why = "The reason: wirefilter is not installed on this computer; ";
    while !notes().iter().any(|n| n.body.contains(why)) {
        std::thread::sleep(Duration::from_millis(20));
        assert!(asked.elapsed() < Duration::from_secs(25), "{:?}", notes());
    }
    ok("wait s2 --state=off --timeout=20");
    ok("close --no-save");
    let _ = std::fs::remove_dir_all(&dir);
}
