// Startup scripts and templates: snippets inserted in the editors reach the project as the
// oracle reads it; a template saved from a component makes, in another project, a component
// with the same settings, scripts and interfaces.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Own `main` (`harness = false`); skipped without a display or images. The oracle part runs
//! as root with the oracle installed.

use adw::prelude::*;
use gtk::glib;
use marionnet_core::control::Server;
use marionnet_core::inventory::Inventory;
use marionnet_core::project::State;
use marionnet_gui::link::CoreLink;
use marionnet_gui::ui::Ui;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

type R = Result<(), String>;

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

async fn ok(ui: &Ui, line: &str) -> Result<Value, String> {
    let r = ui.link.request(line.to_string()).await;
    if r["ok"] == true {
        Ok(r)
    } else {
        Err(format!("{line}: {r}"))
    }
}

fn act(ui: &Ui, action: &str, p: &str) {
    WidgetExt::activate_action(&ui.window, action, Some(&p.to_variant()))
        .unwrap_or_else(|e| panic!("{action}: {e}"));
}

async fn inspect(ui: &Rc<Ui>, name: &str) -> R {
    ui.canvas.select(&[name]);
    until(&format!("the inspector of {name}"), || {
        ui.inspector_ready(name)
    })
    .await
}

/// The scripts as `rc-get` says them.
async fn scripts(ui: &Ui, node: &str, fields: &[&str]) -> Result<Value, String> {
    let mut m = serde_json::Map::new();
    for f in fields {
        let r = ok(ui, &format!("rc-get {node} --field={f}")).await?;
        m.insert(
            f.to_string(),
            json!({"enabled": r["enabled"], "content": r["content"]}),
        );
    }
    Ok(Value::Object(m))
}

/// A component's settings: fields (name and file names aside), scripts, interfaces (MACs
/// aside).
async fn settings(ui: &Ui, node: &str) -> Result<Value, String> {
    let mut f = ok(ui, &format!("get {node}")).await?["fields"].clone();
    if let Some(m) = f.as_object_mut() {
        m.remove("name");
        m.retain(|k, _| !k.ends_with("_file"));
    }
    let mut ports = ok(ui, &format!("ifconfig {node}")).await?["rows"][0]["children"].clone();
    for p in ports.as_array_mut().into_iter().flatten() {
        if let Some(m) = p["fields"].as_object_mut() {
            m.remove("MAC address");
        }
    }
    Ok(json!({"fields": f, "scripts": scripts(ui, node, &["rc_config"]).await?, "ports": ports}))
}

/// The first `T` under `w` (itself included) that `is` says.
fn find<T: IsA<gtk::Widget>>(w: &gtk::Widget, is: &dyn Fn(&T) -> bool) -> Option<T> {
    if let Some(it) = w.downcast_ref::<T>().filter(|t| is(t)) {
        return Some(it.clone());
    }
    let children = std::iter::successors(w.first_child(), |c| c.next_sibling());
    children.into_iter().find_map(|c| find(&c, is))
}

/// In the editor of a script Ctrl+Z takes back what the menu of the snippets has added, and then
/// what was written before.
async fn a_snippet_is_taken_back(ui: &Rc<Ui>) -> R {
    inspect(ui, "m1").await?;
    let script = |r: &adw::ActionRow| r.title() == "Startup configuration";
    let row = find(ui.window.upcast_ref(), &script).ok_or("no row of the startup script")?;
    ActionRowExt::activate(&row);
    until("the editor", || ui.window.visible_dialog().is_some()).await?;
    let editor = ui.window.visible_dialog().ok_or("no editor")?;
    let view = find(editor.upcast_ref(), &|_: &gtk::TextView| true).ok_or("nowhere to write")?;
    let buffer = view.buffer();
    let now = || {
        let all = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
        all.to_string()
    };
    let before = now();
    buffer.begin_user_action();
    buffer.insert(&mut buffer.end_iter(), "echo mine\n");
    buffer.end_user_action();
    let mine = now();
    let snippet = marionnet_gui::snippets::by_id("start-apache").ok_or("no snippet")?;
    let entry = |b: &gtk::Button| b.label().is_some_and(|l| l == snippet.title);
    let entry = find(editor.upcast_ref(), &entry).ok_or("not in the menu")?;
    entry.emit_clicked();
    if !now().starts_with(&mine) || !now().contains(snippet.text.trim()) {
        return Err(format!("after the snippet: {}", now()));
    }
    for expected in [mine, before] {
        buffer.undo();
        if now() != expected {
            return Err(format!("taken back to {:?}, not {expected:?}", now()));
        }
    }
    until("the editor closed", || match ui.window.visible_dialog() {
        Some(d) => {
            d.close();
            false
        }
        None => true,
    })
    .await
}

async fn snippets_reach_the_project(ui: Rc<Ui>, dir: PathBuf) -> Result<(PathBuf, Value), String> {
    let p = dir.join("scripts.mar");
    ok(&ui, &format!("new {}", p.display())).await?;
    for l in ["add machine m1", "add router r1", "add switch s1"] {
        ok(&ui, l).await?;
    }
    until("on the canvas", || ui.canvas.model().nodes.len() == 3).await?;
    inspect(&ui, "m1").await?;
    ui.inspector_insert_snippet("rc_config", "ipv4-forwarding")
        .await;
    inspect(&ui, "m1").await?;
    ui.inspector_insert_snippet("rc_config", "start-ssh").await;
    inspect(&ui, "r1").await?;
    // the configuration starts from the oracle's template: the snippet goes after it
    let rip_before = ok(&ui, "rc-get r1 --field=quagga_rip").await?["content"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    ui.inspector_insert_snippet("quagga_rip", "rip-network")
        .await;
    inspect(&ui, "s1").await?;
    ui.inspector_insert_snippet("rc_config", "switch-vlan")
        .await;
    let want_m1 = format!(
        "{}{}",
        marionnet_gui::snippets::by_id("ipv4-forwarding")
            .ok_or("no snippet")?
            .text,
        marionnet_gui::snippets::by_id("start-ssh")
            .ok_or("no snippet")?
            .text
    );
    let got = ok(&ui, "rc-get m1").await?;
    if got["content"] != want_m1.as_str() || got["enabled"] != true {
        return Err(format!("m1's startup script: {got}"));
    }
    let rip = ok(&ui, "rc-get r1 --field=quagga_rip").await?;
    let want_rip = marionnet_gui::snippets::insert(
        &rip_before,
        &marionnet_gui::snippets::by_id("rip-network").ok_or("no snippet")?,
    );
    if rip["content"] != want_rip.as_str() || rip["enabled"] != true {
        return Err(format!("r1's RIP configuration: {rip}"));
    }
    ok(&ui, "save").await?;
    let mine = json!({
        "m1": scripts(&ui, "m1", &["rc_config"]).await?,
        "r1": scripts(&ui, "r1", &["rc_config_unix", "quagga_rip", "quagga_zebra"]).await?,
        "s1": scripts(&ui, "s1", &["rc_config"]).await?,
    });
    a_snippet_is_taken_back(&ui).await?;
    ok(&ui, "close --no-save").await?;
    eprintln!("presets: snippets inserted in the editors reach the scripts");
    Ok((p, mine))
}

async fn the_oracle_reads_them(p: PathBuf, mine: Value) -> R {
    let env = oracle_harness::env::Env::discover();
    if unsafe { libc::geteuid() } != 0 || !env.oracle_bin.exists() {
        eprintln!("presets: the oracle part is skipped (needs the oracle and root)");
        return Ok(());
    }
    let theirs = gtk::gio::spawn_blocking(move || -> Result<Value, String> {
        use oracle_harness::session::{Backend, LaunchOpts, Session};
        let s = Session::launch(&env, &Backend::Oracle, &LaunchOpts::default())?;
        let q = s.dir.join("work/scripts.mar");
        std::fs::copy(&p, &q).map_err(|e| e.to_string())?;
        oracle_harness::session::chown_tree(&q, &env);
        s.ok(&format!("open {} --timeout=60", q.display()))?;
        let get = |node: &str, fields: &[&str]| -> Result<Value, String> {
            let mut m = serde_json::Map::new();
            for f in fields {
                let r = s.ok(&format!("rc-get {node} --field={f}"))?.json;
                m.insert(
                    f.to_string(),
                    json!({"enabled": r["enabled"], "content": r["content"]}),
                );
            }
            Ok(Value::Object(m))
        };
        Ok(json!({
            "m1": get("m1", &["rc_config"])?,
            "r1": get("r1", &["rc_config_unix", "quagga_rip", "quagga_zebra"])?,
            "s1": get("s1", &["rc_config"])?,
        }))
    })
    .await
    .map_err(|_| "the oracle job panicked".to_string())??;
    if theirs != mine {
        return Err(format!("the oracle reads {theirs}, the GUI wrote {mine}"));
    }
    eprintln!("presets: the oracle reads the scripts identically");
    Ok(())
}

async fn template_round_trip(ui: Rc<Ui>, dir: PathBuf) -> R {
    let a = dir.join("a.mar");
    ok(&ui, &format!("new {}", a.display())).await?;
    for l in [
        "add machine m1 --ports=2",
        "set m1 memory 128",
        "set m1 console_no 2",
        "set m1 label web",
        "ifconfig-set m1 eth0 mtu 1400",
        "ifconfig-set m1 eth1 ipv4-address 10.0.5.1/24",
    ] {
        ok(&ui, l).await?;
    }
    until("m1 on the canvas", || {
        ui.canvas.model().node("m1").is_some()
    })
    .await?;
    inspect(&ui, "m1").await?;
    ui.inspector_insert_snippet("rc_config", "start-apache")
        .await;
    let want = settings(&ui, "m1").await?;
    act(&ui, "win.template-save-at", "m1 web server");
    until("the template in the dock", || {
        ui.templates_shown().contains(&"web server".to_string())
    })
    .await?;
    ok(&ui, "close --no-save").await?;

    // another project: a component from the template
    let b = dir.join("b.mar");
    ok(&ui, &format!("new {}", b.display())).await?;
    until("the new project", || ui.canvas.model().nodes.is_empty()).await?;
    act(&ui, "win.template-add-at", "web server 200 120");
    until("a component from the template", || {
        ui.canvas.model().nodes.len() == 1
    })
    .await?;
    let name = ui.canvas.model().nodes[0].name.clone();
    let got = settings(&ui, &name).await?;
    if got != want {
        return Err(format!("from the template: {got}\nthe original: {want}"));
    }
    if ui.canvas.model().nodes[0].pos != (200.0, 120.0) {
        return Err("not where it was put".into());
    }
    act(&ui, "win.template-delete", "web server");
    until("the template deleted", || ui.templates_shown().is_empty()).await?;
    ok(&ui, "close --no-save").await?;
    eprintln!("presets: a template saved in one project makes the same component in another");
    Ok(())
}

/// A template says more than this computer can give: the component is made all the same, with
/// the rest, and what is missing is told. And however long its name is, the dock stays as wide.
async fn a_template_of_elsewhere(ui: Rc<Ui>, dir: PathBuf) -> R {
    ok(&ui, &format!("new {}", dir.join("c.mar").display())).await?;
    for l in ["add machine m1", "set m1 memory 96", "set m1 label web"] {
        ok(&ui, l).await?;
    }
    until("m1 on the canvas", || {
        ui.canvas.model().node("m1").is_some()
    })
    .await?;
    // the side panel slides in and out
    let settled = || async {
        let (mut width, mut since) = (0, Instant::now());
        while since.elapsed() < Duration::from_millis(500) {
            glib::timeout_future(Duration::from_millis(20)).await;
            let now = ui.canvas.area.width();
            if now != width || !ui.canvas.model().selection.is_empty() {
                (width, since) = (now, Instant::now());
                ui.canvas.select(&[]);
            }
        }
        width
    };
    let width = settled().await;
    let long = "a web server with a very long name, for the third exercise of the exam";
    ui.save_template("m1", long).await;
    let now = settled().await;
    if now != width {
        return Err(format!("the canvas was {width} wide, and is {now}"));
    }
    // the same, from a computer with another filesystem
    let mut templates = std::fs::read_dir(dir.join("templates")).map_err(|e| e.to_string())?;
    let file = templates.next().ok_or("no template")?;
    let file = file.map_err(|e| e.to_string())?.path();
    let said = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
    let field = ok(&ui, "get m1 distrib").await?["fields"]["distrib"].clone();
    let field = field.as_str().unwrap_or_default().to_string();
    let other = said.replace(&format!("{field:?}"), "\"of-elsewhere\"");
    if other == said {
        return Err(format!("the template does not say {field:?}: {said}"));
    }
    std::fs::write(&file, other).map_err(|e| e.to_string())?;
    act(&ui, "win.template-add-at", &format!("{long} 200 120"));
    until("a component from the template", || {
        ui.canvas.model().nodes.len() == 2
    })
    .await?;
    let nodes = ui.canvas.model().nodes.clone();
    let made = nodes
        .iter()
        .find(|n| n.name != "m1")
        .ok_or("no component")?;
    let fields = ok(&ui, &format!("get {}", made.name)).await?["fields"].clone();
    if fields["memory"] != "96" || fields["label"] != "web" || fields["distrib"] != field.as_str() {
        return Err(format!("made from the template: {fields}"));
    }
    let told = |t: &String| t.contains("not all that the template says") && t.contains("elsewhere");
    until("what could not be given", || {
        ui.toasts_shown().iter().any(told)
    })
    .await
    .map_err(|e| format!("{e}: {:?}", ui.toasts_shown()))?;
    ok(&ui, "close --no-save").await?;
    eprintln!("presets: a template that asks for what is not here gives the rest, and says it");
    Ok(())
}

fn main() {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("presets: skipped (no display; run under xvfb-run)");
        return;
    }
    let images = std::env::var("MRN_IMAGES")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/opt/oracle/images/share/marionnet"));
    if !images.join("filesystems").is_dir() {
        eprintln!("presets: skipped (no images; set MRN_IMAGES)");
        return;
    }
    std::env::set_var("MARIONNET_KERNELS_PATH", images.join("kernels"));
    std::env::set_var("MARIONNET_FILESYSTEMS_PATH", images.join("filesystems"));
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "cairo");
    }
    let dir = std::env::temp_dir().join(format!("mrn-gui-presets-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("MARIONNET_TMPDIR", &dir);
    std::env::set_var("MARIONNET_TEMPLATES_DIR", dir.join("templates"));
    let server = Arc::new(Server::new(State::new(Arc::new(Inventory::discover()))).unwrap());
    let outcome: Rc<RefCell<Option<R>>> = Rc::default();
    let out = outcome.clone();
    let d = dir.clone();
    let app = marionnet_gui::app::application(CoreLink::new(server), None, move |ui| {
        let (out, d) = (out.clone(), d.clone());
        glib::spawn_future_local(async move {
            let r = async {
                let (p, mine) = snippets_reach_the_project(ui.clone(), d.clone()).await?;
                the_oracle_reads_them(p, mine).await?;
                template_round_trip(ui.clone(), d.clone()).await?;
                a_template_of_elsewhere(ui.clone(), d).await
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
        eprintln!("presets: the application did not end");
        std::process::exit(1);
    });
    let code = app.run_with_args(&["presets"]);
    let _ = std::fs::remove_dir_all(&dir);
    let outcome = outcome.borrow().clone();
    match outcome {
        Some(Ok(())) if i32::from(code) == 0 => eprintln!("presets: ok"),
        Some(Err(e)) => {
            eprintln!("presets: FAILED: {e}");
            std::process::exit(1);
        }
        other => {
            eprintln!("presets: FAILED: outcome {other:?}, exit code {code:?}");
            std::process::exit(1);
        }
    }
}
