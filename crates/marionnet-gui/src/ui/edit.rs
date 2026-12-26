// Editing the network on the canvas: the dock, adding, wiring, renaming, deleting.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Every edit is a verb of the control channel (`add`, `connect`, `rename`, `del`), so the
//! core validates and words its refusals exactly as for a script; what the verbs do not do
//! (the position of a new component, the choice of the cable's kind and ports, the oracle's
//! name suggestions) is decided in the same job of the ordered queue, on the core's state.
//!
//! Actions (with a parameter, for tests and menus): `win.add-node` (kind, at the centre),
//! `win.add-node-at` ("kind x y"), `win.connect-at` ("a[:port] b[:port]"), `win.rename`
//! (asks), `win.rename-at` ("old new"), `win.delete` (the selection, asks),
//! `win.delete-at` (a name), `win.cable-tool` (a toggle: cables, until it is left, whose ports
//! are asked), `win.cable` (one cable, and nothing is asked).

use super::Ui;
use crate::app;
use crate::canvas::{draw, model, Positions, Target, Tool};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use marionnet_core::control::Server;
use marionnet_core::model::Network;
use marionnet_core::registry::{self, Category};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

/// What to do for a cable that begins nowhere yet.
const CLICK_TWO: &str = "Click the two components to connect";

/// The oracle's `suggestedName`: the prefix and the first number no component uses.
pub fn suggest(net: &Network, prefix: &str) -> String {
    (1..)
        .map(|k| format!("{prefix}{k}"))
        .find(|n| net.node_index(n).is_none() && !net.cables.iter().any(|c| &c.name == n))
        .unwrap_or_default()
}

/// What the user changes in the network leaves the rest where they see it: the places that
/// Graphviz gave become the project's, in the job that made the change (a drawing in between
/// would give others).
fn keep(s: &Server, places: &Positions) {
    marionnet_core::api::set_positions(&mut s.lock(), places);
}

/// Where a new component goes.
#[derive(Debug, Clone, Copy)]
pub enum Spot {
    At((f64, f64)),
    /// The nearest place that no other component takes.
    Near((f64, f64)),
}

/// Near `p`, a place that none of these takes.
fn free_spot(p: (f64, f64), taken: &[(f64, f64)]) -> (f64, f64) {
    let taken = |q: (f64, f64)| {
        let near = |n: &(f64, f64)| {
            (n.0 - q.0).abs() < 2.5 * model::HALF && (n.1 - q.1).abs() < 3.0 * model::HALF
        };
        taken.iter().any(near)
    };
    let step = 2.0 * model::GRID * 5.0;
    for ring in 0..20 {
        for k in 0..=(ring * 8).max(1) {
            let a = std::f64::consts::TAU * f64::from(k) / f64::from((ring * 8).max(1));
            let q = (
                p.0 + f64::from(ring) * step * a.cos(),
                p.1 + f64::from(ring) * step * a.sin(),
            );
            if !taken(q) {
                return q;
            }
        }
    }
    p
}

/// `add`, then the new component's position, in one job: the reply, and the name.
pub(super) fn add_job(
    s: &Server,
    kind: &str,
    spot: Spot,
    mut places: Positions,
) -> (Value, String) {
    let Some(d) = registry::by_key(kind) else {
        return (
            serde_json::json!({"ok": false, "detail": format!("no kind of component named {kind}")}),
            String::new(),
        );
    };
    let (name, at) = {
        let g = s.lock();
        let at = match spot {
            Spot::At(p) => p,
            Spot::Near(p) => {
                // (what was added a moment ago may not be drawn yet, but its place is known)
                let known = g.net.layout.iter().flat_map(|l| l.nodes.values().copied());
                let drawn = places.iter().map(|p| (p.1, p.2));
                free_spot(p, &drawn.chain(known).collect::<Vec<_>>())
            }
        };
        (suggest(&g.net, d.name_prefix), at)
    };
    let (r, _) = s.dispatch(&format!("add {kind} {name}"));
    if r.is_ok() {
        places.push((name.clone(), model::snap_grid(at.0), model::snap_grid(at.1)));
        keep(s, &places);
    }
    (r.to_value(), name)
}

/// `connect` with the kind of cable the endpoints want (`wiring::recommended_crossover`),
/// the oracle's name for it, and the first free port of an endpoint whose port is not given:
/// the reply, and the name.
fn connect_job(
    s: &Server,
    (a, pa): (&str, Option<String>),
    (b, pb): (&str, Option<String>),
    places: &Positions,
) -> (Value, String) {
    let (line, name) = {
        let g = s.lock();
        let net = &g.net;
        let free = |n: &str| {
            marionnet_core::wiring::free_ports(net, n)
                .into_iter()
                .next()
        };
        let (pa, pb) = (pa.or_else(|| free(a)), pb.or_else(|| free(b)));
        let (Some(pa), Some(pb)) = (pa.clone(), pb.clone()) else {
            let full = no_free_port(if pa.is_none() { a } else { b });
            return (
                serde_json::json!({"ok": false, "detail": full}),
                String::new(),
            );
        };
        let crossover = marionnet_core::wiring::recommended_crossover(net, a, b);
        let name = suggest(net, if crossover { "c" } else { "d" });
        let line = format!(
            "connect {name} {a}:{pa} {b}:{pb}{}",
            if crossover { " --crossover" } else { "" }
        );
        (line, name)
    };
    let (r, _) = s.dispatch(&line);
    if r.is_ok() {
        keep(s, places);
    }
    (r.to_value(), name)
}

fn no_free_port(name: &str) -> String {
    format!("{name} has no free port")
}

/// Rename a component (`rename`), or a cable, which the channel refuses to rename.
pub(super) fn rename_job(s: &Server, old: &str, new: &str, mut places: Positions) -> Value {
    if let Some(crossover) = kind_of_cable(s, old) {
        return s.remake_cable(old, new, crossover).to_value();
    }
    let r = s.set_field(old, "name", new);
    if r.is_ok() {
        for p in places.iter_mut().filter(|p| p.0 == old) {
            p.0 = new.to_string();
        }
        keep(s, &places);
    }
    r.to_value()
}

fn delete_job(s: &Server, name: &str, places: &Positions) -> Value {
    let (r, _) = s.dispatch(&format!("del {name}"));
    if r.is_ok() {
        keep(s, places);
    }
    r.to_value()
}

/// Is this cable a crossover one? (`None`: there is no such cable.)
fn kind_of_cable(s: &Server, name: &str) -> Option<bool> {
    let g = s.lock();
    let i = g.net.cable_index(name)?;
    Some(g.net.cables[i].crossover)
}

/// The glyph of a kind, for the dock.
fn kind_icon(kind: marionnet_core::model::Kind) -> gtk::DrawingArea {
    let a = gtk::DrawingArea::builder()
        .content_width(36)
        .content_height(36)
        .build();
    a.set_draw_func(move |_, cr, w, h| {
        cr.translate(f64::from(w) / 2.0, f64::from(h) / 2.0);
        cr.scale(0.95, 0.95);
        let c = draw::kind_color(kind);
        cr.set_source_rgb(c.0, c.1, c.2);
        draw::glyph(cr, kind, None);
    });
    a
}

/// The key of an action, at the end of its row of the dock.
fn key_hint(action: &str) -> gtk::Label {
    let key = app::key_of(action).and_then(gtk::accelerator_parse);
    let key = key.map(|(key, modifiers)| gtk::accelerator_get_label(key, modifiers));
    gtk::Label::builder()
        .label(key.unwrap_or_default())
        .xalign(1.0)
        .hexpand(true)
        .margin_start(6)
        .css_classes(["caption", "dim-label"])
        .build()
}

/// The dock: the kinds of the registry, by category. A click adds one in the middle of the
/// view, a drag puts it where it is dropped.
pub fn dock() -> (gtk::ScrolledWindow, gtk::Box) {
    let col = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(6)
        .margin_end(6)
        .build();
    for (cat, title) in [
        (Category::EndDevices, "End Devices"),
        (Category::NetworkDevices, "Network Devices"),
        (Category::WanAndInternet, "WAN & Internet"),
    ] {
        col.append(
            &gtk::Label::builder()
                .label(title)
                .xalign(0.0)
                .margin_top(10)
                .margin_start(6)
                .css_classes(["caption-heading", "dim-label"])
                .build(),
        );
        for d in registry::all().iter().filter(|d| d.category == cat) {
            let row = gtk::Box::builder().spacing(8).build();
            row.append(&kind_icon(d.kind));
            row.append(&gtk::Label::builder().label(d.title).xalign(0.0).build());
            row.append(&key_hint(&format!("win.add-node::{}", d.key)));
            let b = gtk::Button::builder()
                .child(&row)
                .action_name("win.add-node")
                .action_target(&d.key.to_variant())
                .tooltip_text(format!(
                    "Add a {} (or drag it onto the canvas)",
                    d.title.to_lowercase()
                ))
                .css_classes(["flat"])
                .build();
            let drag = gtk::DragSource::builder()
                .actions(gdk::DragAction::COPY)
                .build();
            let key = d.key;
            drag.connect_prepare(move |_, _, _| {
                Some(gdk::ContentProvider::for_value(&key.to_value()))
            });
            b.add_controller(drag);
            col.append(&b);
        }
    }
    col.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let cable = gtk::ToggleButton::builder()
        .action_name("win.cable-tool")
        .tooltip_text(
            "Draw cables: click a component, then another, or drag between them (Escape to leave)",
        )
        .css_classes(["flat"])
        .build();
    let row = gtk::Box::builder().spacing(8).build();
    row.append(
        &gtk::Image::builder()
            .icon_name("network-wired-symbolic")
            .pixel_size(24)
            .margin_start(6)
            .margin_end(6)
            .build(),
    );
    row.append(&gtk::Label::new(Some("Cable")));
    row.append(&key_hint("win.cable"));
    cable.set_child(Some(&row));
    col.append(&cable);
    let templates = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .visible(false)
        .build();
    col.append(&templates);
    // (the names of the templates take the room there is, and would ask for it here too)
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&col)
        .width_request(180)
        .hexpand(false)
        .build();
    (scrolled, templates)
}

impl Ui {
    pub(super) fn install_editing(self: &Rc<Self>) {
        let string = Some(glib::VariantTy::STRING);
        let action = |name: &str, param: Option<&glib::VariantTy>, f: fn(Rc<Ui>, String)| {
            let a = gio::SimpleAction::new(name, param);
            let ui = Rc::downgrade(self);
            a.connect_activate(move |_, p| {
                if let Some(ui) = ui.upgrade() {
                    f(ui, p.and_then(|v| v.get::<String>()).unwrap_or_default());
                }
            });
            self.window.add_action(&a);
            self.project_actions.borrow_mut().push(a);
        };
        action("add-node", string, |ui, kind| {
            let spot = Spot::Near(ui.canvas.center());
            glib::spawn_future_local(async move { ui.add_node(&kind, spot).await });
        });
        action("add-node-at", string, |ui, p| {
            let w: Vec<&str> = p.split_whitespace().collect();
            let (Some(kind), Some(Ok(x)), Some(Ok(y))) = (
                w.first().map(|s| s.to_string()),
                w.get(1).map(|s| s.parse::<f64>()),
                w.get(2).map(|s| s.parse::<f64>()),
            ) else {
                return;
            };
            glib::spawn_future_local(async move { ui.add_node(&kind, Spot::At((x, y))).await });
        });
        action("cable", None, |ui, _| {
            glib::spawn_future_local(async move { ui.cable().await });
        });
        action("connect-at", string, |ui, p| {
            let end = |s: Option<&str>| {
                let s = s.unwrap_or_default();
                match s.split_once(':') {
                    Some((n, port)) => (n.to_string(), Some(port.to_string())),
                    None => (s.to_string(), None),
                }
            };
            let mut w = p.split_whitespace();
            let ((a, pa), (b, pb)) = (end(w.next()), end(w.next()));
            glib::spawn_future_local(async move { ui.connect(&a, pa, &b, pb).await });
        });
        action("rename", None, |ui, _| {
            glib::spawn_future_local(async move { ui.rename_selected().await });
        });
        action("rename-at", string, |ui, p| {
            let mut w = p.split_whitespace();
            let (Some(old), Some(new)) = (w.next().map(String::from), w.next().map(String::from))
            else {
                return;
            };
            glib::spawn_future_local(async move { ui.rename(&old, &new).await });
        });
        action("delete", None, |ui, _| {
            glib::spawn_future_local(async move { ui.delete_selected().await });
        });
        action("delete-at", string, |ui, name| {
            glib::spawn_future_local(async move {
                ui.delete(vec![name]).await;
            });
        });
        let tool = gio::SimpleAction::new_stateful("cable-tool", None, &false.to_variant());
        let ui = Rc::downgrade(self);
        tool.connect_activate(move |_, _| {
            if let Some(ui) = ui.upgrade() {
                let tool = match ui.canvas.tool() {
                    Tool::Off => Tool::Cables,
                    _ => Tool::Off,
                };
                ui.take_tool(tool, None);
            }
        });
        self.window.add_action(&tool);
        self.project_actions.borrow_mut().push(tool);

        // the canvas asks
        let ui = Rc::downgrade(self);
        self.canvas.on_drop(move |kind, at| {
            if let Some(ui) = ui.upgrade() {
                glib::spawn_future_local(async move { ui.add_node(&kind, Spot::At(at)).await });
            }
        });
        let ui = Rc::downgrade(self);
        self.canvas.on_connect(move |a, b, at| {
            let Some(ui) = ui.upgrade() else { return };
            if ui.canvas.tool() == Tool::OneCable {
                ui.take_tool(Tool::Off, None);
                glib::spawn_future_local(async move { ui.connect(&a, None, &b, None).await });
            } else {
                ui.pick_ports(a, b, at);
            }
        });
        let ui = Rc::downgrade(self);
        self.canvas.on_context(move |target, at| {
            if let Some(ui) = ui.upgrade() {
                ui.context_menu(target, at);
            }
        });
        self.install_topology_keys();
    }

    /// The keys of the page of the drawing ([`app::TOPOLOGY_SHORTCUTS`]), wherever the keyboard is
    /// in the window. They come before whoever has it: the lists of the panel have a Ctrl+Shift+A
    /// of their own.
    fn install_topology_keys(self: &Rc<Self>) {
        // a key that is held repeats, what it did does not: there would be no end of components
        let repeats = Rc::new(Cell::new(false));
        let down = Rc::new(RefCell::new(BTreeSet::new()));
        let watch = gtk::EventControllerKey::new();
        watch.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (r, d) = (repeats.clone(), down.clone());
        watch.connect_key_pressed(move |_, _, code, _| {
            r.set(!d.borrow_mut().insert(code));
            glib::Propagation::Proceed
        });
        let d = down.clone();
        watch.connect_key_released(move |_, _, code, _| {
            d.borrow_mut().remove(&code);
        });
        self.window.add_controller(watch);
        // (one that is let go elsewhere is not heard)
        self.window
            .connect_is_active_notify(move |_| down.borrow_mut().clear());

        let all = gtk::ShortcutController::new();
        all.set_scope(gtk::ShortcutScope::Global);
        all.set_propagation_phase(gtk::PropagationPhase::Capture);
        for (action, keys, _, _) in app::TOPOLOGY_SHORTCUTS {
            let (ui, repeats) = (Rc::downgrade(self), repeats.clone());
            let act = gtk::CallbackAction::new(move |_, _| match ui.upgrade() {
                Some(ui) if ui.takes_topology_keys() => {
                    if !repeats.get() {
                        ui.act_by_key(action);
                    }
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            });
            let key = gtk::ShortcutTrigger::parse_string(&keys.join("|"));
            all.add_shortcut(gtk::Shortcut::new(key, Some(act)));
        }
        self.split.add_controller(all);
    }

    /// Is a key for the drawing? Not in the other views (whose page the newer libadwaita puts in
    /// the place of this one little by little), nor what is typed in a text or copied from it, nor
    /// while a dialog is open or something is being dragged. (A menu keeps its keys by itself.)
    fn takes_topology_keys(&self) -> bool {
        let text = |w: gtk::Widget| {
            w.is::<gtk::Editable>() || w.is::<gtk::TextView>() || w.is::<gtk::Label>()
        };
        !self.table_shown()
            && !GtkWindowExt::focus(&self.window).is_some_and(text)
            && self.window.visible_dialog().is_none()
            && !self.canvas.held()
    }

    /// The keys that follow are for what this one adds: the arrows, F2, Delete, and Escape for a
    /// cable.
    fn act_by_key(&self, action: &str) {
        self.canvas.area.grab_focus();
        if let Ok((name, target)) = gio::Action::parse_detailed_name(action) {
            let _ = WidgetExt::activate_action(&self.window, &name, target.as_ref());
        }
    }

    /// Take the cable tool, or leave it: the button of the dock shows it.
    pub(super) fn take_tool(&self, tool: Tool, from: Option<&str>) {
        let on = tool != Tool::Off;
        let action = self.window.lookup_action("cable-tool");
        if let Some(a) = action.and_downcast::<gio::SimpleAction>() {
            a.set_state(&on.to_variant());
        }
        self.canvas.set_tool(tool, from);
        if on {
            self.canvas.area.grab_focus(); // (Escape leaves it)
        }
        // (it may be waiting for its turn on the screen)
        let said = self.last_toast.borrow().clone();
        if let Some(t) = said.filter(|t| t.title().as_deref() == Some(CLICK_TWO)) {
            t.dismiss();
        }
    }

    /// One cable, whose kind and ports are chosen here: between the two components selected, else
    /// from the one selected to the next clicked, else between the next two clicked. Asked again
    /// before that, it is given up.
    async fn cable(&self) {
        // what was asked before is there, and selected, if this is about it
        self.link.with_server(|_| ()).await;
        if self.canvas.tool() == Tool::OneCable {
            self.take_tool(Tool::Off, None);
            return;
        }
        let m = self.canvas.model();
        let ends: Vec<&str> = m.selection.iter().map(String::as_str).collect();
        match ends[..] {
            [a, b] => {
                if let Some(name) = self.connect(a, None, b, None).await {
                    self.canvas.select_added_cable(&name);
                }
            }
            [a] if m.node(a).is_some() && m.free_ports(a).is_empty() => {
                self.toast(&no_free_port(a));
            }
            [a] => self.take_tool(Tool::OneCable, Some(a)),
            _ => {
                self.take_tool(Tool::OneCable, None);
                self.toast(CLICK_TWO);
            }
        }
    }

    pub async fn add_node(&self, kind: &str, spot: Spot) {
        let kind = kind.to_string();
        let places = self.canvas.places();
        let job = self
            .link
            .with_server(move |s| add_job(s, &kind, spot, places));
        if let Some((r, name)) = job.await {
            if self.report(&r) {
                self.canvas.select_added(&name);
            }
        }
    }

    /// The name of the new cable, if there is one.
    pub async fn connect(
        &self,
        a: &str,
        pa: Option<String>,
        b: &str,
        pb: Option<String>,
    ) -> Option<String> {
        let (a, b) = (a.to_string(), b.to_string());
        let places = self.canvas.places();
        let job = self
            .link
            .with_server(move |s| connect_job(s, (&a, pa), (&b, pb), &places));
        let (r, name) = job.await?;
        self.report(&r).then_some(name)
    }

    /// After a cable drawn from `a` to `b`: the ports to use, asked only when there is a
    /// choice.
    fn pick_ports(self: &Rc<Self>, a: String, b: String, at: (f64, f64)) {
        let m = self.canvas.model();
        let (fa, fb) = (m.free_ports(&a), m.free_ports(&b));
        for (n, f) in [(&a, &fa), (&b, &fb)] {
            if f.is_empty() {
                self.toast(&no_free_port(n));
                return;
            }
        }
        if fa.len() == 1 && fb.len() == 1 {
            let ui = self.clone();
            glib::spawn_future_local(async move { ui.connect(&a, None, &b, None).await });
            return;
        }
        let grid = gtk::Grid::builder()
            .row_spacing(8)
            .column_spacing(12)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        let pick = |row: i32, node: &str, ports: &[String]| {
            let strs: Vec<&str> = ports.iter().map(String::as_str).collect();
            let dd = gtk::DropDown::from_strings(&strs);
            grid.attach(
                &gtk::Label::builder().label(node).xalign(0.0).build(),
                0,
                row,
                1,
                1,
            );
            grid.attach(&dd, 1, row, 1, 1);
            dd
        };
        let (da, db) = (pick(0, &a, &fa), pick(1, &b, &fb));
        let go = gtk::Button::builder()
            .label("Connect")
            .css_classes(["suggested-action"])
            .build();
        grid.attach(&go, 0, 2, 2, 1);
        let pop = gtk::Popover::builder().child(&grid).build();
        pop.set_parent(&self.canvas.area);
        pop.set_pointing_to(Some(&gdk::Rectangle::new(at.0 as i32, at.1 as i32, 1, 1)));
        super::gone_when_closed(&pop);
        let ui = self.clone();
        let p2 = pop.clone();
        go.connect_clicked(move |_| {
            let pa = fa.get(da.selected() as usize).cloned();
            let pb = fb.get(db.selected() as usize).cloned();
            let (ui, a, b) = (ui.clone(), a.clone(), b.clone());
            glib::spawn_future_local(async move { ui.connect(&a, pa, &b, pb).await });
            p2.popdown();
        });
        pop.popup();
    }

    pub async fn rename(&self, old: &str, new: &str) {
        self.canvas.expect_rename(old, new, true);
        let (o, n) = (old.to_string(), new.to_string());
        let places = self.canvas.places();
        let job = self
            .link
            .with_server(move |s| rename_job(s, &o, &n, places));
        let Some(r) = job.await else {
            return;
        };
        if !self.report(&r) {
            self.canvas.expect_rename(old, new, false);
        } else {
            if self.canvas.model().selected_cable.as_deref() == Some(old) {
                self.canvas.select_cable(Some(new));
            } else {
                self.canvas.select(&[new]);
            }
        }
    }

    async fn rename_selected(&self) {
        let m = self.canvas.model();
        let old = match (&m.selected_cable, m.selection.len()) {
            (Some(c), _) => c.clone(),
            (None, 1) => m.selection.iter().next().cloned().unwrap_or_default(),
            _ => return,
        };
        let entry = gtk::Entry::builder()
            .text(&old)
            .activates_default(true)
            .build();
        let d = adw::AlertDialog::new(Some(&format!("Rename {old}")), None);
        d.set_extra_child(Some(&entry));
        d.add_responses(&[("cancel", "Cancel"), ("rename", "Rename")]);
        d.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("rename"));
        d.set_close_response("cancel");
        d.set_focus(Some(&entry));
        let preset = self.answer.borrow().clone();
        let answer = match preset {
            Some(a) => a,
            None => d.choose_future(Some(&self.window)).await.to_string(),
        };
        let new = entry.text().trim().to_string();
        if answer == "rename" && !new.is_empty() && new != old {
            self.rename(&old, &new).await;
        }
    }

    /// Delete components and cables (cables first; a component takes its cables along).
    pub async fn delete(&self, names: Vec<String>) {
        let m = self.canvas.model();
        let (mut cables, nodes): (Vec<String>, Vec<String>) = names
            .into_iter()
            .partition(|n| m.cables.iter().any(|c| &c.name == n));
        cables.retain(|c| {
            !m.cables
                .iter()
                .any(|x| &x.name == c && (nodes.contains(&x.left.0) || nodes.contains(&x.right.0)))
        });
        for n in cables.into_iter().chain(nodes) {
            let places = self.canvas.places();
            let job = self.link.with_server(move |s| delete_job(s, &n, &places));
            if !job.await.is_some_and(|r| self.report(&r)) {
                break;
            }
        }
    }

    async fn delete_selected(&self) {
        let m = self.canvas.model();
        let names: Vec<String> = m
            .selection
            .iter()
            .cloned()
            .chain(m.selected_cable.clone())
            .collect();
        if names.is_empty() {
            return;
        }
        let is_cable = |n: &&String| m.cables.iter().any(|c| &c.name == *n);
        let cables = names.iter().filter(is_cable).count();
        let components = names.len() - cables;
        let what = match (components, cables) {
            _ if names.len() == 1 => names[0].clone(),
            (n, 0) => format!("these {n} components"),
            (0, k) => format!("these {k} cables"),
            (n, k) => format!("these {n} components and {k} cables"),
        };
        let too = match components {
            0 => "",
            1 => "Its cables are deleted too. ",
            _ => "Their cables are deleted too. ",
        };
        if self
            .confirm(
                &format!("Delete {what}?"),
                &format!("{too}This cannot be undone."),
                "Delete",
            )
            .await
        {
            self.delete(names).await;
        }
    }

    fn context_menu(self: &Rc<Self>, target: Target, at: (f64, f64)) {
        if let Some(name) = Ui::is_node_target(&target) {
            self.node_menu(name, at);
            return;
        }
        let menu = gio::Menu::new();
        match &target {
            Target::Node(_) => {}
            Target::Cable(name) => {
                let m = self.canvas.model();
                let unplugged = m.cables.iter().any(|c| &c.name == name && !c.connected);
                let (label, verb) = match unplugged {
                    true => ("Reconnect", "resume"),
                    false => ("Disconnect", "suspend"),
                };
                let item = gio::MenuItem::new(Some(label), None);
                item.set_action_and_target_value(
                    Some("win.node-action"),
                    Some(&format!("{verb} {name}").to_variant()),
                );
                menu.append_item(&item);
                menu.append(Some("Rename…"), Some("win.rename"));
                menu.append(Some("Delete"), Some("win.delete"));
            }
            Target::Background(w) => {
                let add = gio::Menu::new();
                for d in registry::all() {
                    let item = gio::MenuItem::new(Some(d.title), None);
                    item.set_action_and_target_value(
                        Some("win.add-node-at"),
                        Some(&format!("{} {} {}", d.key, w.0, w.1).to_variant()),
                    );
                    let key = app::key_of(&format!("win.add-node::{}", d.key));
                    item.set_attribute_value("accel", key.map(|k| k.to_variant()).as_ref());
                    add.append_item(&item);
                }
                menu.append_section(Some("Add"), &add);
            }
        }
        super::sim::popup_menu(self.canvas.area.upcast_ref(), &menu, at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use marionnet_core::inventory::Inventory;
    use marionnet_core::model::Kind;
    use std::sync::Arc;

    #[test]
    fn names_are_suggested_as_the_oracle_does() {
        let mut net = Network::new(Arc::new(Inventory::default()));
        assert_eq!(suggest(&net, "S"), "S1");
        net.new_node(Kind::Switch, "S1", None).unwrap();
        net.new_node(Kind::Hub, "d1", None).unwrap();
        assert_eq!(suggest(&net, "S"), "S2");
        assert_eq!(suggest(&net, "d"), "d2"); // a node's name counts for a cable
    }
}
