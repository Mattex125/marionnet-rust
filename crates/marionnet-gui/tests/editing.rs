// Editing on the canvas: the L1-05 network built with the canvas's own gestures (add,
// rename, cable tool) equals the one built with verbs, and the oracle reads it; the cable tool
// never builds an incorrect cable, whatever the kinds; delete takes the cables along.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Own `main` (`harness = false`, GTK on one thread); skipped without a display. The oracle
//! part runs when the oracle is installed and the test runs as root (as `mrn-suite`), else it
//! is reported as skipped.

use adw::prelude::*;
use gtk::{gdk, glib};
use marionnet_core::control::Server;
use marionnet_core::inventory::Inventory;
use marionnet_core::project::State;
use marionnet_gui::link::CoreLink;
use marionnet_gui::ui::Ui;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

type R = Result<(), String>;

const SCRIPT: &str = include_str!("../../oracle-harness/fixtures/all-kinds.mrn");

async fn until(what: &str, cond: impl Fn() -> bool) -> R {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(15) {
        if cond() {
            return Ok(());
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    Err(format!("timed out waiting for: {what}"))
}

fn act(ui: &Ui, action: &str, p: &str) {
    WidgetExt::activate_action(&ui.window, action, Some(&p.to_variant()))
        .unwrap_or_else(|e| panic!("{action}: {e}"));
}

async fn ok(ui: &Ui, line: &str) -> Result<Value, String> {
    let r = ui.link.request(line.to_string()).await;
    if r["ok"] == true {
        Ok(r)
    } else {
        Err(format!("{line}: {r}"))
    }
}

fn names(ui: &Ui) -> Vec<String> {
    let m = ui.canvas.model();
    m.nodes
        .iter()
        .map(|n| n.name.clone())
        .chain(m.cables.iter().map(|c| c.name.clone()))
        .collect()
}

/// Add with the canvas (the oracle's name suggestion), then rename to `name` if needed.
async fn add(ui: &Ui, kind: &str, name: &str, at: (f64, f64)) -> R {
    let before = names(ui);
    act(ui, "win.add-node-at", &format!("{kind} {} {}", at.0, at.1));
    until(&format!("a new {kind}"), || {
        names(ui).len() == before.len() + 1
    })
    .await
    .map_err(|e| format!("{e} (last toast: {:?})", ui.toasts_shown().last()))?;
    let new = names(ui)
        .into_iter()
        .find(|n| !before.contains(n))
        .ok_or("no new component")?;
    let pos = ui.canvas.model().node(&new).map(|n| n.pos);
    if pos != Some((at.0, at.1)) {
        return Err(format!(
            "{new} is at {pos:?}, not where it was dropped ({at:?})"
        ));
    }
    rename(ui, &new, name).await
}

async fn rename(ui: &Ui, old: &str, new: &str) -> R {
    if old != new {
        act(ui, "win.rename-at", &format!("{old} {new}"));
        until(&format!("{old} renamed {new}"), || {
            let n = names(ui);
            n.iter().any(|x| x == new) && !n.iter().any(|x| x == old)
        })
        .await
        .map_err(|e| format!("{e} (last toast: {:?})", ui.toasts_shown().last()))?;
    }
    Ok(())
}

/// A cable with the cable tool (ports given, kind chosen by the tool), renamed to `name`.
async fn connect(ui: &Ui, a: &str, b: &str, name: &str) -> R {
    let before = names(ui);
    act(ui, "win.connect-at", &format!("{a} {b}"));
    until(&format!("a cable {a} {b}"), || {
        names(ui).len() == before.len() + 1
    })
    .await?;
    let new = names(ui)
        .into_iter()
        .find(|n| !before.contains(n))
        .ok_or("no new cable")?;
    rename(ui, &new, name).await
}

/// Names a writer draws at random, or from the session's id counter, masked (as the
/// harness's `archive_semantics` does): the rc files and the MAC addresses.
fn mask(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, x) in m.iter_mut() {
                if (k.ends_with("_file") || k == "MAC address") && x.is_string() {
                    *x = json!("<random>");
                } else {
                    mask(x);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(mask),
        _ => {}
    }
}

/// What the control channel says of the open project: every component and cable (`get`),
/// the interfaces and the defects.
async fn snapshot(ui: &Ui) -> Result<Value, String> {
    let ls = ok(ui, "ls").await?;
    let mut nodes: Vec<String> = ls["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| n["name"].as_str().map(String::from))
        .collect();
    nodes.sort();
    let mut all = serde_json::Map::new();
    let cables: Vec<String> = ui
        .canvas
        .model()
        .cables
        .iter()
        .map(|c| c.name.clone())
        .collect();
    for n in nodes.iter().chain(cables.iter()) {
        all.insert(n.clone(), ok(ui, &format!("get {n}")).await?);
    }
    let mut v = json!({
        "components": all,
        "ifconfig": ok(ui, "ifconfig").await?,
        "defects": ok(ui, "defects").await?,
    });
    mask(&mut v);
    Ok(v)
}

async fn open(ui: &Ui, p: &Path) -> R {
    ui.set_answer(Some("discard"));
    act(ui, "win.open-at", &p.display().to_string());
    until("opened", || {
        ui.project().active && ui.project().file.as_deref() == Some(p)
    })
    .await?;
    let n = ok(ui, "ls").await?["count"].as_u64().unwrap_or(0) as usize;
    until("listed", || ui.canvas.model().nodes.len() == n).await
}

async fn canvas_equals_verbs(ui: Rc<Ui>, dir: PathBuf) -> Result<PathBuf, String> {
    // with verbs
    let verbs = dir.join("verbs.mar");
    ok(&ui, &format!("new {}", verbs.display())).await?;
    for line in SCRIPT
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
    {
        ok(&ui, line).await?;
    }
    ok(&ui, "save").await?;

    // with the canvas: the components dropped from the dock, the cables drawn with the tool;
    // what the dialogs of the inspector will set (4.5) set with verbs
    let canvas = dir.join("canvas.mar");
    ui.set_answer(Some("discard"));
    act(&ui, "win.new-at", &canvas.display().to_string());
    until("the new project", || {
        ui.project().file.as_deref() == Some(canvas.as_path()) && ui.canvas.model().nodes.is_empty()
    })
    .await?;
    let mut x = 0.0;
    for line in SCRIPT.lines().filter(|l| l.starts_with("add ")) {
        let w: Vec<&str> = line.split_whitespace().collect();
        let (kind, name) = (w[1], w[2]);
        x += 150.0;
        add(&ui, kind, name, (x, 100.0)).await?;
        for opt in &w[3..] {
            let (k, v) = opt
                .trim_start_matches("--")
                .split_once('=')
                .ok_or("option")?;
            let field = if k == "ports" { "port_no" } else { k };
            ok(&ui, &format!("set {name} {field} {v}")).await?;
        }
    }
    for line in SCRIPT.lines().filter(|l| l.starts_with("connect ")) {
        let w: Vec<&str> = line.split_whitespace().collect();
        connect(&ui, w[2], w[3], w[1]).await?;
        // the tool chose what the script says
        let c = ui
            .canvas
            .model()
            .cables
            .into_iter()
            .find(|c| c.name == w[1])
            .ok_or("no cable")?;
        if c.crossover != line.contains("--crossover") {
            return Err(format!(
                "{}: the cable tool chose crossover={}",
                w[1], c.crossover
            ));
        }
    }
    for line in SCRIPT.lines().filter(|l| l.starts_with("set ")) {
        ok(&ui, line).await?;
    }
    ok(&ui, "save").await?;

    // compared through the channel
    open(&ui, &verbs).await?;
    let want = snapshot(&ui).await?;
    open(&ui, &canvas).await?;
    let got = snapshot(&ui).await?;
    if want != got {
        let (a, b) = (
            serde_json::to_string_pretty(&want).unwrap_or_default(),
            serde_json::to_string_pretty(&got).unwrap_or_default(),
        );
        let first = a
            .lines()
            .zip(b.lines())
            .find(|(x, y)| x != y)
            .map(|(x, y)| format!("verbs: {x}\ncanvas: {y}"))
            .unwrap_or_else(|| "lengths differ".into());
        return Err(format!("the canvas-built network differs:\n{first}"));
    }
    Ok(canvas)
}

/// The oracle opens the canvas-built project and reads the same model.
async fn oracle_reads(ui: Rc<Ui>, canvas: PathBuf) -> R {
    let env = oracle_harness::env::Env::discover();
    if unsafe { libc::geteuid() } != 0 || !env.oracle_bin.exists() {
        eprintln!("editing: the oracle part is skipped (needs the oracle and root, as mrn-suite)");
        return Ok(());
    }
    let mine = snapshot(&ui).await?;
    let names: Vec<String> = mine["components"]
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let got = gio_blocking(move || -> Result<Value, String> {
        use oracle_harness::session::{Backend, LaunchOpts, Session};
        let s = Session::launch(&env, &Backend::Oracle, &LaunchOpts::default())?;
        let p = s.dir.join("work/canvas.mar");
        std::fs::copy(&canvas, &p).map_err(|e| e.to_string())?;
        oracle_harness::session::chown_tree(&p, &env);
        let r = s.ok(&format!("open {} --timeout=60", p.display()))?;
        if r.json["ok"] != true {
            return Err(format!("the oracle refused it: {}", r.raw));
        }
        let mut all = serde_json::Map::new();
        for n in &names {
            all.insert(n.clone(), s.ok(&format!("get {n}"))?.json);
        }
        let mut v = json!({
            "components": all,
            "ifconfig": s.ok("ifconfig")?.json,
            "defects": s.ok("defects")?.json,
        });
        mask(&mut v);
        Ok(v)
    })
    .await?;
    if got != mine {
        return Err(format!(
            "the oracle reads another model:\noracle: {got}\ncore: {mine}"
        ));
    }
    eprintln!("editing: the oracle reads the canvas-built project identically");
    Ok(())
}

async fn gio_blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    gtk::gio::spawn_blocking(f)
        .await
        .unwrap_or_else(|_| panic!("a blocking job panicked"))
}

/// The first entry of the menu that the Menu key opens on what is selected: its label, and what
/// it does.
async fn first_entry(ui: &Ui) -> Result<(String, String, String), String> {
    ui.canvas.keyboard_menu();
    let area = &ui.canvas.area;
    let menu = || menu_of(area);
    until("the menu", || menu().is_some_and(|m| m.is_visible())).await?;
    let pop = menu().ok_or("no menu")?;
    let model = pop.menu_model().ok_or("an empty menu")?;
    let said = |what: &str| {
        let v = model.item_attribute_value(0, what, Some(glib::VariantTy::STRING));
        v.and_then(|v| v.get::<String>()).unwrap_or_default()
    };
    let first = (said("label"), said("action"), said("target"));
    pop.popdown();
    until("the menu closed", || menu().is_none()).await?;
    Ok(first)
}

/// A cable between the two components that `every_pair` left is unplugged and plugged in again
/// from its menu, as the original's window does.
async fn unplugging(ui: Rc<Ui>) -> R {
    connect(&ui, "S", "H", "K").await?;
    for (label, plugged) in [("Disconnect", false), ("Reconnect", true)] {
        ui.canvas.select_cable(Some("K"));
        let (said, action, target) = first_entry(&ui).await?;
        if said != label {
            return Err(format!(
                "the menu of a cable begins with {said:?}, not {label}"
            ));
        }
        act(&ui, &action, &target);
        until(&format!("{label}: the cable"), || {
            ui.canvas.model().cables[0].connected == plugged
        })
        .await?;
    }
    Ok(())
}

/// The pointer was on a menu that has been closed, and the screen says so late: GTK believes it.
/// When the menu goes away the pointer must not be there: before GTK 4.18, the program died as
/// soon as the window had something new to show.
async fn the_pointer_on_a_closed_menu(ui: Rc<Ui>) -> R {
    let area = &ui.canvas.area;
    let pointer = WidgetExt::display(area)
        .default_seat()
        .and_then(|s| s.pointer());
    let Some((Some(_), x, y)) = pointer.map(|p| p.surface_at_position()) else {
        eprintln!("editing: no pointer over the window: a closed menu is not tried");
        return Ok(());
    };
    // the menu of a component, which opens under the pointer
    let (dx, dy) = ui.window.surface_transform();
    let here = gtk::graphene::Point::new((x - dx) as f32, (y - dy) as f32);
    let here = ui.window.compute_point(area, &here).ok_or("no drawing")?;
    let m = ui.canvas.model();
    let n = m.nodes.first().ok_or("no component")?;
    ui.canvas.select(&[n.name.as_str()]);
    let at = m.to_screen(n.pos);
    let (right, down) = (f64::from(here.x()) - at.0, f64::from(here.y()) - at.1);
    ui.canvas.pan_by(right, down - 30.0);
    ui.canvas.keyboard_menu();
    until("the menu", || menu_of(area).is_some_and(|m| m.is_mapped())).await?;
    let menu = menu_of(area).ok_or("no menu")?;
    let over = gtk::EventControllerMotion::new();
    over.set_propagation_phase(gtk::PropagationPhase::Capture);
    let event = Rc::new(RefCell::new(None));
    let e = event.clone();
    over.connect_motion(move |over, _, _| *e.borrow_mut() = over.current_event());
    menu.add_controller(over.clone());
    until("the pointer on the menu", || {
        // (when it is laid out again, a menu asks where the pointer is)
        menu.queue_allocate();
        if let Some(clock) = menu.frame_clock() {
            clock.request_phase(gdk::FrameClockPhase::FLUSH_EVENTS);
        }
        event.borrow().is_some()
    })
    .await?;
    // the menu closes, and the screen says that the pointer is elsewhere; then the event comes
    // again, before the menu goes away
    let came = Rc::new(Cell::new(false));
    let c = came.clone();
    menu.connect_closed(move |menu| {
        WidgetExt::display(menu).sync();
        let c = c.clone();
        over.connect_enter(move |_, _, _| c.set(true));
        let (surface, event) = (menu.surface(), event.take());
        glib::idle_add_local_full(glib::Priority::from(199), move || {
            if let (Some(surface), Some(event)) = (&surface, &event) {
                again(surface, event);
            }
            glib::ControlFlow::Break
        });
    });
    let gone = Rc::new(Cell::new(false));
    let (g, window) = (gone.clone(), ui.window.clone());
    menu.connect_parent_notify(move |menu| {
        if menu.parent().is_none() && !g.replace(true) {
            eprintln!("editing: a closed menu is gone: the window is laid out again");
            window.queue_allocate();
            if let Some(s) = window.surface() {
                s.emit_by_name::<()>("layout", &[&s.width(), &s.height()]);
            }
        }
    });
    menu.popdown();
    until("the menu gone", || gone.get()).await?;
    match came.get() {
        true => Ok(()),
        // (a GTK which is repaired does not listen to it)
        false if gtk::minor_version() >= 18 => Ok(()),
        false => Err("the closed menu did not hear of the pointer".into()),
    }
}

/// What the screen said of a surface, said again.
fn again(surface: &gdk::Surface, event: &gdk::Event) {
    let event: glib::Pointer = event.as_ptr().cast();
    surface.emit_by_name::<bool>("event", &[&event]);
}

/// The menu open over the canvas.
fn menu_of(area: &gtk::DrawingArea) -> Option<gtk::PopoverMenu> {
    let mut c = area.first_child();
    while let Some(w) = c {
        c = w.next_sibling();
        if let Ok(p) = w.downcast::<gtk::PopoverMenu>() {
            return Some(p);
        }
    }
    None
}

/// For every pair of kinds, the cable tool builds a cable the core finds correct.
async fn every_pair(ui: Rc<Ui>, dir: PathBuf) -> R {
    ui.set_answer(Some("discard"));
    act(
        &ui,
        "win.new-at",
        &dir.join("pairs.mar").display().to_string(),
    );
    until("the pairs project", || {
        ui.project().file.as_deref() == Some(dir.join("pairs.mar").as_path())
            && ui.canvas.model().nodes.is_empty()
    })
    .await?;
    let kinds: Vec<&str> = marionnet_core::registry::all()
        .iter()
        .map(|d| d.key)
        .collect();
    let mut checked = 0;
    for (i, a) in kinds.iter().enumerate() {
        for b in &kinds[i..] {
            add(&ui, a, "A", (0.0, 0.0)).await?;
            add(&ui, b, "B", (300.0, 0.0)).await?;
            connect(&ui, "A", "B", "K").await?;
            let c = ui
                .canvas
                .model()
                .cables
                .into_iter()
                .find(|c| c.name == "K")
                .ok_or("no cable")?;
            let want = ui
                .link
                .read_state(|st| marionnet_core::wiring::recommended_crossover(&st.net, "A", "B"))
                .await;
            if !c.correct || Some(c.crossover) != want {
                return Err(format!(
                    "{a}–{b}: crossover={} correct={} (recommended {want:?})",
                    c.crossover, c.correct
                ));
            }
            // a component takes its cables along
            act(&ui, "win.delete-at", "A");
            until("A and K deleted", || {
                let n = names(&ui);
                !n.iter().any(|x| x == "A" || x == "K")
            })
            .await?;
            act(&ui, "win.delete-at", "B");
            until("B deleted", || names(&ui).is_empty()).await?;
            checked += 1;
        }
    }
    eprintln!("editing: {checked} pairs of kinds wired correctly");
    // a selected cable is deleted alone
    add(&ui, "switch", "S", (0.0, 0.0)).await?;
    add(&ui, "hub", "H", (300.0, 0.0)).await?;
    connect(&ui, "S", "H", "K").await?;
    // a name the core refuses: the cable is still there, as it was
    act(&ui, "win.rename-at", "K bad-name");
    glib::timeout_future(Duration::from_millis(500)).await;
    let k = ui.canvas.model().cables.into_iter().find(|c| c.name == "K");
    if k.is_none() {
        return Err(format!(
            "a refused cable rename lost the cable (toast {:?})",
            ui.toasts_shown().last()
        ));
    }
    ui.canvas.select_cable(Some("K"));
    ui.set_answer(Some("ok"));
    WidgetExt::activate_action(&ui.window, "win.delete", None).map_err(|e| e.to_string())?;
    until("only the cable deleted", || {
        let n = names(&ui);
        n.len() == 2 && !n.iter().any(|x| x == "K")
    })
    .await
}

fn main() {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("editing: skipped (no display; run under xvfb-run)");
        return;
    }
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "cairo");
    }
    let images = std::env::var("MRN_IMAGES")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/opt/oracle/images/share/marionnet"));
    if !images.join("filesystems").is_dir() {
        eprintln!("editing: skipped (no images; set MRN_IMAGES, e.g. to the image skeleton)");
        return;
    }
    std::env::set_var("MARIONNET_KERNELS_PATH", images.join("kernels"));
    std::env::set_var("MARIONNET_FILESYSTEMS_PATH", images.join("filesystems"));
    let dir = std::env::temp_dir().join(format!("mrn-gui-editing-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("MARIONNET_TMPDIR", &dir);
    let server = Arc::new(Server::new(State::new(Arc::new(Inventory::discover()))).unwrap());
    let outcome: Rc<RefCell<Option<R>>> = Rc::default();
    let out = outcome.clone();
    let d = dir.clone();
    let app = marionnet_gui::app::application(CoreLink::new(server), None, move |ui| {
        let (out, d) = (out.clone(), d.clone());
        glib::spawn_future_local(async move {
            let r = async {
                let canvas = canvas_equals_verbs(ui.clone(), d.clone()).await?;
                oracle_reads(ui.clone(), canvas).await?;
                every_pair(ui.clone(), d).await?;
                unplugging(ui.clone()).await?;
                the_pointer_on_a_closed_menu(ui.clone()).await
            }
            .await;
            *out.borrow_mut() = Some(r);
            ui.set_answer(Some("discard"));
            if let Some(app) = ui.window.application() {
                app.activate_action("quit", None);
            }
        });
    });
    glib::timeout_add_seconds_local_once(300, || {
        eprintln!("editing: the application did not end");
        std::process::exit(1);
    });
    let code = app.run_with_args(&["editing"]);
    let _ = std::fs::remove_dir_all(&dir);
    let outcome = outcome.borrow().clone();
    match outcome {
        Some(Ok(())) if i32::from(code) == 0 => eprintln!("editing: ok"),
        Some(Err(e)) => {
            eprintln!("editing: FAILED: {e}");
            std::process::exit(1);
        }
        other => {
            eprintln!("editing: FAILED: outcome {other:?}, exit code {code:?}");
            std::process::exit(1);
        }
    }
}
