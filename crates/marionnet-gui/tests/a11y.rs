// Accessibility smoke test: every action of the window can be reached from the keyboard
// (an accelerator, a menu, a focusable button, or the context menu the Menu key opens), no
// button that shows only an icon is left without a name, the menus show all their entries, and
// the keyboard is where one writes when a dialog opens, never in the panel that is hidden.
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

/// The first widget under `w` (itself included) that `is` says.
fn find(w: &gtk::Widget, is: &dyn Fn(&gtk::Widget) -> bool) -> Option<gtk::Widget> {
    if is(w) {
        return Some(w.clone());
    }
    let children = std::iter::successors(w.first_child(), |c| c.next_sibling());
    children.into_iter().find_map(|c| find(&c, is))
}

/// A menu that opened shorter than its entries scrolls: its last one is out of sight.
fn whole(menu: &gtk::Popover) -> R {
    let scrolls = |w: &gtk::Widget| {
        let s = w.downcast_ref::<gtk::ScrolledWindow>();
        s.is_some_and(|s| {
            let a = s.vadjustment();
            w.is_mapped() && a.upper() > a.page_size() + 0.5
        })
    };
    match find(menu.upcast_ref(), &scrolls) {
        Some(_) => Err("a menu opened too short for its entries".into()),
        None => Ok(()),
    }
}

/// Where the keyboard is: never in the panel that is hidden, and on the name where a dialog
/// asks for one; and what the question says before something is deleted.
async fn the_keyboard_and_the_dialogs(ui: &Rc<Ui>) -> R {
    let window: &gtk::Widget = ui.window.upcast_ref();
    let focus = || gtk::prelude::GtkWindowExt::focus(&ui.window);
    ui.canvas.select(&[]);
    until("no inspector", || !ui.inspector_ready("m1")).await?;
    glib::timeout_future(Duration::from_millis(500)).await;
    let split = find(window, &|w| w.is::<adw::OverlaySplitView>());
    let split = split.and_downcast::<adw::OverlaySplitView>();
    let panel = split.and_then(|s| s.sidebar()).ok_or("no panel")?;
    let round = || {
        let mut stops = BTreeSet::new();
        for _ in 0..100 {
            ui.window.child_focus(gtk::DirectionType::TabForward);
            let Some(f) = focus() else { continue };
            if f == panel || f.is_ancestor(&panel) {
                return Err(format!("Tab went to {f:?}, in the panel that is hidden"));
            }
            stops.insert(f.as_ptr() as usize);
        }
        Ok(stops.len())
    };
    // (the buttons of a project that was just made are off for a moment)
    let t0 = Instant::now();
    while round()? < 10 {
        if t0.elapsed() > Duration::from_secs(10) {
            return Err(format!("Tab stops at {} places only", round()?));
        }
        glib::timeout_future(Duration::from_millis(50)).await;
    }

    let act =
        |a: &str| WidgetExt::activate_action(&ui.window, a, None).map_err(|e| format!("{a}: {e}"));
    let closed = || match ui.window.visible_dialog() {
        // (libadwaita 1.5 ignores a close while the dialog is still appearing)
        Some(d) => {
            d.close();
            false
        }
        None => true,
    };
    for action in ["win.rename", "win.template-save"] {
        ui.canvas.select(&["m1"]);
        act(action)?;
        until("the dialog", || ui.window.visible_dialog().is_some()).await?;
        until("the keyboard on the name", || {
            focus().is_some_and(|f| f.ancestor(gtk::Entry::static_type()).is_some())
        })
        .await
        .map_err(|e| format!("{action}: {e}: {:?}", focus()))?;
        until("the dialog closed", closed).await?;
    }
    for (cable, says) in [
        (None, "Its cables are deleted too. This cannot be undone."),
        (Some("c1"), "This cannot be undone."),
    ] {
        match cable {
            Some(c) => ui.canvas.select_cable(Some(c)),
            None => ui.canvas.select(&["m1"]),
        }
        act("win.delete")?;
        until("the question", || ui.window.visible_dialog().is_some()).await?;
        let dialog = ui.window.visible_dialog();
        let dialog = dialog
            .and_downcast::<adw::AlertDialog>()
            .ok_or("no question")?;
        let title = format!("Delete {}?", cable.unwrap_or("m1"));
        if dialog.heading().as_deref() != Some(&title) || dialog.body() != says {
            let (h, b) = (dialog.heading(), dialog.body());
            return Err(format!("before {title} the question is {h:?}, {b:?}"));
        }
        until("the question closed", closed).await?;
    }
    let model = ui.canvas.model();
    if model.nodes.len() != 2 || model.cables.len() != 1 {
        return Err("something was deleted, or added, without an answer".into());
    }
    Ok(())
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
    let menu = || {
        let children = std::iter::successors(ui.canvas.area.first_child(), |c| c.next_sibling());
        let mut menus = children.filter_map(|c| c.downcast::<gtk::Popover>().ok());
        menus.find(|m| m.is_mapped())
    };
    for select in [Some("m1"), None, Some("")] {
        match select {
            Some("") => ui.canvas.select(&[]),
            Some(n) => ui.canvas.select(&[n]),
            None => ui.canvas.select_cable(Some("c1")),
        }
        ui.canvas.keyboard_menu();
        until("the menu", || menu().is_some()).await?;
        glib::timeout_future(Duration::from_millis(300)).await;
        tree_actions(ui.canvas.area.upcast_ref(), &mut reachable);
        let menu_open = menu().ok_or("the menu went away by itself")?;
        whole(&menu_open)?;
        menu_open.popdown();
        until("the menu closed", || menu().is_none()).await?;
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
                    .any(|(a, _, _, _)| a.starts_with(&format!("{full}::")))
                || marionnet_gui::app::TOPOLOGY_SHORTCUTS
                    .iter()
                    .any(|(a, _, _, _)| *a == full);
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
    the_keyboard_and_the_dialogs(&ui).await?;
    eprintln!("a11y: Tab stays out of the hidden panel, a dialog opens on what one writes");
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
