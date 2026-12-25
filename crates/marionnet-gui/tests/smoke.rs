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
use marionnet_core::events::Event;
use marionnet_core::inventory::{Filesystem, Inventory};
use marionnet_core::model::{DevState, Kind};
use marionnet_core::project::State;
use marionnet_core::recovery::{self, Leftover};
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
    st.new_project(file).unwrap();
    st.net.new_node(Kind::Machine, "m1", None).unwrap();
    st.net.new_node(Kind::Switch, "s1", None).unwrap();
    st.save_project(None).unwrap_or_else(|e| panic!("{}", e.0));
    st.close();
}

/// The screen, in `$MRN_SMOKE_SHOTS/<what>.png`, for somebody to look at.
async fn shot(what: &str) {
    if let Ok(dir) = std::env::var("MRN_SMOKE_SHOTS") {
        glib::timeout_future(Duration::from_millis(900)).await;
        let _ = std::process::Command::new("import")
            .args(["-window", "root", &format!("{dir}/{what}.png")])
            .status();
    }
}

fn have(program: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|d| d.join(program).is_file())
}

/// The first widget under `w` (itself included) that `is` says.
fn find(w: &gtk::Widget, is: &dyn Fn(&gtk::Widget) -> bool) -> Option<gtk::Widget> {
    if is(w) {
        return Some(w.clone());
    }
    let children = std::iter::successors(w.first_child(), |c| c.next_sibling());
    children.into_iter().find_map(|c| find(&c, is))
}

fn says(w: &gtk::Widget, text: &str) -> bool {
    let label = w.downcast_ref::<gtk::Label>();
    label.is_some_and(|l| l.is_mapped() && l.text().contains(text))
}

/// The button of the toast on the screen that says `text`.
fn button_of_toast(ui: &Ui, text: &str) -> Option<gtk::Button> {
    let toast = find(ui.window.upcast_ref(), &|w| {
        w.type_().name() == "AdwToastWidget" && find(w, &|l| says(l, text)).is_some()
    })?;
    let button = |w: &gtk::Widget| {
        let b = w.downcast_ref::<gtk::Button>();
        b.is_some_and(|b| b.is_mapped() && b.label().as_deref() == Some("Details"))
    };
    find(&toast, &button)?.downcast().ok()
}

/// The path of a project is not the words of a command: two spaces are two, and what looks like
/// an option is a name. (`back` is open, and saved, before and after.)
async fn odd_names(ui: &Ui, dir: &Path, back: &Path) -> Result<(), String> {
    let [odd, copy, new] = [
        "two  spaces --timeout=1 --save",
        "a  copy --x",
        "a  new --exam",
    ]
    .map(|n| dir.join(format!("{n}.mar")));
    ui.set_answer(Some("discard"));
    for (action, file) in [
        ("win.save-as-at", odd.as_path()),
        ("win.copy-to-at", &copy),
        ("win.open-at", back),
        ("win.open-at", &odd),
        ("win.new-at", &new),
        ("win.open-at", &copy),
        ("win.open-at", back),
    ] {
        activate(ui, action, Some(file));
        until(&format!("{action} {}", file.display()), || match action {
            "win.copy-to-at" => file.exists(),
            _ => ui.project().file.as_deref() == Some(file),
        })
        .await?;
    }
    ui.set_answer(None);
    until("s1 listed again", || names(ui) == ["s1"]).await
}

/// The lock of an exam is shown to whoever sits it, and is not theirs to lift.
async fn the_lock_of_an_exam(ui: &Rc<Ui>) -> Result<(), String> {
    let preferences = marionnet_gui::app::preferences_dialog(ui);
    preferences.present(Some(&ui.window));
    until("the preferences", || ui.window.visible_dialog().is_some()).await?;
    let lock = find(preferences.upcast_ref(), &|w| {
        let row = w.downcast_ref::<adw::SwitchRow>();
        row.is_some_and(|r| r.title().starts_with("Forbid removing"))
    });
    let theirs = lock.map(|l| l.is_sensitive());
    until("the preferences closed", || {
        ui.window.visible_dialog().is_none_or(|d| {
            d.close();
            false
        })
    })
    .await?;
    match theirs {
        Some(false) => Ok(()),
        _ => Err(format!(
            "the lock of the exam, if it can be lifted: {theirs:?}"
        )),
    }
}

/// Is there something to save? The core knows, before the window shows it: a script changes the
/// project, or saves it, and it is closed at that moment. (`file` is open and saved, before and
/// after.)
async fn closed_at_once(ui: &Rc<Ui>, file: &Path) -> Result<(), String> {
    for (told, answer) in [("add hub h9", "discard"), ("save", "cancel")] {
        if told == "save" {
            let _ = ui.link.request("add hub h9").await;
            let _ = ui.link.request("del h9").await;
            until("a change, shown", || !ui.project().saved).await?;
        }
        let script = ui.link.server().clone();
        // (the window waits for its end: it has not heard of it yet)
        let done = std::thread::spawn(move || script.dispatch(told).0.to_value()["ok"] == true);
        if !done.join().unwrap_or(false) {
            return Err(format!("the script could not {told}"));
        }
        ui.set_answer(Some(answer));
        ui.close_project().await;
        ui.set_answer(None);
        if ui.link.read_state(|st| st.active()).await != Some(false) {
            return Err(format!("{told}, and closed at once: it is still there"));
        }
        activate(ui, "win.open-at", Some(file));
        until("the project as it was saved", || {
            ui.project().active && ui.project().saved && names(ui).len() == 2
        })
        .await?;
    }
    Ok(())
}

/// Who leaves a project with changes is told what goes with them. Who sits an exam is not asked,
/// and loses nothing. (`file` is open, with a hub that is not saved, before and after.)
async fn leaving(ui: &Rc<Ui>, file: &Path) -> Result<(), String> {
    let paper = file.with_extension("txt");
    std::fs::write(&paper, "notes").map_err(|e| e.to_string())?;
    ui.import_document(paper).await;
    ui.set_answer(None);
    activate(ui, "win.close-project", None);
    until("the question", || ui.window.visible_dialog().is_some()).await?;
    let question = ui.window.visible_dialog();
    let question = question.and_then(|d| d.downcast::<adw::AlertDialog>().ok());
    let said = question.map(|d| d.body()).unwrap_or_default();
    if !said.ends_with("Discarding them loses a new document.") {
        return Err(format!("what leaving loses: {said:?}"));
    }
    until("the question gone", || {
        ui.window.visible_dialog().is_none_or(|d| {
            d.close();
            false
        })
    })
    .await?;
    if !ui.project().active {
        return Err("closed, by whoever changed their mind".into());
    }
    marionnet_core::config::update_options(|o| o.exam = true);
    the_lock_of_an_exam(ui).await?;
    activate(ui, "win.close-project", None);
    let closed = until("an exam, closed without a question", || {
        !ui.project().active
    });
    let closed = closed.await;
    marionnet_core::config::update_options(|o| o.exam = false);
    closed?;
    activate(ui, "win.open-at", Some(file));
    until("the project as it was left", || {
        ui.project().active && names(ui).len() == 2
    })
    .await?;
    let papers = ui.link.read_state(|st| st.net.documents.rows.len()).await;
    if papers != Some(1) {
        return Err(format!("documents after an exam: {papers:?}"));
    }
    closed_at_once(ui, file).await?;
    let r = ui.link.request("add hub h3").await;
    if r["ok"] != true {
        return Err(format!("add: {r}"));
    }
    until("h3 listed, not saved", || {
        names(ui).len() == 3 && ui.project().active && !ui.project().saved
    })
    .await
}

/// What the window does about a running component.
async fn while_running(ui: &Rc<Ui>, file: &Path) -> Result<(), String> {
    let r = ui.link.request("start s1").await;
    if r["ok"] != true {
        return Err(format!("start: {r}"));
    }
    let running = |yes: bool| {
        let model = ui.canvas.model();
        let node = model.node("s1");
        node.is_some_and(|n| n.state.can_gracefully_shutdown() == yes)
    };
    until("s1 on", || running(true)).await?;
    not_saved(ui, file).await?;

    // a change that waits for the next start: "Restart Now" is a restart (off at once, on again
    // a few seconds later)
    ui.canvas.select(&["s1"]);
    until("the inspector of s1", || ui.inspector_ready("s1")).await?;
    for (answer, loss) in [("later", "5"), ("restart", "6")] {
        let events = ui.link.events();
        ui.set_answer(Some(answer));
        ui.inspector_edit("defects:port1:inward:loss", loss).await;
        ui.set_answer(None);
        // (from the events: what the window shows comes a moment later)
        let becomes = |wanted: DevState| {
            let is_it = |e: Event| matches!(e, Event::NodeState { name, state } if name == "s1" && state == wanted);
            std::iter::from_fn(|| events.try_recv().ok()).any(is_it)
        };
        if answer == "restart" {
            until("s1 off, to restart", || becomes(DevState::Off)).await?;
            until("s1 on again", || becomes(DevState::On)).await?;
            until("s1 shown on again", || running(true)).await?;
        } else {
            glib::timeout_future(Duration::from_secs(1)).await;
            if becomes(DevState::Off) {
                return Err("s1 was restarted, and \"Later\" was chosen".into());
            }
        }
        let r = ui.link.request("defects s1").await;
        if !r.to_string().contains(&format!("\"Loss %\":\"{loss}\"")) {
            return Err(format!("{answer}: the loss is not {loss}: {r}"));
        }
    }

    let r = ui.link.request("poweroff s1").await;
    if r["ok"] != true {
        return Err(format!("poweroff: {r}"));
    }
    until("s1 off", || running(false)).await
}

/// Nothing is saved, nor copied elsewhere, and the window says what to do; before a file is
/// chosen too.
async fn not_saved(ui: &Ui, file: &Path) -> Result<(), String> {
    for (action, file) in [
        ("win.save", None),
        ("win.save-as", None),
        ("win.save-as-at", Some(file)),
        ("win.copy-to", None),
        ("win.copy-to-at", Some(file)),
    ] {
        let before = ui.toasts_shown().len();
        activate(ui, action, file);
        until("a refusal", || ui.toasts_shown().len() > before).await?;
        let told = ui.toasts_shown().pop().unwrap_or_default();
        if !told.starts_with("Stop the running components") {
            return Err(format!("{action} while s1 runs: {told}"));
        }
        if file.is_some_and(Path::exists) || ui.project().saved {
            return Err(format!("{action} wrote the project while s1 runs"));
        }
    }
    Ok(())
}

/// The file cannot be written: why is more than a toast shows, and its button opens it all.
async fn not_saved_and_why(ui: &Ui, file: &Path) -> Result<(), String> {
    activate(ui, "win.save-as-at", Some(file));
    let why = format!("{} cannot be written", file.display());
    let start: String = why.chars().take(30).collect();
    until("the refusal and its button", || {
        button_of_toast(ui, &start).is_some()
    })
    .await
    .map_err(|e| format!("{e}; what was said: {:?}", ui.toasts_shown()))?;
    shot("refusal").await;
    if let Some(b) = button_of_toast(ui, &start) {
        b.emit_clicked();
    }
    until("the whole refusal", || {
        let dialog = ui.window.visible_dialog();
        dialog.is_some_and(|d| find(d.upcast_ref(), &|l| says(l, &why)).is_some())
    })
    .await?;
    shot("refusal-whole").await;
    let dialog = ui
        .window
        .visible_dialog()
        .and_downcast::<adw::AlertDialog>();
    if dialog.and_then(|d| d.default_response()).as_deref() != Some("ok") {
        return Err("Enter does not close a text that was read".into());
    }
    if ui.project().saved {
        return Err("a project that could not be written is shown as saved".into());
    }
    until("the dialog closed", || match ui.window.visible_dialog() {
        Some(d) => {
            d.close();
            false
        }
        None => true,
    })
    .await
}

/// The working folder of a session that died at work on `file`, never saved. The mark in it is
/// as version 1.0.0 writes it: a later one reads it too.
fn dead_session(tmp: &Path, file: &Path) -> PathBuf {
    let mut st = State::new(Arc::new(Inventory::default()));
    st.new_project(file).unwrap();
    st.net.new_node(Kind::Switch, "found", None).unwrap();
    st.save_project(None).unwrap_or_else(|e| panic!("{}", e.0));
    let states = st.net.states_dir();
    let its_own = states.ancestors().nth(2).unwrap();
    let name = file.file_stem().unwrap().to_string_lossy();
    let left = tmp.join(format!("marionnet-{name}.dir"));
    let copy = std::process::Command::new("cp")
        .arg("-r")
        .args([its_own, &left])
        .status();
    assert!(copy.is_ok_and(|s| s.success()));
    st.close();
    std::fs::remove_file(file).unwrap();
    let here = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap();
    let mark = serde_json::json!({
        "project": file, "saved": false, "session": "1 1 before", "computer": here.trim(),
    });
    std::fs::write(left.join(".session"), mark.to_string()).unwrap();
    left
}

/// What dead sessions left is offered: to be kept for another time, thrown away, or made a
/// project of, which is opened.
async fn recovery_of_dead_sessions(ui: &Rc<Ui>, dir: &Path) -> Result<(), String> {
    // (a look, and nothing else: whoever runs this test may have work of their own to recover)
    let left_in = |dir: &Path| -> Vec<Leftover> {
        let mut found = recovery::unsaved_work();
        found.retain(|l| l.dir.starts_with(dir));
        found
    };
    let lost = [dir.join("lost lab.mar"), dir.join("other.mar")];
    let folders: Vec<PathBuf> = lost.iter().map(|f| dead_session(dir, f)).collect();

    let offered = {
        let (ui, found) = (ui.clone(), left_in(dir));
        glib::spawn_future_local(async move { ui.offer_recovery(found, true).await })
    };
    let asked = |text: &str| {
        let dialog = ui.window.visible_dialog();
        dialog.is_some_and(|d| find(d.upcast_ref(), &|l| says(l, text)).is_some())
    };
    until("the question", || asked("lost lab (") && asked("other (")).await?;
    shot("recover").await;
    until("the question closed", || match ui.window.visible_dialog() {
        Some(d) => {
            d.close();
            false
        }
        None => true,
    })
    .await?;
    let _ = offered.await;
    if !folders.iter().all(|d| d.is_dir()) || ui.project().active {
        return Err("\"Not Now\" did something".into());
    }

    let mut found = left_in(dir);
    let other = found.iter().position(|l| l.name() == "other");
    let other = found.remove(other.ok_or("the second is not found again")?);
    drop(found);
    ui.set_answer(Some("discard"));
    ui.offer_recovery(vec![other], true).await;
    if folders[1].exists() || !folders[0].exists() {
        return Err("what was to be discarded is there, or the rest is not".into());
    }

    ui.set_answer(Some("recover"));
    ui.offer_recovery(left_in(dir), true).await;
    ui.set_answer(None);
    // (the window hears of what the core opened a moment after its answer)
    let recovered = || {
        let file = ui.project().file.unwrap_or_default();
        let its_name = file.file_name().unwrap_or_default().to_string_lossy();
        its_name.starts_with("recovered-lost lab.")
    };
    until("the project of the dead session", recovered).await?;
    if folders[0].exists() {
        return Err("what was recovered is still to be recovered".into());
    }
    until("the network of the dead session", || names(ui) == ["found"]).await?;
    shot("recovered").await;
    activate(ui, "win.close-project", None);
    until("the project closed", || !ui.project().active).await
}

/// The page of a window without a project has its words on one line, also where nobody says how
/// big the text is, as `main` does here (Wayland, without GNOME's settings).
async fn words_of_the_empty_page(ui: &Ui) -> Result<(), String> {
    const WORDS: &str = "Create a new project or open an existing one.";
    let label = || {
        let label = find(ui.window.upcast_ref(), &|w| says(w, WORDS))?;
        label.downcast::<gtk::Label>().ok()
    };
    until("the empty page", || label().is_some_and(|l| l.width() > 0)).await?;
    match label().map(|l| l.layout().line_count()) {
        Some(1) => Ok(()),
        lines => Err(format!(
            "the words of the empty page are on {lines:?} lines"
        )),
    }
}

/// The guest images are installed while the window is open: it does not go on saying that there
/// are none, and a machine can be drawn at once.
async fn images_installed_meanwhile(ui: &Ui, installed: &Path) -> Result<(), String> {
    if !ui.says_no_images() {
        return Err("no image is installed, and nothing says so".into());
    }
    for (folder, file) in [("filesystems", "machine-here"), ("kernels", "linux-here")] {
        std::fs::create_dir_all(installed.join(folder)).unwrap();
        std::fs::write(installed.join(folder).join(file), "").unwrap();
    }
    until("no banner any more", || !ui.says_no_images()).await?;
    let r = ui.link.request("add machine m1").await;
    match r["fields"]["distrib"].as_str() {
        Some("here") => Ok(()),
        _ => Err(format!("add machine, with the image just installed: {r}")),
    }
}

async fn scenario(ui: Rc<Ui>, dir: PathBuf) -> Result<(), String> {
    words_of_the_empty_page(&ui).await?;
    recovery_of_dead_sessions(&ui, &dir).await?;

    // (names that a line of the channel would take apart)
    let (p1, p2, p3) = (
        dir.join("one.mar"),
        dir.join("two  words.mar"),
        dir.join("three -- of --them.mar"),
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
    odd_names(&ui, &dir, &p2).await?;

    // a name written without its extension: asked before the file it becomes is replaced
    let one = p1.with_extension("");
    for (typed, answer, file) in [
        (&one, Some("cancel"), None),
        (&one, Some("ok"), Some(p1.clone())),
        (&p1, None, Some(p1.clone())),
        (&dir.join("lab1.2"), None, Some(dir.join("lab1.2.mar"))),
    ] {
        ui.set_answer(answer);
        let got = ui.to_be_written(typed.clone(), "mar").await;
        if got != file {
            return Err(format!("{} ({answer:?}): {got:?}", typed.display()));
        }
    }
    ui.set_answer(None);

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
    shot("lost").await;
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

    leaving(&ui, &p2).await?;

    if have("vde_switch") {
        while_running(&ui, &dir.join("four.mar")).await?;
    } else {
        eprintln!("smoke: no vde_switch here: nothing can run, and that part is left out");
    }
    not_saved_and_why(&ui, &dir.join("no/such/folder/five.mar")).await?;

    // (a computer whose images are in the usual places keeps them out of this test: the session
    // was told that there are none)
    if Inventory::discover().machine.filesystems.is_empty() {
        images_installed_meanwhile(&ui, &installed(&dir)).await?;
    } else {
        eprintln!("smoke: there are images here: to install some was not tried");
    }

    // the application's dialogs build and show
    let app = ui.window.application().ok_or("no application")?;
    for a in ["preferences", "about"] {
        app.activate_action(a, None);
    }
    glib::timeout_future(Duration::from_millis(200)).await;
    Ok(())
}

/// Where this test installs guest images.
fn installed(dir: &Path) -> PathBuf {
    dir.join("installed")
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
    std::env::set_var("MARIONNET_PREFIX", installed(&dir));
    let found = Inventory::discover();
    let none = found.machine.filesystems.is_empty();
    let inventory = if none { found } else { Inventory::default() };
    let server = Arc::new(Server::new(State::new(Arc::new(inventory))).unwrap());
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
    app.connect_startup(|_| {
        let settings = gtk::Settings::default().expect("a display has its settings");
        settings.set_gtk_xft_dpi(-1);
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
