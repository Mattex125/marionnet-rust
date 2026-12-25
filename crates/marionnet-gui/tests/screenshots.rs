// The README's pictures: a small lab built, started and used in the real window, with real
// guests, photographed at each step.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Own `main` (`harness = false`). Opt-in: `MRN_SCREENSHOTS=<directory>` (the PNGs land
//! there), root (taps), the guest images, an X display (`xvfb-run -s "-screen 0 1920x1080x24"`),
//! ImageMagick's `import` and `xdotool`. The guests' xterm consoles are placed to the right of the
//! window (`MARIONNET_TERMINAL`, a wrapper giving each a geometry), so that they never cover
//! it; `console.png` is the first of them. Without the variable it is skipped, so
//! `cargo test` never runs it.

use adw::prelude::*;
use gtk::glib;
use marionnet_core::control::Server;
use marionnet_core::inventory::Inventory;
use marionnet_core::model::DevState;
use marionnet_core::project::State;
use marionnet_gui::link::CoreLink;
use marionnet_gui::ui::Ui;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

type R = Result<(), String>;

/// Debian wheezy on the i386 kernel: it boots on every x86 host (L3-18).
const DISTRIB: &str = "debian-wheezy-08367";

async fn until(what: &str, secs: u64, cond: impl Fn() -> bool) -> R {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(secs) {
        if cond() {
            return Ok(());
        }
        glib::timeout_future(Duration::from_millis(100)).await;
    }
    Err(format!("timed out waiting for: {what}"))
}

async fn ok(ui: &Ui, line: &str) -> Result<serde_json::Value, String> {
    let r = ui.link.request(line.to_string()).await;
    if r["ok"] == true {
        Ok(r)
    } else {
        Err(format!("{line}: {r}"))
    }
}

async fn settle(ms: u64) {
    glib::timeout_future(Duration::from_millis(ms)).await;
}

/// The window, as the screen shows it, in `<dir>/<name>.png`.
async fn shot(ui: &Ui, dir: &Path, name: &str) -> R {
    settle(700).await;
    let (w, h) = (ui.window.width(), ui.window.height());
    let out = dir.join(format!("{name}.png"));
    let st = std::process::Command::new("import")
        .args([
            "-window",
            "root",
            "-crop",
            &format!("{w}x{h}+0+0"),
            "+repage",
        ])
        .arg(&out)
        .status()
        .map_err(|e| format!("import: {e}"))?;
    if !st.success() {
        return Err(format!("import failed for {name}"));
    }
    eprintln!("screenshots: {}", out.display());
    Ok(())
}

/// A region of the screen (the first console).
fn grab(dir: &Path, name: &str, geometry: &str) -> R {
    let out = dir.join(format!("{name}.png"));
    let st = std::process::Command::new("import")
        .args(["-window", "root", "-crop", geometry, "+repage"])
        .arg(&out)
        .status()
        .map_err(|e| format!("import: {e}"))?;
    st.success()
        .then_some(())
        .ok_or_else(|| format!("import failed for {name}"))
}

async fn scenario(ui: Rc<Ui>, work: PathBuf, dir: PathBuf) -> R {
    let act = |a: &str, p: Option<&str>| {
        let v = p.map(|p| p.to_variant());
        WidgetExt::activate_action(&ui.window, a, v.as_ref())
            .unwrap_or_else(|e| panic!("{a}: {e}"));
    };
    // the pointer out of the window, where it would have a tooltip shown
    let away = std::process::Command::new("xdotool")
        .args(["mousemove", "1900", "1060"])
        .status()
        .map_err(|e| format!("xdotool: {e}"))?;
    if !away.success() {
        return Err("xdotool could not move the pointer".into());
    }
    // a path as a student would have it, in the status bar
    let course = work.join("networks");
    std::fs::create_dir_all(&course).map_err(|e| e.to_string())?;
    act(
        "win.new-at",
        Some(&course.join("lab1.mar").display().to_string()),
    );
    until("the project", 10, || ui.project().active).await?;
    // two LANs and a router between them, and the way out to the world
    for l in [
        "add machine pc1",
        "add machine pc2",
        "add machine server",
        "add switch S1",
        "add switch S2",
        "add router R1",
        "add world_gateway G1",
        "connect c1 pc1:eth0 S1:port1",
        "connect c2 pc2:eth0 S1:port2",
        "connect c3 S1:port3 R1:port0",
        "connect c4 R1:port1 S2:port1",
        "connect c5 server:eth0 S2:port2",
        "connect c6 R1:port2 G1:port1",
        "ifconfig-set pc1 eth0 ipv4-address 10.0.1.1/24",
        "ifconfig-set pc1 eth0 ipv4-gateway 10.0.1.254",
        "ifconfig-set pc2 eth0 ipv4-address 10.0.1.2/24",
        "ifconfig-set pc2 eth0 ipv4-gateway 10.0.1.254",
        "ifconfig-set server eth0 ipv4-address 10.0.2.10/24",
        "ifconfig-set server eth0 ipv4-gateway 10.0.2.254",
        "ifconfig-set R1 port0 ipv4-address 10.0.1.254/24",
        "ifconfig-set R1 port1 ipv4-address 10.0.2.254/24",
        "set pc1 label Alice",
        "set server label web",
    ] {
        ok(&ui, l).await?;
    }
    for m in ["pc1", "pc2", "server"] {
        ok(&ui, &format!("set {m} distrib {DISTRIB}")).await?;
    }
    until("on the canvas", 10, || ui.canvas.model().nodes.len() == 7).await?;
    ui.arrange("LR".into(), 0.9, false).await;
    act("win.show-addresses", None);
    // (its request goes out at the main loop's next turn, and is a change to save too)
    settle(200).await;
    ok(&ui, "save").await?;
    until("saved", 10, || ui.project().saved).await?;
    shot(&ui, &dir, "1-design").await?;

    // run it
    act("win.start-all", None);
    until("everything on", 300, || {
        ui.canvas
            .model()
            .nodes
            .iter()
            .all(|n| n.state == DevState::On)
    })
    .await?;
    for g in ["pc1", "server"] {
        let t0 = Instant::now();
        loop {
            let r = ui.link.request(format!("exec {g} true --timeout=10")).await;
            if r["ok"] == true && r["status"] == 0 {
                break;
            }
            if t0.elapsed() > Duration::from_secs(300) {
                return Err(format!("{g} never answered: {r}"));
            }
            settle(2000).await;
        }
    }
    // traffic: the cables flash while pc1 pings the server through R1
    let link = ui.link.clone();
    glib::spawn_future_local(async move {
        let _ = link
            .request("exec pc1 ping -c 40 -i 0.2 10.0.2.10 --timeout=30".to_string())
            .await;
    });
    settle(2500).await;
    shot(&ui, &dir, "2-running").await?;
    grab(&dir, "console", "720x420+1240+0")?;

    // a defect on the cable to the server: its LEDs turn amber
    ok(&ui, "defects-set c5 rightward loss 30").await?;
    ok(&ui, "defects-set server eth0 inward loss 30 --no-restart").await?;
    ok(
        &ui,
        "defects-set server eth0 outward minimum-delay-ms 40 --no-restart",
    )
    .await?;
    ok(
        &ui,
        "defects-set server eth0 outward maximum-delay-ms 60 --no-restart",
    )
    .await?;
    ui.canvas.select(&["server"]);
    until("the server inspected", 10, || ui.inspector_ready("server")).await?;
    shot(&ui, &dir, "3-inspector").await?;

    ui.canvas.select(&[]);
    ui.show_view("interfaces");
    shot(&ui, &dir, "4-interfaces").await?;
    ui.tables.select_filter("server");
    ui.refresh_tables();
    ui.show_view("defects");
    shot(&ui, &dir, "5-defects").await?;
    ui.tables.select_filter("");
    ui.refresh_tables();

    ui.show_view("topology");
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
    settle(800).await;
    shot(&ui, &dir, "6-dark").await?;
    // a terminal opened now takes the dark colours: the switch's console
    ui.open_console("S1").await;
    settle(2000).await;
    let st = std::process::Command::new("import")
        .args(["-window", "S1 terminal"])
        .arg(dir.join("console-dark.png"))
        .status()
        .map_err(|e| format!("import: {e}"))?;
    if !st.success() {
        return Err("no screenshot of the switch's terminal".into());
    }
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::Default);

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

fn main() {
    marionnet_core::port_helper::dispatch();
    let Some(dir) = std::env::var_os("MRN_SCREENSHOTS").map(PathBuf::from) else {
        eprintln!("screenshots: skipped (MRN_SCREENSHOTS=<directory> takes them)");
        return;
    };
    if unsafe { libc::geteuid() } != 0 || std::env::var_os("DISPLAY").is_none() {
        eprintln!("screenshots: skipped (needs root and an X display)");
        return;
    }
    let images = std::env::var("MRN_IMAGES")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/opt/oracle/images/share/marionnet"));
    std::env::set_var("MARIONNET_KERNELS_PATH", images.join("kernels"));
    std::env::set_var("MARIONNET_FILESYSTEMS_PATH", images.join("filesystems"));
    std::env::set_var("GDK_BACKEND", "x11");
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "cairo");
    }
    std::fs::create_dir_all(&dir).unwrap();
    let work = std::env::temp_dir().join(format!("mrn-gui-shots-{}", std::process::id()));
    std::fs::create_dir_all(&work).unwrap();
    std::env::set_var("MARIONNET_TMPDIR", &work);
    // the consoles, one under the other, to the right of the window
    let wrapper = work.join("xterm-right");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/bash\nn=$(ls {d}/.xterm-* 2>/dev/null | wc -l); touch {d}/.xterm-$$\n\
             exec xterm -geometry 90x24+1240+$((n * 460)) -fa Monospace -fs 10 \"$@\"\n",
            d = work.display()
        ),
    )
    .unwrap();
    std::process::Command::new("chmod")
        .arg("+x")
        .arg(&wrapper)
        .status()
        .unwrap();
    std::env::set_var("MARIONNET_TERMINAL", format!("{},-T,-e", wrapper.display()));

    let server = Arc::new(Server::new(State::new(Arc::new(Inventory::discover()))).unwrap());
    let outcome: Rc<RefCell<Option<R>>> = Rc::default();
    let out = outcome.clone();
    let (w, d) = (work.clone(), dir.clone());
    let app = marionnet_gui::app::application(CoreLink::new(server), None, move |ui| {
        let (out, w, d) = (out.clone(), w.clone(), d.clone());
        glib::spawn_future_local(async move {
            let r = scenario(ui.clone(), w, d).await;
            *out.borrow_mut() = Some(r);
            ui.set_answer(Some("discard"));
            if let Some(app) = ui.window.application() {
                app.activate_action("quit", None);
            }
        });
    });
    glib::timeout_add_seconds_local_once(900, || {
        eprintln!("screenshots: the application did not end");
        std::process::exit(1);
    });
    let code = app.run_with_args(&["screenshots"]);
    let _ = std::fs::remove_dir_all(&work);
    let outcome = outcome.borrow().clone();
    match outcome {
        Some(Ok(())) if i32::from(code) == 0 => eprintln!("screenshots: ok"),
        other => {
            eprintln!("screenshots: FAILED: {other:?}");
            std::process::exit(1);
        }
    }
}
