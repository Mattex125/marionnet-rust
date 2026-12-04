// The live simulation on the canvas, with real guests: two machines and a switch wired on
// the canvas, started; the LEDs turn green from the core's events alone, a ping goes
// through (and the cables flash), a defect turns an LED amber, a stop turns them red.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Own `main` (`harness = false`). Opt-in, as the nightly suite: `MRN_LIVE_TESTS=1`, root
//! (taps), the guest images (i386, as L3 on hosts with AMX), a display. The test binary is
//! its own UML console port helper, as `marionnet` is.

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
    if unsafe { libc::geteuid() } != 0
        || (std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none())
    {
        eprintln!("live: skipped (needs root and a display)");
        return;
    }
    let images = std::env::var("MRN_IMAGES")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/opt/oracle/images/share/marionnet"));
    if !images.join("kernels").is_dir() {
        eprintln!("live: skipped (no guest images)");
        return;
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
            let r = scenario(ui.clone(), d).await;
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
