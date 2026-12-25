// The canvas, for real under a display: placement, moves, layout file, arrangement,
// labels, export, view, and a 200-component network that must not block the main loop.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Own `main` (`harness = false`, GTK on one thread); skipped without a display or without
//! Graphviz. `fixtures/all-kinds-oracle.mar` was saved by the oracle (the project of
//! `oracle-harness/fixtures/all-kinds.mrn`, as L1-05 builds it): it has no layout, as every
//! project made by the oracle.

use adw::prelude::*;
use gtk::{gdk, glib};
use marionnet_core::control::Server;
use marionnet_core::inventory::Inventory;
use marionnet_core::layout::Layout;
use marionnet_core::model::{DevState, Kind};
use marionnet_core::project::State;
use marionnet_gui::canvas::draw::{cable_labels, export_frame, Palette, Says};
use marionnet_gui::canvas::model::{shared_area, Model, VNode, GRID, HALF};
use marionnet_gui::link::CoreLink;
use marionnet_gui::scene::{Scene, SceneCable};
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

/// How long this thread has waited for a processor that other programs were using.
fn kept_waiting() -> Duration {
    let stat = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap_or_default();
    let waited = stat.split_whitespace().nth(1).and_then(|w| w.parse().ok());
    Duration::from_nanos(waited.unwrap_or(0))
}

/// The time that has passed, but for what the others on a busy computer have taken of it.
fn since((then, waited): (Instant, Duration)) -> Duration {
    then.elapsed().saturating_sub(kept_waiting() - waited)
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

/// Names that are words of Graphviz's language, and a label with its marks: these components
/// too have their place in the drawing, and its source can be given to Graphviz.
async fn words_of_graphviz(ui: Rc<Ui>, dir: PathBuf) -> R {
    for line in [
        format!("new {}", dir.join("words.mar").display()),
        "add switch edge".into(),
        "add switch node --label=R&D".into(),
        "add hub graph".into(),
        "connect c1 edge:port1 node:port1 --crossover".into(),
        "connect c2 node:port2 graph:port1 --crossover".into(),
    ] {
        let r = ui.link.request(line.clone()).await;
        if r["ok"] != true {
            return Err(format!("{line}: {r}"));
        }
    }
    let place = |name: &str| {
        let places = ui.canvas.places();
        let found = places.iter().find(|p| p.0 == name).map(|p| (p.1, p.2));
        found.unwrap_or_default()
    };
    // (what Graphviz says nothing about is put in a row)
    until("edge above node above graph", 10, || {
        ui.components().len() == 3
            && ui.all_placed()
            && place("edge").1 < place("node").1
            && place("node").1 < place("graph").1
    })
    .await?;
    act(&ui, "win.arrange-with", Some("LR 0.5 true"));
    until("edge, node and graph from left to right", 10, || {
        place("edge").0 < place("node").0
            && place("node").0 < place("graph").0
            && place("edge").1 == place("graph").1
    })
    .await?;
    let file = dir.join("words.dot");
    act(&ui, "win.export-dot-at", Some(&file.display().to_string()));
    until("the source of the drawing", 10, || {
        std::fs::read(&file).is_ok_and(|t| t.ends_with(b"//END of digraph\n"))
    })
    .await?;
    let out = std::process::Command::new("dot")
        .arg("-Tsvg")
        .arg(&file)
        .output()
        .map_err(|e| e.to_string())?;
    let (svg, said) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    if !out.status.success() || !said.is_empty() || !svg.contains("R&amp;D") {
        return Err(format!("Graphviz and the exported source: {said:?}"));
    }
    ui.link.request("close --no-save").await;
    until("closed", 10, || !ui.project().active).await
}

/// What is chosen is in sight: beside the border where the properties open, let go under the
/// palette or beyond a border, moved by the keys, just added to a drawing without room. So is
/// what a script adds, unless the user looks elsewhere. What is dragged is under the pointer.
async fn the_chosen_is_in_sight(ui: &Ui, dir: &Path) -> R {
    let canvas = &ui.canvas;
    let none = gdk::ModifierType::empty();
    let size = || {
        let area = &canvas.area;
        (f64::from(area.width()), f64::from(area.height()))
    };
    // (on the screen)
    let at = |name: &str| {
        let m = canvas.model();
        m.node(name).map(|n| m.to_screen(n.pos)).unwrap_or_default()
    };
    let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1.0 && (a.1 - b.1).abs() < 1.0;
    let in_sight = |name: &str| {
        let ((x, y), (w, h), half) = (at(name), size(), HALF * canvas.model().zoom);
        x >= half && y >= half && x <= w - half && y <= h - half
    };
    let seen = |what: &str, name: &str| match in_sight(name) {
        true => Ok(()),
        false => Err(format!(
            "{what}, {name} is out of sight: {:?} in {:?}",
            at(name),
            size()
        )),
    };
    // the properties are open, or closed, and have ended to move
    let settled = |open: bool, wide: f64| async move {
        let mut last = (0.0, Instant::now());
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(10) {
            let now = f64::from(ui.canvas.area.width());
            if now != last.0 {
                last = (now, Instant::now());
            } else if (now < wide) == open && last.1.elapsed() > Duration::from_millis(250) {
                return Ok(());
            }
            glib::timeout_future(Duration::from_millis(20)).await;
        }
        Err(format!("properties open: {open}? the drawing is {last:?}"))
    };
    let settled = &settled;
    let script = |line: &str| {
        let line = line.to_string();
        async move {
            let nodes = canvas.model().nodes.len();
            let r = ui.link.request(line.clone()).await;
            if r["ok"] != true {
                return Err(format!("{line}: {r}"));
            }
            until(&format!("`{line}` on the canvas"), 10, || {
                canvas.model().nodes.len() == nodes + 1 && ui.all_placed()
            })
            .await
        }
    };
    ui.link
        .request(format!("new {}", dir.join("sight.mar").display()))
        .await;
    until("an empty drawing", 10, || {
        ui.project().active && canvas.model().nodes.is_empty()
    })
    .await?;
    settled(false, 0.0).await?;
    let (wide, high) = size();

    // beside the border: the properties of what is dropped there would cover it
    let (x, y) = canvas.model().to_world((wide - 60.0, high / 2.0));
    let (x, y) = ((x / GRID).round() * GRID, (y / GRID).round() * GRID);
    let beside = canvas.model().to_screen((x, y));
    act(ui, "win.add-node-at", Some(&format!("switch {x} {y}")));
    until("the switch", 10, || canvas.model().node("S1").is_some()).await?;
    settled(true, wide).await?;
    seen("with its properties open", "S1")?;
    canvas.select(&[]);
    settled(false, wide).await?;
    let back = |how: &str| match near(at("S1"), beside) {
        true => Ok(()),
        false => Err(format!("the view has not come back{how}: {:?}", at("S1"))),
    };
    back("")?;
    // the same on a slow computer, where its properties are ready before it is drawn
    let scene = ui.link.read_state(Scene::of).await.ok_or("no scene")?;
    let without = Scene {
        nodes: vec![],
        ..scene.clone()
    };
    canvas.set_scene(&without, false);
    canvas.select_added("S1");
    glib::timeout_future(Duration::from_millis(400)).await;
    if size().0 < wide {
        return Err("the properties of what is not drawn yet".into());
    }
    canvas.set_scene(&scene, false);
    settled(true, wide).await?;
    seen("drawn late", "S1")?;
    canvas.select(&[]);
    settled(false, wide).await?;
    back(" (drawn late)")?;

    // a script
    script("add hub H1").await?;
    seen("added by a script", "H1")?;
    seen("after a script", "S1")?;
    let r = ui.link.request("connect d1 S1:port1 H1:port1 --crossover");
    r.await;
    until("the cable", 10, || !canvas.model().cables.is_empty()).await?;
    canvas.select_cable(Some("d1"));
    let middle = || {
        let m = canvas.model();
        let path = m.cables.first().and_then(|c| m.cable_path(c));
        path.map(|p| m.to_screen(p.middle(0.0)).0)
    };
    canvas.pan_by(wide - 20.0 - middle().unwrap_or_default(), 0.0);
    settled(true, wide).await?;
    if middle().is_none_or(|x| x > size().0) {
        return Err(format!("a cable is out of sight: {:?}", middle()));
    }
    canvas.select(&[]);
    settled(false, wide).await?;
    canvas.pan_by(-3000.0, 0.0);
    let pan = canvas.model().pan;
    script("add hub H2").await?;
    if canvas.model().pan != pan {
        return Err("a script has moved the view of the user".into());
    }

    // drawn before the answer that chooses it
    canvas.pan_by(-3.0 * wide, 0.0);
    canvas.select_added("S1");
    seen("drawn early", "S1")?;
    canvas.select(&[]);
    settled(false, wide).await?;

    // the second click of two finds what the first one has found
    let put = |to: (f64, f64)| canvas.pan_by(to.0 - at("S1").0, to.1 - at("S1").1);
    let settings = canvas.area.settings();
    let usual = settings.gtk_double_click_time();
    settings.set_gtk_double_click_time(800);
    put(beside);
    let t0 = Instant::now();
    canvas.press(at("S1"), none);
    canvas.release();
    while t0.elapsed() < Duration::from_millis(700) {
        if !near(at("S1"), beside) || size().0 < wide {
            return Err(format!("the second click misses, at {:?}", t0.elapsed()));
        }
        glib::timeout_future(Duration::from_millis(10)).await;
    }
    settled(true, wide).await?;
    seen("clicked twice", "S1")?;
    canvas.select(&[]);
    settled(false, wide).await?;
    // (and nobody waits where nothing is covered)
    settings.set_gtk_double_click_time(20_000);
    put((wide / 4.0, high / 2.0));
    canvas.press(at("S1"), none);
    canvas.release();
    settled(true, wide).await?;
    settings.set_gtk_double_click_time(usual);

    // the wheel, and a script, while it is dragged
    let from = at("S1");
    let to = (from.0 + 40.0, from.1 + 30.0);
    canvas.press(from, none);
    canvas.drag_to(40.0, 30.0, false);
    let dragged = |what: &str| match near(at("S1"), to) {
        true => Ok(()),
        false => Err(format!("{what}: S1 is at {:?}, not at {to:?}", at("S1"))),
    };
    dragged("dragged")?;
    canvas.pan_by(0.0, -120.0);
    dragged("with the wheel")?;
    canvas.zoom_by(1.5);
    dragged("with Ctrl and the wheel")?;
    canvas.release();
    canvas.fit();
    let from = at("S1");
    let to = (from.0 + 1.0, from.1);
    let dragged = |what: &str| match near(at("S1"), to) {
        true => Ok(()),
        false => Err(format!("{what}: S1 is at {:?}, not at {to:?}", at("S1"))),
    };
    canvas.press(from, none);
    canvas.drag_to(1.0, 0.0, false);
    script("add hub H3").await?;
    dragged("with a script")?;
    canvas.release();
    // (a click moves nothing, whatever the view does)
    let places = canvas.places();
    canvas.press(at("S1"), none);
    script("add hub H4").await?;
    canvas.zoom_by(0.9);
    canvas.release();
    if places.iter().any(|p| !canvas.places().contains(p)) {
        return Err("a click has moved something".into());
    }

    // let go where it is not seen
    canvas.reset_zoom();
    for (what, dx, dy) in [
        ("under the palette", -2.0, 0.0),
        ("under the properties", 2.0, 0.0),
        ("above", 0.0, -2.0),
        ("below", 0.0, 2.0),
    ] {
        put((size().0 / 2.0, high / 2.0));
        canvas.press(at("S1"), none);
        canvas.drag_to(dx * size().0, dy * high, false);
        canvas.release();
        seen(&format!("let go {what}"), "S1")?;
    }
    for key in [
        gdk::Key::Left,
        gdk::Key::Up,
        gdk::Key::Right,
        gdk::Key::Down,
    ] {
        for _ in 0..15 {
            canvas.key(key, gdk::ModifierType::SHIFT_MASK);
        }
        seen(&format!("moved by {key:?}"), "S1")?;
    }

    // more is chosen than there is room for: the view does not go after it
    for _ in 0..15 {
        canvas.key(gdk::Key::Left, gdk::ModifierType::SHIFT_MASK);
    }
    canvas.key(gdk::Key::a, gdk::ModifierType::CONTROL_MASK);
    settled(false, wide).await?;
    put((wide / 2.0, high / 2.0));
    canvas.press(at("S1"), none);
    canvas.drag_to(40.0, 0.0, false);
    canvas.release();
    let to = (wide / 2.0 + 40.0, high / 2.0);
    if !near(at("S1"), to) {
        return Err(format!(
            "all dragged: S1 is at {:?}, not at {to:?}",
            at("S1")
        ));
    }

    // no room for others
    canvas.zoom_by(4.0);
    for _ in 0..6 {
        let before = canvas.model().nodes.len();
        act(ui, "win.add-node", Some("hub"));
        until("one more", 10, || canvas.model().nodes.len() > before).await?;
        let new = canvas.model().selection.first().cloned();
        seen("just added", &new.ok_or("it is not selected")?)?;
    }
    ui.link.request("close --no-save").await;
    until("closed", 10, || !ui.project().active).await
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
        let labels = cable_labels(&m, &p);
        let addresses = labels.iter().filter(|t| t.says == Says::Addresses);
        let written = addresses.filter(|t| t.text.contains("::254/64")).count();
        if written != 4 {
            return Err(format!("turn {turn}: {written} labels of addresses"));
        }
        let (e, w, h) = export_frame(&m, &p, 1.0);
        for (i, a) in labels.iter().enumerate() {
            // (one that is drawn after it, with its background)
            for t in &labels[i + 1..] {
                if shared_area(a.letters(), t.rect()) > 1.0 {
                    return Err(format!("turn {turn}: {:?} is over {:?}", t.text, a.text));
                }
            }
            for n in &m.nodes {
                let ((x, y), below) = (n.pos, n.pos.1 + HALF);
                let (icon, name) = (
                    (x - HALF, y - HALF, x + HALF, below),
                    (x - 8.0, below + 4.0, x + 8.0, below + 15.0),
                );
                if shared_area(a.letters(), icon) + shared_area(a.letters(), name) > 1.0 {
                    return Err(format!("turn {turn}: {:?} meets {}", a.text, n.name));
                }
            }
            let (tl, br) = (
                e.to_screen((a.rect().0, a.rect().1)),
                e.to_screen((a.rect().2, a.rect().3)),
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
    let last = Rc::new(Cell::new((Instant::now(), kept_waiting())));
    let worst = Rc::new(Cell::new(Duration::ZERO));
    let (l2, w2) = (last.clone(), worst.clone());
    let ticker = glib::timeout_add_local(Duration::from_millis(5), move || {
        w2.set(w2.get().max(since(l2.get())));
        l2.set((Instant::now(), kept_waiting()));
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
    let t1 = (Instant::now(), kept_waiting());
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
    let drawn_in = since(t1);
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
    if marionnet_core::dot::layout("digraph { a }")
        == Err(marionnet_core::dot::NoLayout::NotInstalled)
    {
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
                r = words_of_graphviz(ui.clone(), d.clone()).await;
            }
            if r.is_ok() {
                r = the_chosen_is_in_sight(&ui, &d).await;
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
