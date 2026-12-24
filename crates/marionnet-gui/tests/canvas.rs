// The canvas, for real under a display: placement, moves, layout file, arrangement,
// labels, export, view, and a 200-component network that must not block the main loop.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Own `main` (`harness = false`, GTK on one thread); skipped without a display or without
//! Graphviz. `fixtures/all-kinds-oracle.mar` was saved by the oracle (the project of
//! `oracle-harness/fixtures/all-kinds.mrn`, as L1-05 builds it): it has no layout, as every
//! project made by the oracle.

use adw::prelude::*;
use gtk::glib;
use marionnet_core::control::Server;
use marionnet_core::inventory::Inventory;
use marionnet_core::layout::Layout;
use marionnet_core::model::{DevState, Kind};
use marionnet_core::project::State;
use marionnet_gui::canvas::draw::{cable_labels, export_frame, Palette, Says};
use marionnet_gui::canvas::model::{shared_area, Model, VNode, HALF};
use marionnet_gui::link::CoreLink;
use marionnet_gui::scene::SceneCable;
use marionnet_gui::ui::Ui;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

type R = Result<(), String>;

async fn until(what: &str, secs: u64, cond: impl Fn() -> bool) -> R {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(secs) {
        if cond() {
            return Ok(());
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    Err(format!("timed out waiting for: {what}"))
}

/// Wait for a condition on the core's state.
async fn until_core(
    ui: &Ui,
    what: &str,
    f: impl Fn(&State) -> bool + Send + Sync + Clone + 'static,
) -> R {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(10) {
        let f = f.clone();
        if ui.link.read_state(move |st| f(st)).await == Some(true) {
            return Ok(());
        }
        glib::timeout_future(Duration::from_millis(30)).await;
    }
    Err(format!("timed out waiting for the core: {what}"))
}

fn act(ui: &Ui, action: &str, p: Option<&str>) {
    let v = p.map(|p| p.to_variant());
    WidgetExt::activate_action(&ui.window, action, v.as_ref())
        .unwrap_or_else(|e| panic!("{action}: {e}"));
}

fn layout_in(mar: &Path) -> Option<Layout> {
    let out = std::process::Command::new("tar")
        .args(["-xzOf"])
        .arg(mar)
        .args(["--wildcards", "*/netmodel/layout.json"])
        .output()
        .ok()?;
    Layout::parse(&out.stdout)
}

async fn oracle_project(ui: Rc<Ui>, dir: PathBuf) -> R {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/all-kinds-oracle.mar");
    let mar = dir.join("kinds.mar");
    std::fs::copy(&fixture, &mar).map_err(|e| e.to_string())?;
    if layout_in(&mar).is_some() {
        return Err("the fixture has a layout".into());
    }
    act(&ui, "win.open-at", Some(&mar.display().to_string()));
    until("the oracle's project opened", 10, || ui.project().active).await?;
    until("every component placed by Graphviz", 20, || {
        ui.all_placed() && ui.components().len() == 9
    })
    .await?;
    let m = ui.canvas.model();
    for (i, a) in m.nodes.iter().enumerate() {
        for b in &m.nodes[i + 1..] {
            let d = ((a.pos.0 - b.pos.0).powi(2) + (a.pos.1 - b.pos.1).powi(2)).sqrt();
            if d < 2.0 * marionnet_gui::canvas::model::HALF {
                return Err(format!("{} and {} overlap ({d})", a.name, b.name));
            }
        }
    }
    // placing is not a change: no layout, the project stays saved
    until_core(&ui, "no layout after placement", |st| {
        st.net.layout.is_none()
    })
    .await?;
    if !ui.project().saved {
        return Err("placing the components made the project unsaved".into());
    }

    // a move: saved in the core's layout at once, in the file at save
    let s1 = m.node("s1").ok_or("no s1")?.pos;
    ui.canvas.move_nodes(&["s1"], 50.0, -30.0);
    let want = (s1.0 + 50.0, s1.1 - 30.0);
    until_core(&ui, "s1 moved in the core", move |st| {
        st.net
            .layout
            .as_ref()
            .and_then(|l| l.nodes.get("s1").copied())
            == Some(want)
    })
    .await?;
    until("unsaved after a move", 5, || !ui.project().saved).await?;
    act(&ui, "win.save", None);
    until("saved", 10, || ui.project().saved).await?;
    let l = layout_in(&mar).ok_or("no layout.json in the saved project")?;
    if l.nodes.get("s1") != Some(&want) || l.nodes.len() != 9 {
        return Err(format!("layout.json: {l:?}"));
    }
    for n in &ui.canvas.model().nodes {
        if l.nodes.get(&n.name) != Some(&n.pos) {
            return Err(format!("{} is not where the canvas shows it", n.name));
        }
    }

    // reopened: the positions come from the file
    act(&ui, "win.close-project", None);
    until("closed", 10, || !ui.project().active).await?;
    act(&ui, "win.open-at", Some(&mar.display().to_string()));
    until("reopened", 10, || {
        ui.project().active && ui.components().len() == 9
    })
    .await?;
    if ui.canvas.model().node("s1").map(|n| n.pos) != Some(want) {
        return Err("the saved position was not restored".into());
    }

    // auto-arrange from left to right: the drawing options are the project's
    act(&ui, "win.arrange-with", Some("LR 0.8 false"));
    until_core(&ui, "dotoptions left to right", |st| {
        st.net.dot.rankdir == "LR" && (st.net.dot.nodesep - 0.8).abs() < 1e-9
    })
    .await?;
    until("s1 moved by the arrangement", 10, || {
        ui.canvas.model().node("s1").map(|n| n.pos) != Some(want)
    })
    .await?;
    let arranged = ui.canvas.model().positions();
    until_core(&ui, "the arrangement in the layout", move |st| {
        let Some(l) = &st.net.layout else {
            return false;
        };
        arranged
            .iter()
            .all(|(n, x, y)| l.nodes.get(n) == Some(&(*x, *y)))
    })
    .await?;

    // labels: the ports are shown by default, the addresses on demand
    if !ui.canvas.model().labels.ports || ui.canvas.model().labels.ip {
        return Err(format!(
            "default labels: {:?} (the ports, not the addresses)",
            ui.canvas.model().labels
        ));
    }
    act(&ui, "win.show-addresses", None);
    until_core(&ui, "labels in the layout", |st| {
        st.net
            .layout
            .as_ref()
            .is_some_and(|l| l.labels.ports && l.labels.ip)
    })
    .await?;

    // the view: zoom and pan are remembered with the layout (not a change)
    let before = ui.canvas.model().zoom;
    act(&ui, "win.zoom-in", None);
    if (ui.canvas.model().zoom - before * 1.25).abs() > 1e-9 && before * 1.25 <= 4.0 {
        return Err("zoom-in did not zoom".into());
    }
    ui.canvas.pan_by(30.0, 20.0);
    let z = ui.canvas.model().zoom;
    until_core(&ui, "the view in the layout", move |st| {
        st.net
            .layout
            .as_ref()
            .and_then(|l| l.view)
            .is_some_and(|v| (v.zoom - z).abs() < 1e-9)
    })
    .await?;
    act(&ui, "win.zoom-fit", None);

    // export
    for (f, magic) in [
        ("png", &b"\x89PNG"[..]),
        ("svg", b"<?xml"),
        ("dot", b"digraph"),
    ] {
        let out = dir.join(format!("net.{f}"));
        act(
            &ui,
            &format!("win.export-{f}-at"),
            Some(&out.display().to_string()),
        );
        until(&format!("the {f} export"), 10, || {
            std::fs::read(&out).is_ok_and(|b| b.starts_with(magic) && b.len() > 100)
        })
        .await?;
    }
    let svg = std::fs::read_to_string(dir.join("net.svg")).unwrap_or_default();
    if !svg.contains("<svg") {
        return Err("the SVG export is not an SVG".into());
    }
    ui.set_answer(Some("discard"));
    act(&ui, "win.close-project", None);
    until("closed", 10, || !ui.project().active).await
}

/// A network that a script builds while the window is open, one command at a time: its drawing
/// is the one of the whole network, and in sight. Then the user changes something by hand, and
/// nothing else moves.
async fn built_by_a_script(ui: Rc<Ui>, dir: PathBuf) -> R {
    for (k, (action, what)) in [
        ("win.add-node-at", "hub 500 500"),
        ("win.connect-at", "h1 h2"),
        ("win.rename-at", "h3 other"),
        ("win.delete-at", "h3"),
        ("win.delete-at", "c3"),
    ]
    .into_iter()
    .enumerate()
    {
        let mar = dir.join(format!("script{k}.mar"));
        let mut lines = vec![format!("new {}", mar.display()), "add switch s1".into()];
        lines.extend((1..=3).map(|i| format!("add hub h{i}")));
        lines.extend((1..=3).map(|i| format!("connect c{i} h{i}:port1 s1:port{i} --crossover")));
        for (done, line) in lines.iter().enumerate() {
            let r = ui.link.request(line.clone()).await;
            if r["ok"] != true {
                return Err(format!("{line}: {r}"));
            }
            until(&format!("`{line}` on the canvas"), 10, || {
                let m = ui.canvas.model();
                m.nodes.len() + m.cables.len() == done && ui.all_placed()
            })
            .await?;
        }
        let places = ui.canvas.places();
        let y = |n: &str| places.iter().find(|p| p.0 == n).map(|p| p.2);
        if y("h1") != y("h2") || y("h2") != y("h3") || y("h3") == y("s1") {
            return Err(format!("not the drawing of a star: {places:?}"));
        }
        let m = ui.canvas.model();
        let b = m.placed_bounds().ok_or("nothing is placed")?;
        let (a, b) = (m.to_screen((b.0, b.1)), m.to_screen((b.2, b.3)));
        let (w, h) = (ui.canvas.area.width(), ui.canvas.area.height());
        if a.0 < 0.0 || a.1 < 0.0 || b.0 > f64::from(w) || b.1 > f64::from(h) {
            return Err(format!("out of sight: {a:?} {b:?} in {w}x{h}"));
        }
        until_core(&ui, "no layout for a drawing of Graphviz's", |st| {
            st.net.layout.is_none()
        })
        .await?;

        act(&ui, action, Some(what));
        until(&format!("{action} {what}, on the canvas"), 10, || {
            let now = ui.canvas.model();
            let names = |m: &marionnet_gui::canvas::model::Model| {
                let nodes = m.nodes.iter().map(|n| n.name.clone());
                nodes.collect::<Vec<_>>()
            };
            (names(&now), now.cables.len()) != (names(&m), m.cables.len()) && ui.all_placed()
        })
        .await?;
        for (name, x, y) in &places {
            let now = ui.canvas.model().node(name).map(|n| n.pos);
            if now.is_some_and(|p| p != (*x, *y)) {
                return Err(format!("{action} {what} moved {name}: {now:?}"));
            }
        }
        let now = ui.canvas.places();
        until_core(&ui, "every place in the layout", move |st| {
            let saved = st.net.layout.as_ref().map(|l| &l.nodes);
            saved.is_some_and(|l| now.iter().all(|p| l.get(&p.0) == Some(&(p.1, p.2))))
        })
        .await?;
        ui.link.request("close --no-save").await;
        until("closed", 10, || !ui.project().active).await?;
    }
    Ok(())
}

/// Two addresses at the ends of the cables, as Graphviz places a small network, turned in
/// every direction: each is read whole, and an exported picture has them all.
fn addresses_can_be_read() -> R {
    let node = |name: &str, x: f64, y: f64| VNode {
        name: name.into(),
        kind: Kind::Machine,
        state: DevState::NoDevice,
        ever_started: false,
        label: String::new(),
        ports: vec![],
        pos: (x, y),
        placed: true,
        chosen: true,
    };
    let cable = |name: &str, a: &str, b: &str| SceneCable {
        name: name.into(),
        crossover: false,
        left: (a.into(), format!("{name}-l")),
        right: (b.into(), format!("{name}-r")),
        state: DevState::NoDevice,
        connected: true,
        alive: 0,
        correct: true,
        label: String::new(),
    };
    let surface = gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, 10, 10)
        .map_err(|e| e.to_string())?;
    let cr = gtk::cairo::Context::new(&surface).map_err(|e| e.to_string())?;
    let p = Palette::light();
    for turn in 0..16 {
        let (sin, cos) = (f64::from(turn) * std::f64::consts::PI / 8.0).sin_cos();
        let at = |name: &str, x: f64, y: f64| node(name, x * cos - y * sin, x * sin + y * cos);
        let mut m = Model {
            nodes: vec![
                at("pc1", -80.0, 0.0),
                at("pc2", 80.0, 0.0),
                at("S1", 0.0, 150.0),
                at("R1", 0.0, 300.0),
                at("S2", 0.0, 450.0),
            ],
            cables: vec![
                cable("c1", "pc1", "S1"),
                cable("c2", "pc2", "S1"),
                cable("c3", "S1", "R1"),
                cable("c4", "R1", "S2"),
            ],
            ..Model::default()
        };
        m.labels.ip = true;
        for (node, port) in [
            ("pc1", "c1-l"),
            ("pc2", "c2-l"),
            ("R1", "c3-r"),
            ("R1", "c4-l"),
        ] {
            m.addresses.insert(
                (node.into(), port.into()),
                vec!["192.168.100.254/24".into(), "2001:db8:100::254/64".into()],
            );
        }
        let labels = cable_labels(&cr, &m, &p);
        let addresses: Vec<_> = labels
            .iter()
            .filter(|t| t.says == Says::Addresses)
            .collect();
        if addresses.len() != 4 || addresses.iter().any(|t| !t.text.contains("::254/64")) {
            return Err(format!(
                "turn {turn}: {} labels of addresses",
                addresses.len()
            ));
        }
        let (e, w, h) = export_frame(&m, &p, 1.0).map_err(|e| e.to_string())?;
        for a in addresses {
            for t in labels.iter().filter(|t| t.rect != a.rect) {
                if shared_area(a.rect, t.letters()) + shared_area(a.letters(), t.rect) > 0.0 {
                    return Err(format!("turn {turn}: {:?} is over {:?}", a.text, t.text));
                }
            }
            for n in &m.nodes {
                let ((x, y), below) = (n.pos, n.pos.1 + HALF);
                let (icon, name) = (
                    (x - HALF, y - HALF, x + HALF, below),
                    (x - 8.0, below + 4.0, x + 8.0, below + 15.0),
                );
                if shared_area(a.rect, icon) + shared_area(a.rect, name) > 1.0 {
                    return Err(format!("turn {turn}: {:?} meets {}", a.text, n.name));
                }
            }
            let (tl, br) = (
                e.to_screen((a.rect.0, a.rect.1)),
                e.to_screen((a.rect.2, a.rect.3)),
            );
            if tl.0 < 0.0 || tl.1 < 0.0 || br.0 > w || br.1 > h {
                return Err(format!("turn {turn}: the picture cuts {:?}", a.text));
            }
        }
    }
    Ok(())
}

/// 200 components and 199 cables: opened, placed, zoomed and panned while a ticker watches
/// the main loop.
async fn big_project(ui: Rc<Ui>, dir: PathBuf) -> R {
    let mar = dir.join("big.mar");
    let r = ui.link.request(format!("new {}", mar.display())).await;
    if r["ok"] != true {
        return Err(format!("new: {r}"));
    }
    for i in 0..100 {
        for line in [
            format!("add switch s{i} --ports=4"),
            format!("add hub h{i} --ports=4"),
        ] {
            let r = ui.link.request(line.clone()).await;
            if r["ok"] != true {
                return Err(format!("{line}: {r}"));
            }
        }
    }
    let mut lines = vec![];
    for i in 0..100 {
        lines.push(format!("connect a{i} s{i}:port1 h{i}:port1 --crossover"));
        if i > 0 {
            lines.push(format!(
                "connect b{i} s{}:port2 s{i}:port3 --crossover",
                i - 1
            ));
        }
    }
    for line in lines {
        let r = ui.link.request(line.clone()).await;
        if r["ok"] != true {
            return Err(format!("{line}: {r}"));
        }
    }
    let r = ui.link.request("save").await;
    if r["ok"] != true {
        return Err(format!("save: {r}"));
    }
    ui.link.request("close --no-save").await;
    until("closed", 10, || !ui.project().active).await?;

    // the ticker: the longest time the main loop did not run it
    let last = Rc::new(Cell::new(Instant::now()));
    let worst = Rc::new(Cell::new(Duration::ZERO));
    let (l2, w2) = (last.clone(), worst.clone());
    let ticker = glib::timeout_add_local(Duration::from_millis(5), move || {
        let now = Instant::now();
        w2.set(w2.get().max(now - l2.get()));
        l2.set(now);
        glib::ControlFlow::Continue
    });
    let t0 = Instant::now();
    act(&ui, "win.open-at", Some(&mar.display().to_string()));
    until("200 components placed", 60, || {
        ui.project().active && ui.components().len() == 200 && ui.all_placed()
    })
    .await?;
    let placed_in = t0.elapsed();
    for i in 0..10 {
        act(
            &ui,
            if i % 2 == 0 {
                "win.zoom-in"
            } else {
                "win.zoom-out"
            },
            None,
        );
        ui.canvas.pan_by(37.0, -21.0);
        glib::timeout_future(Duration::from_millis(30)).await; // a frame or two
    }
    act(&ui, "win.zoom-fit", None);
    glib::timeout_future(Duration::from_millis(100)).await;
    ticker.remove();

    // one full drawing, off screen, with two addresses at every end
    let mut m = ui.canvas.model();
    m.labels.ip = true;
    for c in &m.cables {
        for end in [&c.left, &c.right] {
            let l = vec!["192.168.100.254/24".into(), "2001:db8:100::254/64".into()];
            m.addresses.insert(end.clone(), l);
        }
    }
    let surface = gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, 1600, 1000)
        .map_err(|e| e.to_string())?;
    let cr = gtk::cairo::Context::new(&surface).map_err(|e| e.to_string())?;
    let t1 = Instant::now();
    marionnet_gui::canvas::draw::draw(
        &cr,
        &m,
        &marionnet_gui::canvas::draw::Palette::light(),
        &marionnet_gui::canvas::draw::Overlay {
            interactive: true,
            ..Default::default()
        },
        1600.0,
        1000.0,
    );
    let drawn_in = t1.elapsed();
    eprintln!(
        "canvas: 200 components placed in {placed_in:?}; longest main-loop stall {:?}; one drawing {drawn_in:?}",
        worst.get()
    );
    let budget = if cfg!(debug_assertions) { 600 } else { 250 };
    if worst.get() > Duration::from_millis(budget) {
        return Err(format!(
            "the main loop stalled for {:?} (budget {budget} ms)",
            worst.get()
        ));
    }
    if drawn_in > Duration::from_millis(budget) {
        return Err(format!(
            "one drawing took {drawn_in:?} (budget {budget} ms)"
        ));
    }
    ui.link.request("close --no-save").await;
    Ok(())
}

fn main() {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("canvas: skipped (no display; run under xvfb-run)");
        return;
    }
    if marionnet_core::dot::layout("digraph { a }").is_none() {
        eprintln!("canvas: skipped (Graphviz's dot is not installed)");
        return;
    }
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "cairo");
    }
    // the images, as the harness finds them (the fixture has machines and a router)
    let images = std::env::var("MRN_IMAGES")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/opt/oracle/images/share/marionnet"));
    if images.join("filesystems").is_dir() {
        std::env::set_var("MARIONNET_KERNELS_PATH", images.join("kernels"));
        std::env::set_var("MARIONNET_FILESYSTEMS_PATH", images.join("filesystems"));
    }
    let dir = std::env::temp_dir().join(format!("mrn-gui-canvas-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("MARIONNET_TMPDIR", &dir);
    let server = Arc::new(Server::new(State::new(Arc::new(Inventory::discover()))).unwrap());
    let outcome: Rc<RefCell<Option<R>>> = Rc::default();
    let out = outcome.clone();
    let d = dir.clone();
    let app = marionnet_gui::app::application(CoreLink::new(server), None, move |ui| {
        let (out, d) = (out.clone(), d.clone());
        glib::spawn_future_local(async move {
            let mut r = addresses_can_be_read();
            if r.is_ok() {
                r = oracle_project(ui.clone(), d.clone()).await;
            }
            if r.is_ok() {
                r = built_by_a_script(ui.clone(), d.clone()).await;
            }
            if r.is_ok() {
                r = big_project(ui.clone(), d).await;
            }
            *out.borrow_mut() = Some(r);
            ui.set_answer(Some("discard"));
            if let Some(app) = ui.window.application() {
                app.activate_action("quit", None);
            }
        });
    });
    glib::timeout_add_seconds_local_once(240, || {
        eprintln!("canvas: the application did not end");
        std::process::exit(1);
    });
    let code = app.run_with_args(&["canvas"]);
    let _ = std::fs::remove_dir_all(&dir);
    let outcome = outcome.borrow().clone();
    match outcome {
        Some(Ok(())) if i32::from(code) == 0 => eprintln!("canvas: ok"),
        Some(Err(e)) => {
            eprintln!("canvas: FAILED: {e}");
            std::process::exit(1);
        }
        other => {
            eprintln!("canvas: FAILED: outcome {other:?}, exit code {code:?}");
            std::process::exit(1);
        }
    }
}
