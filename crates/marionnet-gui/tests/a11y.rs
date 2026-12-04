// Accessibility smoke test: every action of the window can be reached from the keyboard
// (an accelerator, a menu, a focusable button, or the context menu the Menu key opens), and
// no button that shows only an icon is left without a name.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Own `main` (`harness = false`); skipped without a display or images.

use adw::prelude::*;
use gtk::{gio, glib};
use marionnet_core::control::Server;
use marionnet_core::inventory::Inventory;
use marionnet_core::project::State;
use marionnet_gui::link::CoreLink;
use marionnet_gui::ui::Ui;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

type R = Result<(), String>;

/// Actions only tests and other widgets send (their keyboard path is the one of what sends
/// them): the `-at` forms take a path or a position; `history-action`, `document-open` and
/// `document-remove` are what the `*-selected` entries do on the selected row;
/// `arrange-with` is sent by the Arrange popover's button, built from its fields.
const NOT_FOR_PEOPLE: [&str; 4] = [
    "history-action",
    "document-open",
    "document-remove",
    "arrange-with",
];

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

/// The actions of a menu model, its sections and submenus included (`win.x` / `app.x`).
fn menu_actions(m: &gio::MenuModel, out: &mut BTreeSet<String>) {
    for i in 0..m.n_items() {
        if let Some(a) = m
            .item_attribute_value(i, "action", Some(glib::VariantTy::STRING))
            .and_then(|v| v.get::<String>())
        {
            out.insert(a);
        }
        let links = m.iterate_item_links(i);
        while let Some((_, sub)) = links.next() {
            menu_actions(&sub, out);
        }
    }
}

/// What the widget tree offers: menus of menu buttons, actions of focusable buttons.
fn tree_actions(root: &gtk::Widget, out: &mut BTreeSet<String>) {
    let mut stack = vec![root.clone()];
    while let Some(w) = stack.pop() {
        if let Some(b) = w.downcast_ref::<gtk::MenuButton>() {
            if let Some(m) = b.menu_model() {
                menu_actions(&m, out);
            }
            if let Some(p) = b.popover() {
                stack.push(p.upcast());
            }
        }
        if let Some(p) = w.downcast_ref::<gtk::PopoverMenu>() {
            if let Some(m) = p.menu_model() {
                menu_actions(&m, out);
            }
        }
        if let Some(a) = w
            .dynamic_cast_ref::<gtk::Actionable>()
            .and_then(|a| a.action_name())
        {
            if w.is_focusable() || w.is::<gtk::Button>() {
                out.insert(a.to_string());
            }
        }
        let mut c = w.first_child();
        while let Some(x) = c {
            c = x.next_sibling();
            stack.push(x);
        }
    }
}

async fn scenario(ui: Rc<Ui>, dir: PathBuf) -> R {
    let app = ui.window.application().ok_or("no application")?;
    WidgetExt::activate_action(
        &ui.window,
        "win.new-at",
        Some(&dir.join("a.mar").display().to_string().to_variant()),
    )
    .map_err(|e| e.to_string())?;
    until("the project", || ui.project().active).await?;
    for l in [
        "add machine m1",
        "add switch s1",
        "connect c1 m1:eth0 s1:port1",
    ] {
        ui.link.request(l).await;
    }
    until("on the canvas", || ui.canvas.model().cables.len() == 1).await?;
    ui.save_template("m1", "a template").await;
    ui.canvas.select(&["m1"]);
    until("the inspector", || ui.inspector_ready("m1")).await?;

    let mut reachable = BTreeSet::new();
    tree_actions(ui.window.upcast_ref(), &mut reachable);
    // the context menus, as the Menu key opens them: a component, a cable, the background
    for select in [Some("m1"), None, Some("")] {
        match select {
            Some("") => ui.canvas.select(&[]),
            Some(n) => ui.canvas.select(&[n]),
            None => ui.canvas.select_cable(Some("c1")),
        }
        ui.canvas.keyboard_menu();
        glib::timeout_future(Duration::from_millis(300)).await;
        tree_actions(ui.canvas.area.upcast_ref(), &mut reachable);
        let mut c = ui.canvas.area.first_child();
        while let Some(x) = c {
            c = x.next_sibling();
            if let Some(p) = x.downcast_ref::<gtk::Popover>() {
                p.popdown();
            }
        }
    }
    let mut missing = vec![];
    for (group, names) in [
        ("win", ui.window.list_actions()),
        ("app", app.list_actions()),
    ] {
        for n in names {
            let full = format!("{group}.{n}");
            if n.ends_with("-at") || NOT_FOR_PEOPLE.contains(&n.as_str()) {
                continue;
            }
            let canvas_key = marionnet_gui::app::CANVAS_KEYS
                .iter()
                .any(|(_, _, a)| *a == full);
            let accel = canvas_key
                || !app.accels_for_action(&full).is_empty()
                || marionnet_gui::app::SHORTCUTS
                    .iter()
                    .any(|(a, _, _, _)| a.starts_with(&format!("{full}::")));
            if !accel && !reachable.contains(&full) {
                missing.push(full);
            }
        }
    }
    if !missing.is_empty() {
        return Err(format!("not reachable from the keyboard: {missing:?}"));
    }
    let unnamed = marionnet_gui::ui::unnamed_icon_buttons(ui.window.upcast_ref());
    if !unnamed.is_empty() {
        return Err(format!("icon-only buttons without a name: {unnamed:?}"));
    }
    eprintln!(
        "a11y: {} actions, each reachable from the keyboard; every icon-only button named",
        ui.window.list_actions().len() + app.list_actions().len()
    );
    ui.link.request("close --no-save").await;
    Ok(())
}

fn main() {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("a11y: skipped (no display; run under xvfb-run)");
        return;
    }
    let images = std::env::var("MRN_IMAGES")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/opt/oracle/images/share/marionnet"));
    if !images.join("filesystems").is_dir() {
        eprintln!("a11y: skipped (no images; set MRN_IMAGES)");
        return;
    }
    std::env::set_var("MARIONNET_KERNELS_PATH", images.join("kernels"));
    std::env::set_var("MARIONNET_FILESYSTEMS_PATH", images.join("filesystems"));
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "cairo");
    }
    let dir = std::env::temp_dir().join(format!("mrn-gui-a11y-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("MARIONNET_TMPDIR", &dir);
    std::env::set_var("MARIONNET_TEMPLATES_DIR", dir.join("templates"));
    std::env::set_var("MARIONNET_GUI_CONFIG", dir.join("gui.json"));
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
    glib::timeout_add_seconds_local_once(120, || {
        eprintln!("a11y: the application did not end");
        std::process::exit(1);
    });
    let code = app.run_with_args(&["a11y"]);
    let _ = std::fs::remove_dir_all(&dir);
    let outcome = outcome.borrow().clone();
    match outcome {
        Some(Ok(())) if i32::from(code) == 0 => eprintln!("a11y: ok"),
        Some(Err(e)) => {
            eprintln!("a11y: FAILED: {e}");
            std::process::exit(1);
        }
        other => {
            eprintln!("a11y: FAILED: outcome {other:?}, exit code {code:?}");
            std::process::exit(1);
        }
    }
}
