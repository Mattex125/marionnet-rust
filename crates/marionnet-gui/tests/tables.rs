// The tables: an edit in a cell writes what the verb writes; each action of the snapshots'
// menu leaves what the oracle's menu leaves; documents are imported, listed, removed, and the
// oracle reads the ones the GUI imported.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Own `main` (`harness = false`); skipped without a display or images. Snapshots are made
//! with the core's own `history_add_state` (no guest runs here; starting in a state is in
//! the live test). The oracle part runs as root with the oracle installed.

use adw::prelude::*;
use gtk::glib;
use marionnet_core::control::Server;
use marionnet_core::inventory::Inventory;
use marionnet_core::project::State;
use marionnet_gui::link::CoreLink;
use marionnet_gui::table::{Row, Table};
use marionnet_gui::ui::Ui;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

type R = Result<(), String>;

async fn until_async<F: std::future::Future<Output = bool>>(what: &str, f: impl Fn() -> F) -> R {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(15) {
        if f().await {
            return Ok(());
        }
        glib::timeout_future(Duration::from_millis(30)).await;
    }
    Err(format!("timed out waiting for: {what}"))
}

async fn ok(ui: &Ui, line: &str) -> Result<Value, String> {
    let r = ui.link.request(line.to_string()).await;
    if r["ok"] == true {
        Ok(r)
    } else {
        Err(format!("{line}: {r}"))
    }
}

/// The tables as they are now: a reading that a newer one overtook has shown nothing.
async fn load(ui: &Rc<Ui>) {
    while !ui.load_tables().await {}
}

fn act(ui: &Ui, action: &str, p: &str) {
    WidgetExt::activate_action(&ui.window, action, Some(&p.to_variant()))
        .unwrap_or_else(|e| panic!("{action}: {e}"));
}

fn row(rows: &[Row], key: &[&str]) -> Result<Row, String> {
    rows.iter()
        .find(|r| r.key.iter().map(String::as_str).eq(key.iter().copied()))
        .cloned()
        .ok_or_else(|| format!("no row {key:?}"))
}

/// The port row of a node in `ifconfig`, MAC aside.
fn port_fields(v: &Value) -> Value {
    let mut f = v["rows"][0]["children"][0]["fields"].clone();
    if let Some(m) = f.as_object_mut() {
        m.remove("MAC address");
    }
    f
}

/// (name, cow) of every state.
async fn states(ui: &Ui) -> Result<BTreeSet<(String, String)>, String> {
    fn walk(rows: &Value, out: &mut BTreeSet<(String, String)>) {
        for r in rows.as_array().into_iter().flatten() {
            out.insert((
                r["fields"]["Name"].as_str().unwrap_or_default().into(),
                r["fields"]["File name"].as_str().unwrap_or_default().into(),
            ));
            walk(&r["children"], out);
        }
    }
    let mut s = BTreeSet::new();
    walk(&ok(ui, "history").await?["rows"], &mut s);
    Ok(s)
}

/// Open with the verb, and wait until the window shows it (its project actions are enabled
/// then: before, an activation is ignored, as a click on a greyed-out entry).
async fn open(ui: &Ui, p: &Path) -> R {
    ok(ui, "close --no-save").await.ok();
    ok(ui, &format!("open {}", p.display())).await?;
    shown(ui, p).await
}

async fn shown(ui: &Ui, p: &Path) -> R {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(15) {
        let v = ui.project();
        if v.active && v.file.as_deref() == Some(p) {
            return Ok(());
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    Err(format!("the window never showed {}", p.display()))
}

async fn cells_and_menus(ui: Rc<Ui>, dir: PathBuf) -> R {
    let base = dir.join("base.mar");
    ok(&ui, &format!("new {}", base.display())).await?;
    for l in [
        "add machine m1",
        "add machine m2",
        "add switch s1",
        "connect c1 m1:eth0 s1:port1",
        "connect c2 m2:eth0 s1:port2",
    ] {
        ok(&ui, l).await?;
    }
    // snapshots: m1 and m2 get three more states each (a chain), with their files; a save
    // keeps them all only with the oracle's option "keep all snapshots when saving"
    marionnet_core::api::set_keep_all_snapshots_when_saving(true);
    ui.link
        .with_state(|st| {
            for n in ["m1", "m2"] {
                for _ in 0..3 {
                    if let Some(cow) = st.net.history_add_state(n) {
                        let _ = std::fs::write(st.net.states_dir().join(cow), b"");
                    }
                }
            }
            st.changed();
        })
        .await;
    ok(&ui, "save").await?;
    until_async("the network on the canvas", || {
        let drawn = ui.canvas.model().nodes.len();
        async move { drawn == 3 }
    })
    .await?;

    // interfaces: a cell of m1 (table), the same on m2 (verb)
    load(&ui).await;
    let r = row(&ui.tables.interfaces.rows(), &["m1", "eth0"])?;
    ui.tables.interfaces.edit(&r, 3, "10.0.0.9/24");
    ok(&ui, "ifconfig-set m2 eth0 ipv4-address 10.0.0.9/24").await?;
    until_async("m1's address", || {
        let ui = ui.clone();
        async move {
            ui.link.request("ifconfig m1").await["rows"][0]["children"][0]["fields"]["IPv4 address"]
                == "10.0.0.9/24"
        }
    })
    .await?;
    let (a, b) = (
        port_fields(&ok(&ui, "ifconfig m1").await?),
        port_fields(&ok(&ui, "ifconfig m2").await?),
    );
    if a != b {
        return Err(format!("interfaces: table {a}, verb {b}"));
    }
    // defects: a port direction, and a cable direction
    load(&ui).await;
    let r = row(&ui.tables.defects.rows(), &["m1", "eth0", "inward"])?;
    ui.tables.defects.edit(&r, 1, "7");
    let r = row(&ui.tables.defects.rows(), &["c1", "leftward"])?;
    ui.tables.defects.edit(&r, 2, "2");
    ok(&ui, "defects-set m2 eth0 inward loss 7").await?;
    ok(&ui, "defects-set c2 leftward duplication 2").await?;
    until_async("the defects", || {
        let ui = ui.clone();
        async move {
            let d = ui.link.request("defects").await;
            d.to_string().matches("\"Loss %\":\"7\"").count() == 2
                && d.to_string().matches("\"Duplication %\":\"2\"").count() == 2
        }
    })
    .await?;
    // the filter: one component
    ui.tables.select_filter("m1");
    load(&ui).await;
    if ui.tables.interfaces.rows().iter().any(|r| r.key[0] != "m1") {
        return Err("the filter shows other components".into());
    }
    ui.tables.select_filter("");
    // a snapshot's comment
    load(&ui).await;
    let hist = ui.tables.history.rows();
    let some = hist
        .iter()
        .find(|r| r.cells[0] == "m1" && r.depth > 0)
        .ok_or("no state of m1")?;
    let cow = some.cells[4].clone();
    ui.tables.history.edit(some, 3, "before the exam");
    until_async("the comment", || {
        let (ui, cow) = (ui.clone(), cow.clone());
        async move {
            let h = ui.link.request("history").await;
            h.to_string().contains("before the exam") && h.to_string().contains(&cow)
        }
    })
    .await?;
    if let Ok(path) = std::env::var("MRN_GUI_SHOT") {
        ui.show_view("defects");
        load(&ui).await;
        glib::timeout_future(Duration::from_millis(500)).await;
        let _ = std::process::Command::new("import")
            .args(["-window", "root", &path])
            .status();
        ui.show_view("topology");
    }
    ok(&ui, "close --no-save").await?;

    // each action of the snapshots' menu, on a fresh copy, against what the oracle's menu
    // does (treeview_history.ml): the root of each component always stays
    for action in [
        "delete",
        "delete-others",
        "delete-old-of",
        "delete-all-of",
        "delete-old",
        "delete-all",
    ] {
        let copy = dir.join(format!("{action}.mar"));
        std::fs::copy(&base, &copy).map_err(|e| e.to_string())?;
        open(&ui, &copy).await?;
        let before = states(&ui).await?;
        // the root and the most recent, from the core (the tree order is the core's)
        let info = ui
            .link
            .read_state(|st| {
                let mut m = std::collections::BTreeMap::new();
                for n in ["m1", "m2", "s1"] {
                    let recent = st.net.history_most_recent(n).map(|r| r.str("File name"));
                    let rows = st
                        .net
                        .history
                        .rows
                        .iter()
                        .find(|r| r.str("Name") == n)
                        .map(|r| r.str("File name"));
                    m.insert(n.to_string(), (rows, recent));
                }
                m
            })
            .await
            .ok_or("no core")?;
        let (root1, recent1) = info["m1"].clone();
        let (root1, recent1) = (root1.ok_or("no root")?, recent1.ok_or("no recent")?);
        // a state of m1 which is neither its root nor its most recent one
        let middle = before
            .iter()
            .find(|(n, c)| n == "m1" && *c != root1 && *c != recent1)
            .map(|(_, c)| c.clone())
            .ok_or("no middle state")?;
        act(&ui, "win.history-action", &format!("{action} {middle}"));
        let keep = |n: &str, c: &str| -> bool {
            let (root, recent) = info.get(n).cloned().unwrap_or_default();
            let root = root.as_deref() == Some(c);
            let recent = recent.as_deref() == Some(c);
            match action {
                "delete" => !(n == "m1" && c == middle),
                "delete-others" => n != "m1" || root || c == middle,
                "delete-old-of" => n != "m1" || root || recent,
                "delete-all-of" => n != "m1" || root,
                "delete-old" => root || recent,
                _ => root,
            }
        };
        let want: BTreeSet<(String, String)> =
            before.iter().filter(|(n, c)| keep(n, c)).cloned().collect();
        until_async(action, || {
            let (ui, want) = (ui.clone(), want.clone());
            async move { states(&ui).await.ok() == Some(want) }
        })
        .await
        .map_err(|e| {
            format!(
                "{e}: {:?} (toasts {:?})",
                ui.tables.history.rows().len(),
                ui.toasts_shown().last()
            )
        })?;
        // the two that are verbs: the same as the verb
        if action == "delete" || action == "delete-others" {
            let twin = dir.join(format!("{action}-verb.mar"));
            std::fs::copy(&base, &twin).map_err(|e| e.to_string())?;
            let after = states(&ui).await?;
            open(&ui, &twin).await?;
            let flag = if action == "delete" { "" } else { " --except" };
            ok(&ui, &format!("history-del {middle}{flag}")).await?;
            if states(&ui).await? != after {
                return Err(format!("{action}: the menu and the verb differ"));
            }
        }
        eprintln!("tables: snapshots: {action} as the oracle's menu");
        ok(&ui, "close --no-save").await?;
    }
    // export: what the verb answers, the menu answers
    open(&ui, &base).await?;
    let any = states(&ui)
        .await?
        .into_iter()
        .find(|(n, _)| n == "m1")
        .ok_or("no state")?
        .1;
    // a name the core refuses (a variant name begins with a letter): nothing is written into
    // the installed images, and the menu must answer what the verb answers
    let verb = ui.link.request(format!("history-export {any} 1bad")).await;
    if verb["ok"] == true {
        return Err(format!("export: the verb accepted 1bad: {verb}"));
    }
    let before = ui.toasts_shown().len();
    act(&ui, "win.history-action", &format!("export:1bad {any}"));
    until_async("the export's answer", || {
        let ui = ui.clone();
        async move { ui.toasts_shown().len() > before }
    })
    .await?;
    let shown = ui.toasts_shown().last().cloned().unwrap_or_default();
    let expected = verb["detail"].as_str().unwrap_or_default().to_string();
    if shown != expected {
        return Err(format!(
            "export: the menu said {shown:?}, the verb {expected:?}"
        ));
    }
    ok(&ui, "close --no-save").await?;
    Ok(())
}

/// The cell of a table that shows `text`.
fn cell(table: &gtk::ColumnView, text: &str) -> Result<gtk::EditableLabel, String> {
    fn find(w: &gtk::Widget, text: &str) -> Option<gtk::EditableLabel> {
        if let Some(l) = w.downcast_ref::<gtk::EditableLabel>() {
            return (l.text() == text && l.is_mapped()).then(|| l.clone());
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            if let Some(l) = find(&c, text) {
                return Some(l);
            }
            child = c.next_sibling();
        }
        None
    }
    find(table.upcast_ref(), text).ok_or_else(|| format!("no cell shows {text:?}"))
}

/// The rows of a table come and go: what is shown is what is given, those that stay are left where
/// they are, with the one that is chosen, and those that go together go at once (the view is made
/// again each time: one by one, a component with its ports took two seconds).
fn rows_come_and_go() -> R {
    let table = Table::new(&["Name", "Value"]);
    let model = table.view.model().ok_or("no rows")?;
    let changes = Rc::new(Cell::new(0));
    let c = changes.clone();
    model.connect_items_changed(move |_, _, _, _| c.set(c.get() + 1));
    let row = |id: u32, value: u32| Row {
        cells: vec![id.to_string(), value.to_string()],
        id: id.to_string(),
        key: vec![id.to_string()],
        ..Row::default()
    };
    let shows = |rows: &[Row], what: &str| -> Result<u32, String> {
        changes.set(0);
        table.set_rows(rows.to_vec());
        match table.rows() == rows {
            true => Ok(changes.get()),
            false => Err(format!("{what}: {rows:?} is shown as {:?}", table.rows())),
        }
    };
    let all: Vec<Row> = (0..60).map(|id| row(id, 0)).collect();
    let but = |gone: &dyn Fn(usize) -> bool| -> Vec<Row> {
        let kept = (0..60).filter(|i| !gone(*i));
        kept.map(|i| all[i].clone()).collect()
    };
    let some = but(&|i| (10..35).contains(&i));
    let two = but(&|i| !(20..40).contains(&i));
    for (rows, what, times) in [
        (&all, "sixty rows", 1),
        (&some, "one component less", 1),
        (&all, "it is there again", 1),
        (&two, "two less", 2),
        (&all, "both again", 2),
        (&vec![], "none", 1),
    ] {
        let n = shows(rows, what)?;
        if n != times {
            return Err(format!("{what}: the view was made again {n} times"));
        }
    }

    // anything after anything else
    let mut seed = 1u32;
    let mut any = move |n: u32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 16) % n
    };
    let objects = |rows: &[Row]| -> BTreeMap<String, glib::Object> {
        let at = |i: usize| model.item(i as u32);
        let all = rows.iter().enumerate();
        all.filter_map(|(i, r)| Some((r.id.clone(), at(i)?)))
            .collect()
    };
    let mut before: (Vec<Row>, bool) = (vec![], false);
    for step in 0..3000 {
        let mut rows: Vec<Row> = vec![];
        for id in 0..14 {
            if any(3) > 0 {
                rows.push(row(id, any(4)));
            }
        }
        let mixed = any(4) == 0 && rows.len() > 1;
        if mixed {
            let n = rows.len() as u32;
            rows.swap(any(n) as usize, any(n) as usize);
        }
        let were = objects(&before.0);
        let chosen = table.selected().map(|r| r.id);
        shows(&rows, &format!("step {step}"))?;
        if !mixed && !before.1 {
            for (id, now) in objects(&rows) {
                if were.get(&id).is_some_and(|was| *was != now) {
                    return Err(format!("step {step}: the row {id} is another one"));
                }
            }
            let stays = chosen.filter(|id| rows.iter().any(|r| r.id == *id));
            let now = table.selected().map(|r| r.id);
            if stays.is_some() && now != stays {
                return Err(format!(
                    "step {step}: {stays:?} was chosen, and now {now:?}"
                ));
            }
        }
        if !rows.is_empty() {
            let i = any(rows.len() as u32) as usize;
            table.select_key(&rows[i].key);
        }
        before = (rows, mixed);
    }
    eprintln!("tables: the rows come and go");
    Ok(())
}

/// What a script changes arrives in a table without moving the person who is at it: the row
/// chosen stays the chosen one, a cell being written is left alone (the change arrives when it
/// is left), and the keyboard never stays on a row that is gone.
async fn a_person_at_a_table(ui: Rc<Ui>, dir: PathBuf) -> R {
    ok(&ui, &format!("new {}", dir.join("person.mar").display())).await?;
    for l in ["add machine m1", "add machine m2"] {
        ok(&ui, l).await?;
    }
    let cows = ui
        .link
        .with_state(|st| {
            let mut v = vec![];
            for n in ["m1", "m2"] {
                v.extend((0..3).filter_map(|_| st.net.history_add_state(n)));
            }
            st.changed();
            v
        })
        .await
        .ok_or("no core")?;
    let [a1, a2, _, b1, b2, b3] = cows.as_slice() else {
        return Err(format!("the states: {cows:?}"));
    };
    let table = ui.tables.history.clone();
    let states = || -> Vec<String> {
        let rows = table.rows();
        rows.iter().map(|r| r.cells[4].clone()).collect()
    };
    let chosen = || table.selected().map(|r| r.cells[4].clone());
    ui.show_view("snapshots");
    load(&ui).await;
    let model = table.view.model().and_downcast::<gtk::SingleSelection>();
    let at = states()
        .iter()
        .position(|c| c == b2)
        .ok_or("b2 not shown")?;
    model.ok_or("no selection")?.set_selected(at as u32);

    // a state above the chosen one goes, and one below it
    for cow in [a1, b1] {
        ok(&ui, &format!("history-del {cow}")).await?;
        until_async("a state gone from the table", || {
            let gone = !states().contains(cow);
            async move { gone }
        })
        .await?;
        if chosen().as_ref() != Some(b2) {
            return Err(format!("{cow} went, and {:?} is chosen", chosen()));
        }
    }

    // a comment is being written while a script writes another one
    let comment = |cow: &str| {
        let rows = table.rows();
        let of = rows.iter().find(|r| r.cells[4] == cow);
        of.map(|r| r.cells[3].clone()).unwrap_or_default()
    };
    for (cow, text) in [(a2, "first"), (b2, "second")] {
        ok(&ui, &format!("history-set {cow} comment {text}")).await?;
    }
    until_async("the comments", || {
        let there = comment(a2) == "first" && comment(b2) == "second";
        async move { there }
    })
    .await?;
    let shown = cell(&table.view, "second")?;
    shown.start_editing();
    shown.set_text("half a sent");
    ok(&ui, &format!("history-set {a2} comment changed")).await?;
    load(&ui).await;
    if !shown.is_editing() || shown.text() != "half a sent" {
        return Err(format!("the comment being written: {:?}", shown.text()));
    }
    if comment(a2) != "first" {
        return Err("the table changed under a cell being written".into());
    }
    shown.stop_editing(false);
    until_async("the change made meanwhile", || {
        let there = comment(a2) == "changed" && comment(b2) == "second";
        async move { there }
    })
    .await?;

    // the keyboard is on a row that goes
    let shown = cell(&table.view, "second")?;
    shown.grab_focus();
    let focus = || gtk::prelude::GtkWindowExt::focus(&ui.window);
    if !focus().is_some_and(|f| f.is_ancestor(&table.view)) {
        return Err(format!("the keyboard is not on the table: {:?}", focus()));
    }
    let left = table.rows().into_iter().filter(|r| r.cells[4] != *b2);
    table.set_rows(left.collect());
    if let Some(f) = focus().filter(|f| !f.is_ancestor(&ui.window)) {
        return Err(format!("the keyboard is on what is gone: {f:?}"));
    }
    if !states().contains(b3) || states().contains(b2) {
        return Err(format!("the states shown: {:?}", states()));
    }
    ui.show_view("topology");
    ok(&ui, "close --no-save").await?;
    eprintln!("tables: a person at a table is left where they are");
    Ok(())
}

async fn documents(ui: Rc<Ui>, dir: PathBuf) -> R {
    let p = dir.join("docs.mar");
    ok(&ui, &format!("new {}", p.display())).await?;
    shown(&ui, &p).await?;
    let note = dir.join("lab-notes.txt");
    std::fs::write(&note, "Ping m2 from m1.\n").map_err(|e| e.to_string())?;
    act(&ui, "win.document-import-at", &note.display().to_string());
    until_async("the document listed", || {
        let ui = ui.clone();
        async move {
            load(&ui).await;
            ui.tables
                .documents
                .rows()
                .iter()
                .any(|r| r.cells[0] == "lab-notes")
        }
    })
    .await?;
    // removed, then imported again and kept
    let id = ui
        .tables
        .documents
        .rows()
        .iter()
        .find(|r| r.cells[0] == "lab-notes")
        .map(|r| r.key[0].clone())
        .ok_or("no id")?;
    act(&ui, "win.document-remove", &id);
    until_async("the document removed", || {
        let ui = ui.clone();
        async move {
            load(&ui).await;
            ui.tables.documents.rows().is_empty()
        }
    })
    .await?;
    act(&ui, "win.document-import-at", &note.display().to_string());
    until_async("imported again", || {
        let ui = ui.clone();
        async move {
            load(&ui).await;
            ui.tables.documents.rows().len() == 1
        }
    })
    .await?;
    // what the oracle lets one write of it
    let written = [
        (0, "The lab's notes"),
        (3, "Read them  before -- not after"),
    ];
    for (col, text) in written {
        let r = ui.tables.documents.rows()[0].clone();
        if !r.editable[col] {
            return Err(format!("the document's column {col} cannot be edited"));
        }
        ui.tables.documents.edit(&r, col, text);
        until_async(text, || {
            let ui = ui.clone();
            async move {
                load(&ui).await;
                ui.tables.documents.rows()[0].cells[col] == text
            }
        })
        .await?;
    }
    ok(&ui, "save").await?;
    let mine = ok(&ui, "documents").await?;
    ok(&ui, "close --no-save").await?;
    eprintln!("tables: documents imported, listed, removed");

    // the oracle lists the same document
    let env = oracle_harness::env::Env::discover();
    if unsafe { libc::geteuid() } != 0 || !env.oracle_bin.exists() {
        eprintln!("tables: the oracle part is skipped (needs the oracle and root)");
        return Ok(());
    }
    let theirs = gtk::gio::spawn_blocking(move || -> Result<Value, String> {
        use oracle_harness::session::{Backend, LaunchOpts, Session};
        let s = Session::launch(&env, &Backend::Oracle, &LaunchOpts::default())?;
        let q = s.dir.join("work/docs.mar");
        std::fs::copy(&p, &q).map_err(|e| e.to_string())?;
        oracle_harness::session::chown_tree(&q, &env);
        s.ok(&format!("open {} --timeout=60", q.display()))?;
        Ok(s.ok("documents")?.json)
    })
    .await
    .map_err(|_| "the oracle job panicked".to_string())??;
    let strip = |v: &Value| json!(v["rows"]);
    if strip(&theirs) != strip(&mine) {
        return Err(format!("the oracle lists {theirs}, the GUI {mine}"));
    }
    eprintln!("tables: the oracle lists the document the GUI imported");
    Ok(())
}

fn main() {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("tables: skipped (no display; run under xvfb-run)");
        return;
    }
    let images = std::env::var("MRN_IMAGES")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/opt/oracle/images/share/marionnet"));
    if !images.join("filesystems").is_dir() {
        eprintln!("tables: skipped (no images; set MRN_IMAGES)");
        return;
    }
    std::env::set_var("MARIONNET_KERNELS_PATH", images.join("kernels"));
    std::env::set_var("MARIONNET_FILESYSTEMS_PATH", images.join("filesystems"));
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "cairo");
    }
    let dir = std::env::temp_dir().join(format!("mrn-gui-tables-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("MARIONNET_TMPDIR", &dir);
    let server = Arc::new(Server::new(State::new(Arc::new(Inventory::discover()))).unwrap());
    let outcome: Rc<RefCell<Option<R>>> = Rc::default();
    let out = outcome.clone();
    let d = dir.clone();
    let app = marionnet_gui::app::application(CoreLink::new(server), None, move |ui| {
        let (out, d) = (out.clone(), d.clone());
        glib::spawn_future_local(async move {
            let mut r = rows_come_and_go();
            if r.is_ok() {
                r = cells_and_menus(ui.clone(), d.clone()).await;
            }
            if r.is_ok() {
                r = a_person_at_a_table(ui.clone(), d.clone()).await;
            }
            if r.is_ok() {
                r = documents(ui.clone(), d).await;
            }
            *out.borrow_mut() = Some(r);
            ui.set_answer(Some("discard"));
            if let Some(app) = ui.window.application() {
                app.activate_action("quit", None);
            }
        });
    });
    glib::timeout_add_seconds_local_once(300, || {
        eprintln!("tables: the application did not end");
        std::process::exit(1);
    });
    let code = app.run_with_args(&["tables"]);
    let _ = std::fs::remove_dir_all(&dir);
    let outcome = outcome.borrow().clone();
    match outcome {
        Some(Ok(())) if i32::from(code) == 0 => eprintln!("tables: ok"),
        Some(Err(e)) => {
            eprintln!("tables: FAILED: {e}");
            std::process::exit(1);
        }
        other => {
            eprintln!("tables: FAILED: outcome {other:?}, exit code {code:?}");
            std::process::exit(1);
        }
    }
}
