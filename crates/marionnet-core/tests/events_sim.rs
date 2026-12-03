// The events a running simulation publishes (needs vde_switch; skipped without it).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use marionnet_core::control::Server;
use marionnet_core::events::Event;
use marionnet_core::inventory::Inventory;
use marionnet_core::model::DevState;
use marionnet_core::project::State;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn have(program: &str) -> bool {
    std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {program} >/dev/null"))
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Wait (bounded) for an event matching `p`, keeping what came before.
fn wait_for(
    rx: &async_channel::Receiver<Event>,
    seen: &mut Vec<Event>,
    p: impl Fn(&Event) -> bool,
) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(20) {
        while let Ok(e) = rx.try_recv() {
            let hit = p(&e);
            seen.push(e);
            if hit {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn node_state(name: &'static str, state: DevState) -> impl Fn(&Event) -> bool {
    move |e| matches!(e, Event::NodeState { name: n, state: s } if n == name && *s == state)
}

#[test]
fn a_switch_publishes_its_life_cycle_and_its_death() {
    if !have("vde_switch") || !have("setpriv") {
        eprintln!("skipped: vde_switch or setpriv not installed");
        return;
    }
    let dir = std::env::temp_dir().join(format!("mrn-events-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("MARIONNET_TMPDIR", &dir);
    let server = Server::new(State::new(Arc::new(Inventory::default()))).unwrap();
    let rx = server.subscribe();
    let mut seen = vec![];
    let ok = |line: &str| {
        let (r, _) = server.dispatch(line);
        assert!(r.is_ok(), "{line}: {}", r.to_value());
    };
    ok(&format!("new {}", dir.join("ev.mar").display()));
    ok("add switch s1");
    assert!(wait_for(
        &rx,
        &mut seen,
        node_state("s1", DevState::NoDevice)
    ));
    assert!(seen
        .iter()
        .any(|e| matches!(e, Event::ProjectChanged { active: true, .. })));

    ok("start s1");
    assert!(wait_for(&rx, &mut seen, node_state("s1", DevState::On)));
    ok("suspend s1");
    assert!(wait_for(
        &rx,
        &mut seen,
        node_state("s1", DevState::Sleeping)
    ));
    ok("resume s1");
    assert!(wait_for(&rx, &mut seen, node_state("s1", DevState::On)));

    // an unexpected death: the switch is stopped, and a notification says why
    let pid = {
        let g = server.lock();
        g.sim
            .as_ref()
            .and_then(|s| s.nodes.get("s1"))
            .and_then(|d| d.main.as_ref())
            .map(|p| p.pid)
            .expect("the switch runs")
    };
    unsafe {
        libc::kill(pid as i32, libc::SIGKILL);
    }
    assert!(wait_for(&rx, &mut seen, |e| matches!(
        e,
        Event::Notification(n) if n.title == "A process died unexpectedly"
    )));
    assert!(seen.iter().rev().any(|e| matches!(
        e,
        Event::NodeState { name, state } if name == "s1" && *state != DevState::On
    )));

    ok("del s1");
    assert!(wait_for(&rx, &mut seen, |e| matches!(
        e,
        Event::NodeRemoved { name } if name == "s1"
    )));
    ok("close --no-save");
    assert!(wait_for(&rx, &mut seen, |e| matches!(
        e,
        Event::ProjectChanged { active: false, .. }
    )));
    let _ = std::fs::remove_dir_all(&dir);
}
