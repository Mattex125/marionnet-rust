// The window, built for real under a display, driven through its actions.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! GTK wants one thread: this test has its own `main` (`harness = false`). Without a display
//! it is skipped; CI runs it under `xvfb-run` with `GDK_BACKEND=x11 GSK_RENDERER=cairo`.
//! Nothing is compared with pixels: the assertions are on what the window knows (fed by the
//! core's events) and on the files the actions write.

use adw::prelude::*;
use gtk::glib;
use marionnet_core::control::Server;
use marionnet_core::inventory::{Filesystem, Inventory};
use marionnet_core::model::Kind;
use marionnet_core::project::State;
use marionnet_gui::link::CoreLink;
use marionnet_gui::ui::Ui;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Pump the main loop until `cond` holds (bounded).
async fn until(what: &str, cond: impl Fn() -> bool) -> Result<(), String> {
    for _ in 0..500 {
        if cond() {
            return Ok(());
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    Err(format!("timed out waiting for: {what}"))
}

fn activate(ui: &Ui, action: &str, path: Option<&Path>) {
    let p = path.map(|p| p.display().to_string().to_variant());
    WidgetExt::activate_action(&ui.window, action, p.as_ref())
        .unwrap_or_else(|e| panic!("{action}: {e}"));
}

fn names(ui: &Ui) -> Vec<String> {
    ui.components().into_iter().map(|c| c.name).collect()
}

/// A project made on a computer with images: a machine and a switch.
fn project_with_a_machine(file: &Path) {
    let mut inv = Inventory::default();
    inv.machine.default_filesystem = Some("there".into());
    inv.machine.kernels = vec!["there".into()];
    inv.machine.filesystems = vec![Filesystem {
        epithet: "there".into(),
        supported_kernels: vec!["there".into()],
        ..Default::default()
    }];
    let mut st = State::new(Arc::new(inv));
    st.new_project(file);
    st.net.new_node(Kind::Machine, "m1", None).unwrap();
    st.net.new_node(Kind::Switch, "s1", None).unwrap();
    st.save_project(None).unwrap_or_else(|e| panic!("{}", e.0));
    st.close();
}

async fn scenario(ui: Rc<Ui>, dir: PathBuf) -> Result<(), String> {
    let (p1, p2, p3) = (
        dir.join("one.mar"),
        dir.join("two.mar"),
        dir.join("three.mar"),
    );

    // every action of the window exists; those needing a project are disabled without one
    for a in [
        "new",
        "new-at",
        "open",
        "open-at",
        "save",
        "save-as",
        "save-as-at",
        "copy-to",
        "copy-to-at",
        "close-project",
        "start-all",
        "stop-all",
        "poweroff-all",
    ] {
        if ui.window.lookup_action(a).is_none() {
            return Err(format!("no action win.{a}"));
        }
    }
    for a in ["save", "close-project", "start-all"] {
        if ui.window.lookup_action(a).is_some_and(|x| x.is_enabled()) {
            return Err(format!("win.{a} is enabled without a project"));
        }
    }

    // new project, a component added behind the window's back (another client)
    activate(&ui, "win.new-at", Some(&p1));
    until("a new project", || {
        let p = ui.project();
        p.active && p.file.as_deref() == Some(&p1)
    })
    .await?;
    let r = ui.link.request("add switch s1").await;
    if r["ok"] != true {
        return Err(format!("add: {r}"));
    }
    until("s1 listed from the events", || names(&ui) == ["s1"]).await?;
    until("unsaved changes in the title", || {
        ui.window.title().is_some_and(|t| t.starts_with('•'))
    })
    .await?;

    // save, save as, copy to
    activate(&ui, "win.save", None);
    until("saved", || ui.project().saved).await?;
    if ui.window.title().is_some_and(|t| t.starts_with('•')) {
        return Err("the title still says unsaved".into());
    }
    activate(&ui, "win.save-as-at", Some(&p2));
    until("saved as two.mar", || {
        ui.project().file.as_deref() == Some(&p2) && p2.exists()
    })
    .await?;
    activate(&ui, "win.copy-to-at", Some(&p3));
    until("copied to three.mar", || p3.exists()).await?;
    if ui.project().file.as_deref() != Some(&p2) {
        return Err("copy-to changed the project's name".into());
    }

    // a notification of the core becomes a toast
    ui.link
        .with_state(|st| {
            st.notes
                .push("warning", "Something to know", "body", vec![])
        })
        .await;
    until("the toast", || {
        ui.toasts_shown().iter().any(|t| t == "Something to know")
    })
    .await?;

    if ui.window.visible_dialog().is_some() {
        return Err("a notification that loses nothing opened a dialog".into());
    }

    // a project that loses something on this computer (here no image is installed) says so in
    // a dialog, before it can be saved
    let lossy = dir.join("lossy.mar");
    project_with_a_machine(&lossy);
    ui.set_answer(None);
    activate(&ui, "win.open-at", Some(&lossy));
    until("what the project lost, in a dialog", || {
        ui.window.visible_dialog().is_some()
    })
    .await?;
    until("its switch alone, behind the dialog", || {
        names(&ui) == ["s1"]
    })
    .await?;
    if let Ok(out) = std::env::var("MRN_SMOKE_SHOT") {
        glib::timeout_future(Duration::from_millis(900)).await;
        let _ = std::process::Command::new("import")
            .args(["-window", "root", &out])
            .status();
    }
    // (libadwaita 1.5 ignores a close while the dialog is still appearing)
    until("the dialog closed", || match ui.window.visible_dialog() {
        Some(d) => {
            d.close();
            false
        }
        None => true,
    })
    .await?;
    activate(&ui, "win.open-at", Some(&p2));
    until("two.mar again", || {
        ui.project().active && ui.project().file.as_deref() == Some(&p2) && names(&ui) == ["s1"]
    })
    .await?;

    // unsaved changes discarded at close, the saved project reopened
    let r = ui.link.request("add hub h1").await;
    if r["ok"] != true {
        return Err(format!("add: {r}"));
    }
    until("h1 listed", || names(&ui).len() == 2).await?;
    ui.set_answer(Some("discard"));
    activate(&ui, "win.close-project", None);
    until("closed", || !ui.project().active).await?;
    until("nothing listed", || names(&ui).is_empty()).await?;
    activate(&ui, "win.open-at", Some(&p2));
    until("two.mar reopened with s1 only", || {
        ui.project().active && names(&ui) == ["s1"]
    })
    .await?;

    // opening another project with unsaved changes: cancel keeps everything
    let _ = ui.link.request("add hub h2").await;
    until("h2 listed", || names(&ui).len() == 2).await?;
    ui.set_answer(Some("cancel"));
    activate(&ui, "win.open-at", Some(&p3));
    glib::timeout_future(Duration::from_millis(300)).await;
    if ui.project().file.as_deref() != Some(&p2) || names(&ui).len() != 2 {
        return Err("cancel did not keep the project".into());
    }

    // the application's dialogs build and show
    let app = ui.window.application().ok_or("no application")?;
    for a in ["preferences", "about"] {
        app.activate_action(a, None);
    }
    glib::timeout_future(Duration::from_millis(200)).await;
    Ok(())
}

fn main() {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("smoke: skipped (no display; run under xvfb-run)");
        return;
    }
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "cairo");
    }
    let dir = std::env::temp_dir().join(format!("mrn-gui-smoke-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("MARIONNET_TMPDIR", &dir);
    let server = Arc::new(Server::new(State::new(Arc::new(Inventory::default()))).unwrap());
    let outcome: Rc<RefCell<Option<Result<(), String>>>> = Rc::default();
    let out = outcome.clone();
    let d = dir.clone();
    let app = marionnet_gui::app::application(CoreLink::new(server), None, move |ui| {
        let (out, d) = (out.clone(), d.clone());
        glib::spawn_future_local(async move {
            let r = scenario(ui.clone(), d).await;
            *out.borrow_mut() = Some(r);
            // the project is closed behind the window's back (a script), and the application
            // quits before the window has seen it: the close it sends is refused ("no project"),
            // and it must quit all the same
            ui.set_answer(Some("discard"));
            ui.link.server().lock().close();
            if ui.project().active && !ui.quit().await {
                *out.borrow_mut() = Some(Err(
                    "quitting gave up after a close refused for want of a project".into(),
                ));
                if let Some(app) = ui.window.application() {
                    app.quit();
                }
            } else if let Some(app) = ui.window.application() {
                app.activate_action("quit", None);
            }
        });
    });
    glib::timeout_add_seconds_local_once(120, || {
        eprintln!("smoke: the application did not end");
        std::process::exit(1);
    });
    let code = app.run_with_args(&["smoke"]);
    let _ = std::fs::remove_dir_all(&dir);
    let outcome = outcome.borrow().clone();
    match outcome {
        Some(Ok(())) if i32::from(code) == 0 => eprintln!("smoke: ok"),
        Some(Err(e)) => {
            eprintln!("smoke: FAILED: {e}");
            std::process::exit(1);
        }
        other => {
            eprintln!("smoke: FAILED: outcome {other:?}, exit code {code:?}");
            std::process::exit(1);
        }
    }
}
