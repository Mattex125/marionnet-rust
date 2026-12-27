// The inspector's parity checklist: every field of every kind is reachable; editing it
// writes the same model as the verb a script would send; invalid input shows the core's own
// refusal on the field. Interfaces, port and cable defects, a cable's kind likewise.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Own `main` (`harness = false`, GTK on one thread); skipped without a display or images
//! (MRN_IMAGES: the installed images, or the image skeleton in CI).

use adw::prelude::*;
use gtk::glib;
use marionnet_core::control::Server;
use marionnet_core::inventory::Inventory;
use marionnet_core::project::State;
use marionnet_core::registry::{self, FieldSpec, FieldType};
use marionnet_gui::link::CoreLink;
use marionnet_gui::ui::Ui;
use serde_json::Value;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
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

/// Select a component (or a cable) and wait for its inspector.
async fn inspect(ui: &Rc<Ui>, name: &str, cable: bool) -> R {
    if cable {
        ui.canvas.select_cable(Some(name));
    } else {
        ui.canvas.select(&[name]);
    }
    until(&format!("the inspector of {name}"), || {
        ui.inspector_ready(name)
    })
    .await
}

/// A valid value other than the current one, and an invalid one (if the type has one).
fn values(f: &FieldSpec, current: &str, choices: &[String]) -> (Option<String>, Option<String>) {
    match f.ty {
        FieldType::Text if f.key == "label" => (Some("a label".into()), None),
        FieldType::Text => (None, None), // the name: renamed separately
        FieldType::Int { min, max, step } => {
            let v = if current == min.to_string() {
                min + step
            } else {
                min
            };
            (
                (min != max).then(|| v.to_string()),
                Some((max + 1).to_string()),
            )
        }
        FieldType::Bool => (
            Some(if current == "true" { "false" } else { "true" }.into()),
            None,
        ),
        FieldType::Choice(_) => (
            choices.iter().find(|c| c.as_str() != current).cloned(),
            None,
        ),
        FieldType::Ipv4Network => (Some("10.0.42.0".into()), Some("not-a-network".into())),
        FieldType::Ipv6Cidr => (Some("fc00:42::1/64".into()), Some("fc00:::1/200".into())),
        FieldType::Ipv4Cidr => (Some("10.1.2.3/24".into()), Some("10.1.2.3/99".into())),
        FieldType::Script => (Some("echo from the inspector\n".into()), None),
    }
}

async fn field_of(ui: &Ui, name: &str, f: &FieldSpec) -> Result<String, String> {
    if f.ty == FieldType::Script {
        let r = ok(ui, &format!("rc-get {name} --field={}", f.key)).await?;
        return Ok(r["content"].as_str().unwrap_or_default().to_string());
    }
    let r = ok(ui, &format!("get {name}")).await?;
    Ok(r["fields"][&f.key].as_str().unwrap_or_default().to_string())
}

/// What `get` says, without the name and the random file names.
async fn model_of(ui: &Ui, name: &str) -> Result<Value, String> {
    let mut v = ok(ui, &format!("get {name}")).await?["fields"].clone();
    if let Some(m) = v.as_object_mut() {
        m.remove("name");
        m.retain(|k, _| !k.ends_with("_file"));
    }
    Ok(v)
}

async fn one_kind(ui: &Rc<Ui>, kind: &str) -> R {
    let d = registry::by_key(kind).ok_or("no descriptor")?;
    // A through the inspector, B through verbs, the same edits in the same order
    ok(ui, &format!("add {kind} A")).await?;
    ok(ui, &format!("add {kind} B")).await?;
    until("A on the canvas", || ui.canvas.model().node("A").is_some()).await?;
    inspect(ui, "A", false).await?;
    let keys = ui.inspector_keys();
    for f in &d.fields {
        if !keys.contains(&f.key) {
            return Err(format!(
                "{kind}: the field {} is not in the inspector",
                f.key
            ));
        }
    }
    // (the distribution first: by hand it brings the memory that it suggests)
    let (first, others): (Vec<_>, _) = d.fields.iter().partition(|f| f.key == "distrib");
    for f in first.into_iter().chain::<Vec<_>>(others) {
        let current = ui.inspector_value(&f.key).unwrap_or_default();
        let (good, bad) = values(f, &current, &ui.inspector_choices(&f.key));
        if let Some(v) = bad {
            // the core's refusal, inline
            let want = ui.link.request(format!("set A {} {v}", f.key)).await;
            if want["ok"] == true {
                // the channel accepts it, as the oracle's does (Q-40): the inspector refuses it
                // as the oracle's dialog would, and the model keeps its value
                ok(ui, &format!("set A {} {current}", f.key)).await?;
                inspect(ui, "A", false).await?;
                ui.inspector_edit(&f.key, &v).await;
                let mine = marionnet_gui::ui::validate(kind, &f.key, f.ty, &v);
                if mine.is_none() || ui.inspector_error(&f.key) != mine {
                    return Err(format!(
                        "{kind}.{}: {v} not refused by the inspector",
                        f.key
                    ));
                }
                if field_of(ui, "A", f).await? != current {
                    return Err(format!("{kind}.{}: {v} reached the model", f.key));
                }
                eprintln!("inspector: {kind}.{} = {v}: refused by the inspector (the channel takes it, Q-40)", f.key);
                inspect(ui, "A", false).await?;
                continue;
            }
            ui.inspector_edit(&f.key, &v).await;
            let got = ui.inspector_error(&f.key);
            if got.as_deref() != want["detail"].as_str() {
                return Err(format!(
                    "{kind}.{}: inline error {got:?}, the core says {}",
                    f.key, want["detail"]
                ));
            }
            inspect(ui, "A", false).await?;
        }
        let Some(v) = good else { continue };
        ui.inspector_edit(&f.key, &v).await;
        if let Some(e) = ui.inspector_error(&f.key) {
            return Err(format!("{kind}.{} = {v}: refused: {e}", f.key));
        }
        if field_of(ui, "A", f).await? != v {
            return Err(format!("{kind}.{}: {v} did not reach the model", f.key));
        }
        if f.ty == FieldType::Script {
            ok(
                ui,
                &format!("rc-set B --field={} {} --enable", f.key, v.trim_end()),
            )
            .await?;
        } else {
            ok(ui, &format!("set B {} {v}", f.key)).await?;
        }
        inspect(ui, "A", false).await?;
    }
    let (a, b) = (model_of(ui, "A").await?, model_of(ui, "B").await?);
    if a != b {
        return Err(format!("{kind}: the inspector wrote {a}, the verbs {b}"));
    }
    // an emptied label (not a request line: the empty value goes through)
    inspect(ui, "A", false).await?;
    ui.inspector_edit("label", "").await;
    let label = ok(ui, "get A label").await?["fields"]["label"].clone();
    if label != "" || ui.inspector_error("label").is_some() {
        return Err(format!(
            "{kind}: the label was not emptied: {label} {:?}",
            ui.inspector_error("label")
        ));
    }
    inspect(ui, "A", false).await?;
    // the name, last
    ui.inspector_edit("name", "A2").await;
    until("renamed A2", || ui.inspector_ready("A2")).await?;
    ok(ui, "del A2").await?;
    ok(ui, "del B").await?;
    until("an empty canvas", || ui.canvas.model().nodes.is_empty()).await
}

async fn interfaces_and_defects(ui: &Rc<Ui>) -> R {
    ok(ui, "add machine M").await?;
    ok(ui, "add switch S").await?;
    ok(ui, "connect K M:eth0 S:port1").await?;
    until("K on the canvas", || !ui.canvas.model().cables.is_empty()).await?;
    inspect(ui, "M", false).await?;
    // an address, and a wrong one
    ui.inspector_edit("ifconfig:eth0:ipv4-address", "10.1.2.3/24")
        .await;
    let r = ok(ui, "ifconfig M").await?;
    if r["rows"][0]["children"][0]["fields"]["IPv4 address"] != "10.1.2.3/24" {
        return Err(format!("the address did not reach the model: {r}"));
    }
    inspect(ui, "M", false).await?;
    let want = ui
        .link
        .request("ifconfig-set M eth0 ipv4-address 999.1.1.1/24")
        .await;
    ui.inspector_edit("ifconfig:eth0:ipv4-address", "999.1.1.1/24")
        .await;
    if ui.inspector_error("ifconfig:eth0:ipv4-address").as_deref() != want["detail"].as_str() {
        return Err(format!(
            "interfaces: inline error {:?}, the core says {}",
            ui.inspector_error("ifconfig:eth0:ipv4-address"),
            want["detail"]
        ));
    }
    // an IPv6 address that the model takes and a guest does not: said, until it is a whole one
    for (address, said) in [
        ("2001:db8:1:10/64", "not a whole address"),
        ("2001:db8:1::10", "has no length"),
        ("2001:db8:1::10/64", ""),
    ] {
        inspect(ui, "M", false).await?;
        ui.inspector_edit("ifconfig:eth0:ipv6-address", address)
            .await;
        ui.canvas.select(&[]);
        until("no inspector", || !ui.inspector_ready("M")).await?;
        inspect(ui, "M", false).await?;
        let shown = ui.inspector_value("ifconfig:eth0:ipv6-address");
        let note = ui.inspector_note("ifconfig:eth0:ipv6-address");
        let right = match &note {
            Some(n) => !said.is_empty() && n.contains(said),
            None => said.is_empty(),
        };
        if shown.as_deref() != Some(address) || !right {
            return Err(format!("the address {address}: {shown:?}, {note:?}"));
        }
    }
    // a port defect
    inspect(ui, "M", false).await?;
    ui.inspector_edit("defects:eth0:inward:loss", "12.5").await;
    let r = ok(ui, "defects M").await?;
    if r["rows"][0]["children"][0]["children"][0]["fields"]["Loss %"] != "12.5" {
        return Err(format!("the defect did not reach the model: {r}"));
    }
    // a cable: its label, its kind, its defects
    inspect(ui, "K", true).await?;
    for k in ["name", "label", "crossover", "defects::leftward:loss"] {
        if !ui.inspector_keys().iter().any(|x| x == k) {
            return Err(format!("the cable's {k} is not in the inspector"));
        }
    }
    ui.inspector_edit("label", "uplink").await;
    inspect(ui, "K", true).await?;
    ui.inspector_edit("crossover", "true").await;
    until("K made again as a crossover cable", || {
        ui.canvas
            .model()
            .cables
            .iter()
            .any(|c| c.name == "K" && c.crossover)
    })
    .await?;
    let g = ok(ui, "get K").await?;
    if g["fields"]["label"] != "uplink" || g["fields"]["crossover"] != "true" {
        return Err(format!("the cable: {g}"));
    }
    inspect(ui, "K", true).await?;
    ui.inspector_edit("defects::rightward:duplication", "3")
        .await;
    let r = ok(ui, "defects K").await?;
    let dup = r["rows"][0]["children"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|d| d["fields"]["Type"] == "rightward")
        .map(|d| d["fields"]["Duplication %"].clone());
    if dup != Some(Value::from("3")) {
        return Err(format!("the cable's defect: {r}"));
    }
    Ok(())
}

/// What a script changes is shown in the fields that are there, and what a person is writing in
/// others stays.
async fn a_script_and_a_person(ui: &Rc<Ui>) -> R {
    ok(ui, "add machine P").await?;
    until("P on the canvas", || ui.canvas.model().node("P").is_some()).await?;
    inspect(ui, "P", false).await?;
    let shows = |key: &str, text: &str| ui.inspector_value(key).as_deref() == Some(text);
    let written = [
        ("label", "half a lab"),
        ("ifconfig:eth0:ipv4-gateway", "10.7."),
    ];
    for (key, text) in written {
        ui.inspector_write(key, text);
    }
    for l in [
        "set P memory 96",
        "rc-set P --field=rc_config by a script --enable",
        "ifconfig-set P eth0 ipv4-address 10.7.0.1/24",
        "defects-set P eth0 inward loss 9",
    ] {
        ok(ui, l).await?;
    }
    until("what the script changed", || {
        shows("memory", "96")
            && shows("rc_config", "by a script")
            && shows("ifconfig:eth0:ipv4-address", "10.7.0.1/24")
            && shows("defects:eth0:inward:loss", "9")
    })
    .await?;
    for (key, text) in written {
        if !shows(key, text) {
            let now = ui.inspector_value(key);
            return Err(format!("{key}: {text:?} was being written, now {now:?}"));
        }
    }
    // (what a script gives to a field where a person is writing does not take the person's away)
    ok(ui, "set P label theirs").await?;
    ok(ui, "set P port_no 2").await?;
    until("the interfaces of the new port", || {
        let keys = ui.inspector_keys();
        keys.iter().any(|k| k == "ifconfig:eth1:ipv4-address")
    })
    .await?;
    if !shows("label", "half a lab") || !shows("port_no", "2") {
        let now = ui.inspector_value("label");
        return Err(format!("the label being written is now {now:?}"));
    }
    ui.inspector_edit("label", "mine").await;
    if ok(ui, "get P label").await?["fields"]["label"] != "mine" {
        return Err("the label written at last did not reach the model".into());
    }
    ok(ui, "del P").await?;
    Ok(())
}

/// Another distribution brings the memory that it suggests, where the machine has less; and it is
/// said.
async fn a_distribution_brings_its_memory(ui: &Rc<Ui>) -> R {
    ok(ui, "add machine D").await?;
    until("D on the canvas", || ui.canvas.model().node("D").is_some()).await?;
    inspect(ui, "D", false).await?;
    let inv = ui.link.server().installed();
    let suggests = |d: &str| inv.machine.memory_suggested_of(d).unwrap_or(0);
    let mut all = inv.machine.epithets();
    all.sort_by_key(|d| suggests(d));
    let (Some(least), Some(most)) = (all.first(), all.last()) else {
        return Err("no distribution".into());
    };
    let (low, high) = (suggests(least), suggests(most));
    if low >= high {
        return Err(format!("the distributions suggest the same: {all:?}"));
    }
    let now = || ui.inspector_value("memory").unwrap_or_default();
    ui.inspector_edit("distrib", least).await;
    ui.inspector_edit("memory", &low.max(8).to_string()).await;
    let said = ui.toasts_shown().len();
    ui.inspector_edit("distrib", most).await;
    let toasts = ui.toasts_shown().split_off(said);
    if now() != high.to_string() || !toasts.iter().any(|t| t.contains(&format!("{high} MiB"))) {
        return Err(format!("{least} to {most}: {} MiB, {toasts:?}", now()));
    }
    // it does not go back down, and what a person writes stays
    ui.inspector_edit("distrib", least).await;
    if now() != high.to_string() {
        return Err(format!("{most} to {least}: {} MiB", now()));
    }
    ui.inspector_edit("memory", "8").await;
    if now() != "8" || ui.toasts_shown().len() != said + 1 {
        return Err(format!("8 MiB written: {}, {:?}", now(), ui.toasts_shown()));
    }
    ok(ui, "del D").await?;
    Ok(())
}

/// Another name, or the other kind: the cable keeps the rest, and stays unplugged if it was.
async fn a_cable_keeps_what_it_has(ui: &Rc<Ui>) -> R {
    for l in [
        "set K label uplink",
        "defects-set K leftward loss 4",
        "defects-set K rightward maximum-delay-ms 30",
        "suspend K",
    ] {
        ok(ui, l).await?;
    }
    let all = |name: String| async move {
        let mut fields = ok(ui, &format!("get {name}")).await?["fields"].clone();
        let rows = ok(ui, &format!("defects {name}")).await?["rows"][0]["children"].clone();
        let state = ok(ui, &format!("can {name}")).await?;
        for k in ["name", "crossover"] {
            fields.as_object_mut().and_then(|m| m.remove(k));
        }
        Ok::<_, String>(serde_json::json!([
            fields,
            rows,
            state["state"],
            state["can"]
        ]))
    };
    // what can be done with it says whether it is plugged in
    let can = |name: &'static str, what: &'static str| async move {
        for _ in 0..100 {
            let now = ok(ui, &format!("can {name}")).await?["can"].to_string();
            if now.contains(what) {
                return Ok(());
            }
            glib::timeout_future(Duration::from_millis(30)).await;
        }
        Err(format!("{name} cannot be told to {what}"))
    };
    can("K", "resume").await?;
    let before = all("K".into()).await?;
    let mut name = "K";
    for (key, value) in [("name", "K2"), ("crossover", "false"), ("name", "K")] {
        until("the cable on the canvas", || {
            let model = ui.canvas.model();
            model.cables.iter().any(|c| c.name == name)
        })
        .await?;
        inspect(ui, name, true).await?;
        ui.inspector_edit(key, value).await;
        if key == "name" {
            name = value;
        }
        let now = all(name.into()).await?;
        if now != before {
            return Err(format!(
                "{key} = {value}: the cable was {before}, now {now}"
            ));
        }
        until("the cable still shown", || ui.inspector_ready(name)).await?;
    }
    // plugged in, and renamed while a change of its defects takes it out for a moment
    ok(ui, "resume K").await?;
    can("K", "suspend").await?;
    for (loss, new) in [("5", "K3"), ("6", "K")] {
        inspect(ui, name, true).await?;
        ok(ui, &format!("defects-set {name} leftward loss {loss}")).await?;
        ui.inspector_edit("name", new).await;
        name = new;
        glib::timeout_future(Duration::from_millis(700)).await;
        can(name, "suspend").await?;
    }
    Ok(())
}

/// The IPv6 of a NAT bridge can be changed where the computer has some (`uplink`: a file, for
/// the stand-in of the host script), its address and announcement once it is asked for.
async fn ipv6_of_a_nat_bridge(ui: &Rc<Ui>, uplink: &Path) -> R {
    ok(ui, "add nat_bridge N").await?;
    until("N on the canvas", || ui.canvas.model().node("N").is_some()).await?;
    for (has, asked) in [(false, false), (false, true), (true, false), (true, true)] {
        if has {
            std::fs::write(uplink, "").map_err(|e| e.to_string())?;
        }
        ok(ui, &format!("set N ipv6_enabled {asked}")).await?;
        ui.canvas.select(&[]);
        until("no inspector", || !ui.inspector_ready("N")).await?;
        inspect(ui, "N", false).await?;
        for (key, want) in [
            ("dhcp_enabled", true),
            ("ipv6_enabled", has),
            ("ipv6_address", has && asked),
            ("radvd_enabled", has && asked),
        ] {
            if ui.inspector_can_change(key) != want {
                return Err(format!(
                    "a computer with IPv6: {has}, asked for: {asked}: {key} can be changed: {}",
                    !want
                ));
            }
        }
    }
    ok(ui, "del N").await?;
    Ok(())
}

async fn scenario(ui: Rc<Ui>, dir: PathBuf) -> R {
    let r = ui
        .link
        .request(format!("new {}", dir.join("insp.mar").display()))
        .await;
    if r["ok"] != true {
        return Err(format!("new: {r}"));
    }
    until("the project", || ui.project().active).await?;
    for d in registry::all() {
        one_kind(&ui, d.key)
            .await
            .map_err(|e| format!("{}: {e}", d.key))?;
        eprintln!(
            "inspector: {} — every field reachable, same model as the verbs",
            d.key
        );
    }
    ipv6_of_a_nat_bridge(&ui, &dir.join("uplink")).await?;
    eprintln!("inspector: the IPv6 of a NAT bridge, on a computer with IPv6 and without");
    interfaces_and_defects(&ui).await?;
    eprintln!("inspector: interfaces, port and cable defects, cable kind");
    a_cable_keeps_what_it_has(&ui).await?;
    eprintln!("inspector: a cable under another name, or of the other kind, keeps the rest");
    a_script_and_a_person(&ui).await?;
    eprintln!("inspector: what a script changes is shown, what is being written stays");
    a_distribution_brings_its_memory(&ui).await?;
    eprintln!("inspector: another distribution brings the memory that it suggests");
    if let Ok(path) = std::env::var("MRN_GUI_SHOT") {
        inspect(&ui, "M", false).await?;
        glib::timeout_future(Duration::from_millis(500)).await;
        let _ = std::process::Command::new("import")
            .args(["-window", "root", &path])
            .status();
    }
    Ok(())
}

fn main() {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("inspector: skipped (no display; run under xvfb-run)");
        return;
    }
    let images = std::env::var("MRN_IMAGES")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/opt/oracle/images/share/marionnet"));
    if !images.join("filesystems").is_dir() {
        eprintln!("inspector: skipped (no images; set MRN_IMAGES, e.g. to the image skeleton)");
        return;
    }
    std::env::set_var("MARIONNET_KERNELS_PATH", images.join("kernels"));
    std::env::set_var("MARIONNET_FILESYSTEMS_PATH", images.join("filesystems"));
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "cairo");
    }
    let dir = std::env::temp_dir().join(format!("mrn-gui-inspector-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("MARIONNET_TMPDIR", &dir);
    // the host script, as far as the inspector asks: does the computer have an IPv6 connection?
    let host = dir.join("natbridge.sh");
    let answer = "#!/bin/sh\n[ -e \"${0%/*}/uplink\" ] && u=true || u=false\n\
                  echo \"{\\\"ok\\\":true,\\\"uplink\\\":$u}\"\n";
    std::fs::write(&host, answer).unwrap();
    std::fs::set_permissions(&host, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::env::set_var("MARIONNET_NATBRIDGE_SCRIPT", &host);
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
    glib::timeout_add_seconds_local_once(300, || {
        eprintln!("inspector: the application did not end");
        std::process::exit(1);
    });
    let code = app.run_with_args(&["inspector"]);
    let _ = std::fs::remove_dir_all(&dir);
    let outcome = outcome.borrow().clone();
    match outcome {
        Some(Ok(())) if i32::from(code) == 0 => eprintln!("inspector: ok"),
        Some(Err(e)) => {
            eprintln!("inspector: FAILED: {e}");
            std::process::exit(1);
        }
        other => {
            eprintln!("inspector: FAILED: outcome {other:?}, exit code {code:?}");
            std::process::exit(1);
        }
    }
}
