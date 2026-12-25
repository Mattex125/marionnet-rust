// The live simulation on the canvas, with real guests: two machines and a switch wired on
// the canvas, started; the LEDs turn green from the core's events alone, a ping goes
// through (and the cables flash), a defect turns an LED amber, a stop turns them red.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Own `main` (`harness = false`). Opt-in: `MRN_LIVE_TESTS=1`, and then it needs root (taps),
//! the guest images (i386, as L3 on hosts with AMX) and a display (`ci/window-live.sh`, in the
//! complete runs). The test binary is its own UML console port helper, as `marionnet` is.

use adw::prelude::*;
use gtk::glib;
use marionnet_core::control::Server;
use marionnet_core::inventory::Inventory;
use marionnet_core::model::DevState;
use marionnet_core::project::State;
use marionnet_gui::canvas::model::Led;
use marionnet_gui::link::CoreLink;
use marionnet_gui::ui::Ui;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

type R = Result<(), String>;

const DISTRIB: &str = "debian-wheezy-08367";

async fn until(what: &str, secs: u64, cond: impl Fn() -> bool) -> R {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(secs) {
        if cond() {
            return Ok(());
        }
        glib::timeout_future(Duration::from_millis(50)).await;
    }
    Err(format!("timed out waiting for: {what}"))
}

fn act(ui: &Ui, action: &str, p: Option<&str>) {
    let v = p.map(|p| p.to_variant());
    WidgetExt::activate_action(&ui.window, action, v.as_ref())
        .unwrap_or_else(|e| panic!("{action}: {e}"));
}

async fn ok(ui: &Ui, line: &str) -> Result<serde_json::Value, String> {
    let r = ui.link.request(line.to_string()).await;
    if r["ok"] == true {
        Ok(r)
    } else {
        Err(format!("{line}: {r}"))
    }
}

fn leds(ui: &Ui) -> Vec<(String, Led, Led)> {
    let m = ui.canvas.model();
    m.cables
        .iter()
        .map(|c| {
            let (a, b) = m.leds(c);
            (c.name.clone(), a, b)
        })
        .collect()
}

/// The "IPv4 forwarding" preset makes a machine with two cards a router between two subnets.
async fn forwarding_preset(ui: Rc<Ui>, dir: PathBuf) -> R {
    ui.set_answer(Some("discard"));
    act(
        &ui,
        "win.new-at",
        Some(&dir.join("router.mar").display().to_string()),
    );
    until("the project", 10, || {
        ui.project().active && ui.canvas.model().nodes.is_empty()
    })
    .await?;
    for l in [
        "add machine m1",
        "add machine r --ports=2",
        "add machine m2",
        "add switch S1",
        "add switch S2",
        "connect c1 m1:eth0 S1:port1",
        "connect c2 r:eth0 S1:port2",
        "connect c3 r:eth1 S2:port1",
        "connect c4 m2:eth0 S2:port2",
        "ifconfig-set m1 eth0 ipv4-address 10.0.1.1/24",
        "ifconfig-set m1 eth0 ipv4-gateway 10.0.1.254",
        "ifconfig-set r eth0 ipv4-address 10.0.1.254/24",
        "ifconfig-set r eth1 ipv4-address 10.0.2.254/24",
        "ifconfig-set m2 eth0 ipv4-address 10.0.2.1/24",
        "ifconfig-set m2 eth0 ipv4-gateway 10.0.2.254",
    ] {
        ok(&ui, l).await?;
    }
    for m in ["m1", "r", "m2"] {
        ok(&ui, &format!("set {m} distrib {DISTRIB}")).await?;
    }
    until("on the canvas", 10, || ui.canvas.model().nodes.len() == 5).await?;
    ui.canvas.select(&["r"]);
    until("r inspected", 10, || ui.inspector_ready("r")).await?;
    ui.inspector_insert_snippet("rc_config", "ipv4-forwarding")
        .await;
    ui.canvas.select(&["m1"]);
    until("m1 inspected", 10, || ui.inspector_ready("m1")).await?;
    ui.canvas.select(&["r"]);
    until("r inspected again", 10, || ui.inspector_ready("r")).await?;
    ui.inspector_insert_snippet("rc_config", "ready-marker")
        .await;
    let rc = ok(&ui, "rc-get r").await?;
    if rc["enabled"] != true
        || !rc["content"]
            .as_str()
            .unwrap_or("")
            .contains("ip_forward=1")
    {
        return Err(format!("r's startup script: {rc}"));
    }
    act(&ui, "win.start-all", None);
    // r says it is ready (its script ends with the marker); the others answer exec
    ok(&ui, "wait r --ready --timeout=300").await?;
    for g in ["m1", "m2"] {
        let t0 = Instant::now();
        loop {
            let r = ui.link.request(format!("exec {g} true --timeout=10")).await;
            if r["ok"] == true && r["status"] == 0 {
                break;
            }
            if t0.elapsed() > Duration::from_secs(300) {
                return Err(format!("{g} never answered: {r}"));
            }
            glib::timeout_future(Duration::from_secs(2)).await;
        }
    }
    let f = ok(&ui, "exec r cat /proc/sys/net/ipv4/ip_forward --timeout=30").await?;
    if f["output"].as_str().map(str::trim) != Some("1") {
        return Err(format!("forwarding is off on r: {f}"));
    }
    let p = ok(&ui, "exec m1 ping -c 3 -W 2 10.0.2.1 --timeout=60").await?;
    if p["status"] != 0 {
        return Err(format!("no route from m1 to m2 through r: {p}"));
    }
    eprintln!("live: the IPv4 forwarding preset routes between two subnets");
    ok(&ui, "poweroff-all").await?;
    until("everything off", 180, || {
        ui.canvas
            .model()
            .nodes
            .iter()
            .all(|n| n.state != DevState::On)
    })
    .await
}

async fn scenario(ui: Rc<Ui>, dir: PathBuf) -> R {
    act(
        &ui,
        "win.new-at",
        Some(&dir.join("live.mar").display().to_string()),
    );
    until("the project", 10, || ui.project().active).await?;
    for (kind, x) in [("machine", 0.0), ("switch", 200.0), ("machine", 400.0)] {
        let n = ui.canvas.model().nodes.len();
        act(&ui, "win.add-node-at", Some(&format!("{kind} {x} 0")));
        until("added", 10, || ui.canvas.model().nodes.len() == n + 1).await?;
    }
    // m1, S1, m2: as the oracle names them
    for m in ["m1", "m2"] {
        ok(&ui, &format!("set {m} distrib {DISTRIB}")).await?;
    }
    act(&ui, "win.connect-at", Some("m1 S1"));
    act(&ui, "win.connect-at", Some("m2 S1"));
    until("two cables", 10, || ui.canvas.model().cables.len() == 2)
        .await
        .map_err(|e| format!("{e} (toasts: {:?})", ui.toasts_shown()))?;
    ok(&ui, "ifconfig-set m1 eth0 ipv4-address 10.0.0.1/24").await?;
    ok(&ui, "ifconfig-set m2 eth0 ipv4-address 10.0.0.2/24").await?;
    if leds(&ui)
        .iter()
        .any(|(_, a, b)| *a != Led::Dark || *b != Led::Dark)
    {
        return Err(format!("LEDs lit before any start: {:?}", leds(&ui)));
    }

    // start all: the LEDs turn green with no request but the start
    act(&ui, "win.start-all", None);
    until("start-all sent", 5, || ui.link.requests_sent() > 0).await?;
    glib::timeout_future(Duration::from_millis(300)).await;
    let sent = ui.link.requests_sent();
    until("every LED green", 240, || {
        leds(&ui)
            .iter()
            .all(|(_, a, b)| *a == Led::Green && *b == Led::Green)
    })
    .await
    .map_err(|e| format!("{e}: {:?}", leds(&ui)))?;
    if ui.link.requests_sent() != sent {
        return Err(format!(
            "{} request(s) were sent while waiting for the LEDs",
            ui.link.requests_sent() - sent
        ));
    }
    eprintln!("live: LEDs green from the events alone");

    // the guests answer; a ping goes through, and the cables flash
    let t0 = Instant::now();
    loop {
        let r = ui.link.request("exec m2 true --timeout=10").await;
        if r["ok"] == true && r["status"] == 0 {
            break;
        }
        if t0.elapsed() > Duration::from_secs(300) {
            return Err(format!("m2 never answered: {r}"));
        }
        glib::timeout_future(Duration::from_secs(2)).await;
    }
    let flashed = Rc::new(Cell::new(false));
    let f2 = flashed.clone();
    let u2 = ui.clone();
    let watch = glib::timeout_add_local(Duration::from_millis(20), move || {
        if !u2.canvas.model().flashing.is_empty() {
            f2.set(true);
        }
        glib::ControlFlow::Continue
    });
    let r = ok(&ui, "exec m1 ping -c 3 -W 2 10.0.0.2 --timeout=60").await?;
    watch.remove();
    if r["status"] != 0 {
        return Err(format!("ping failed: {r}"));
    }
    if !flashed.get() {
        return Err("no cable flashed while the ping went through".into());
    }
    eprintln!("live: ping through, cables flashing");

    // a terminal: a hub has none, a switch's opens
    if marionnet_core::api::open_console(ui.link.server(), "S1").is_err() {
        return Err("the switch's terminal did not open".into());
    }

    // a defect: amber at its port
    ok(&ui, "defects-set m1 eth0 outward loss 20 --no-restart").await?;
    until("an amber LED at m1", 30, || {
        let m = ui.canvas.model();
        m.cables.iter().any(|c| {
            let (a, b) = m.leds(c);
            (c.left.0 == "m1" && a == Led::Amber) || (c.right.0 == "m1" && b == Led::Amber)
        })
    })
    .await
    .map_err(|e| format!("{e}: {:?}", leds(&ui)))?;
    eprintln!("live: a defect shows amber");

    // an address changed on the running m1, with "Restart Now": the new one answers
    ui.canvas.select(&["m1"]);
    until("m1 inspected", 10, || ui.inspector_ready("m1")).await?;
    ui.set_answer(Some("restart"));
    ui.inspector_edit("ifconfig:eth0:ipv4-address", "10.0.0.9/24")
        .await;
    ui.set_answer(None);
    let t0 = Instant::now();
    loop {
        let r = ui
            .link
            .request("exec m2 ping -c 1 -W 2 10.0.0.9 --timeout=20");
        let r = r.await;
        if r["ok"] == true && r["status"] == 0 {
            break;
        }
        if t0.elapsed() > Duration::from_secs(300) {
            return Err(format!("the new address of m1 never answered: {r}"));
        }
        glib::timeout_future(Duration::from_secs(2)).await;
    }
    eprintln!("live: restarted with another address");

    // stop all: red
    ui.set_answer(Some("ok"));
    act(&ui, "win.stop-all", None);
    until("every LED red", 240, || {
        leds(&ui)
            .iter()
            .all(|(_, a, b)| *a == Led::Red && *b == Led::Red)
    })
    .await
    .map_err(|e| format!("{e}: {:?}", leds(&ui)))?;
    until("everything stopped", 120, || {
        ui.canvas
            .model()
            .nodes
            .iter()
            .all(|n| n.state != DevState::On)
    })
    .await?;
    eprintln!("live: stopped, LEDs red");

    // the snapshots' menu: start m1 in its most recent state
    let cow = ui
        .link
        .read_state(|st| st.net.history_most_recent("m1").map(|r| r.str("File name")))
        .await
        .flatten()
        .ok_or("m1 has no state")?;
    act(&ui, "win.history-action", Some(&format!("start {cow}")));
    until("m1 started in its state", 240, || {
        ui.canvas
            .model()
            .node("m1")
            .is_some_and(|n| n.state == DevState::On)
    })
    .await
    .map_err(|e| format!("{e} (toasts {:?})", ui.toasts_shown().last()))?;
    ok(&ui, "poweroff m1").await?;
    until("m1 off", 120, || {
        ui.canvas
            .model()
            .node("m1")
            .is_some_and(|n| n.state != DevState::On)
    })
    .await?;
    eprintln!("live: started in a state from the snapshots' menu");
    Ok(())
}

fn main() {
    // the guests' consoles call this very program as their port helper
    marionnet_core::port_helper::dispatch();
    if std::env::var("MRN_LIVE_TESTS").as_deref() != Ok("1") {
        eprintln!("live: skipped (MRN_LIVE_TESTS=1 runs it: real guests, root, taps)");
        return;
    }
    // (who asks for it wants it played: what is missing is a failure)
    let missing = |what: &str| {
        eprintln!("live: FAILED: {what}");
        std::process::exit(1)
    };
    let display = |v| std::env::var_os(v).is_some();
    if unsafe { libc::geteuid() } != 0 || !(display("DISPLAY") || display("WAYLAND_DISPLAY")) {
        missing("it needs root and a display")
    }
    let images = std::env::var("MRN_IMAGES")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/opt/oracle/images/share/marionnet"));
    if !images.join("kernels").is_dir() {
        missing("no guest images")
    }
    std::env::set_var("MARIONNET_KERNELS_PATH", images.join("kernels"));
    std::env::set_var("MARIONNET_FILESYSTEMS_PATH", images.join("filesystems"));
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "cairo");
    }
    let dir = std::env::temp_dir().join(format!("mrn-gui-live-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("MARIONNET_TMPDIR", &dir);
    let server = Arc::new(Server::new(State::new(Arc::new(Inventory::discover()))).unwrap());
    let outcome: Rc<RefCell<Option<R>>> = Rc::default();
    let out = outcome.clone();
    let d = dir.clone();
    let app = marionnet_gui::app::application(CoreLink::new(server), None, move |ui| {
        let (out, d) = (out.clone(), d.clone());
        glib::spawn_future_local(async move {
            let mut r = scenario(ui.clone(), d.clone()).await;
            if r.is_ok() {
                r = forwarding_preset(ui.clone(), d).await;
            }
            *out.borrow_mut() = Some(r);
            ui.set_answer(Some("discard"));
            if let Some(app) = ui.window.application() {
                app.activate_action("quit", None);
            }
        });
    });
    glib::timeout_add_seconds_local_once(900, || {
        eprintln!("live: the application did not end");
        std::process::exit(1);
    });
    let code = app.run_with_args(&["live"]);
    let _ = std::fs::remove_dir_all(&dir);
    let outcome = outcome.borrow().clone();
    match outcome {
        Some(Ok(())) if i32::from(code) == 0 => eprintln!("live: ok"),
        Some(Err(e)) => {
            eprintln!("live: FAILED: {e}");
            std::process::exit(1);
        }
        other => {
            eprintln!("live: FAILED: outcome {other:?}, exit code {code:?}");
            std::process::exit(1);
        }
    }
}
