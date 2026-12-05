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
//! `win.delete-at` (a name), `win.cable-tool` (a toggle).

use super::Ui;
use crate::canvas::{draw, model, Target};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use marionnet_core::control::Server;
use marionnet_core::model::Network;
use marionnet_core::registry::{self, Category};
use serde_json::Value;
use std::rc::Rc;

/// The oracle's `suggestedName`: the prefix and the first number no component uses.
pub fn suggest(net: &Network, prefix: &str) -> String {
    (1..)
        .map(|k| format!("{prefix}{k}"))
        .find(|n| net.node_index(n).is_none() && !net.cables.iter().any(|c| &c.name == n))
        .unwrap_or_default()
}

/// `add`, then the new component's position, in one job: the reply, and the name.
pub(super) fn add_job(s: &Server, kind: &str, at: (f64, f64)) -> (Value, String) {
    let Some(d) = registry::by_key(kind) else {
        return (
            serde_json::json!({"ok": false, "detail": format!("no kind of component named {kind}")}),
            String::new(),
        );
    };
    let name = suggest(&s.lock().net, d.name_prefix);
    let (r, _) = s.dispatch(&format!("add {kind} {name}"));
    if r.is_ok() {
        let mut g = s.lock();
        marionnet_core::api::set_positions(
            &mut g,
            &[(name.clone(), model::snap_grid(at.0), model::snap_grid(at.1))],
        );
    }
    (r.to_value(), name)
}

/// `connect` with the kind of cable the endpoints want (`wiring::recommended_crossover`),
/// the oracle's name for it, and the first free port of an endpoint whose port is not given.
fn connect_job(s: &Server, a: &str, pa: Option<String>, b: &str, pb: Option<String>) -> Value {
    let line = {
        let g = s.lock();
        let net = &g.net;
        let free = |n: &str| {
            marionnet_core::wiring::free_ports(net, n)
                .into_iter()
                .next()
        };
        let (pa, pb) = (pa.or_else(|| free(a)), pb.or_else(|| free(b)));
        let (Some(pa), Some(pb)) = (pa.clone(), pb.clone()) else {
            let full = if pa.is_none() { a } else { b };
            return serde_json::json!({"ok": false, "detail": format!("{full} has no free port")});
        };
        let crossover = marionnet_core::wiring::recommended_crossover(net, a, b);
        let name = suggest(net, if crossover { "c" } else { "d" });
        format!(
            "connect {name} {a}:{pa} {b}:{pb}{}",
            if crossover { " --crossover" } else { "" }
        )
    };
    s.dispatch(&line).0.to_value()
}

/// Rename a component (`rename`), or a cable as the oracle's GUI does: the cable is
/// destroyed and made again with the new name, the same ends, kind and label
/// (`cable.ml`, `Update.reaction`); the channel refuses to rename a cable in place.
pub(super) fn rename_job(s: &Server, old: &str, new: &str) -> Value {
    match cable_of(s, old) {
        Some(c) => {
            let kind = c.crossover;
            remake_cable(s, old, new, c, kind)
        }
        None => s.set_field(old, "name", new).to_value(),
    }
}

/// Make a cable again with the other kind (straight or crossover): the same name, ends and
/// label (the oracle's cable dialog does the same, `cable.ml`, `Update.reaction`).
pub(super) fn recable_job(s: &Server, name: &str, crossover: bool) -> Value {
    match cable_of(s, name) {
        Some(c) if c.crossover == crossover => serde_json::json!({"ok": true}),
        Some(c) => remake_cable(s, name, name, c, crossover),
        None => serde_json::json!({"ok": false, "detail": format!("no cable named {name}")}),
    }
}

/// What makes a cable again.
struct CableSpec {
    left: (String, String),
    right: (String, String),
    crossover: bool,
    label: String,
}

fn cable_of(s: &Server, name: &str) -> Option<CableSpec> {
    s.lock()
        .net
        .cables
        .iter()
        .find(|c| c.name == name)
        .map(|c| CableSpec {
            left: c.left.clone(),
            right: c.right.clone(),
            crossover: c.crossover,
            label: c.label.clone(),
        })
}

/// Destroy cable `old` and make it again as `new`, of kind `crossover`, with the same ends
/// and label. What `connect` would refuse is checked before the cable is destroyed, and if
/// the new cable is refused all the same, the old one is made again: a refused edit never
/// loses a cable.
fn remake_cable(s: &Server, old: &str, new: &str, c: CableSpec, crossover: bool) -> Value {
    if new != old {
        if !marionnet_core::ocaml::identifierp(new, false) {
            return serde_json::json!({"ok": false, "detail": format!("\"{new}\" is not a well-formed name: admissible characters are letters, digits and underscores")});
        }
        if s.lock().net.name_exists(new) {
            return serde_json::json!({"ok": false, "detail": format!("the name \"{new}\" is already used in this network")});
        }
    }
    let (r, _) = s.dispatch(&format!("del {old}"));
    if !r.is_ok() {
        return r.to_value();
    }
    let make = |name: &str, cross: bool| -> Value {
        let line = format!(
            "connect {name} {}:{} {}:{}{}",
            c.left.0,
            c.left.1,
            c.right.0,
            c.right.1,
            if cross { " --crossover" } else { "" }
        );
        let r = s.dispatch(&line).0.to_value();
        if r["ok"] == true && !c.label.is_empty() {
            return s.set_field(name, "label", &c.label).to_value();
        }
        r
    };
    let r = make(new, crossover);
    if r["ok"] != true {
        // put the cable back as it was
        let _ = make(old, c.crossover);
    }
    r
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
        .tooltip_text("Cable tool: drag from a component to another (Escape to leave)")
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
    cable.set_child(Some(&row));
    col.append(&cable);
    let templates = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .visible(false)
        .build();
    col.append(&templates);
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&col)
        .width_request(180)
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
            let at = ui.free_spot_near(ui.canvas.center());
            glib::spawn_future_local(async move { ui.add_node(&kind, at).await });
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
            glib::spawn_future_local(async move { ui.add_node(&kind, (x, y)).await });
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
        tool.connect_activate(move |a, _| {
            let on = !a.state().and_then(|v| v.get::<bool>()).unwrap_or(false);
            a.set_state(&on.to_variant());
            if let Some(ui) = ui.upgrade() {
                ui.canvas.set_wire_mode(on);
            }
        });
        self.window.add_action(&tool);
        self.project_actions.borrow_mut().push(tool);

        // the canvas asks
        let ui = Rc::downgrade(self);
        self.canvas.on_drop(move |kind, at| {
            if let Some(ui) = ui.upgrade() {
                glib::spawn_future_local(async move { ui.add_node(&kind, at).await });
            }
        });
        let ui = Rc::downgrade(self);
        self.canvas.on_connect(move |a, b, at| {
            if let Some(ui) = ui.upgrade() {
                ui.pick_ports(a, b, at);
            }
        });
        let ui = Rc::downgrade(self);
        self.canvas.on_context(move |target, at| {
            if let Some(ui) = ui.upgrade() {
                ui.context_menu(target, at);
            }
        });
    }

    /// Near `p`, a place no component takes.
    pub(super) fn free_spot_near(&self, p: (f64, f64)) -> (f64, f64) {
        let m = self.canvas.model();
        let taken = |q: (f64, f64)| {
            m.nodes.iter().any(|n| {
                n.placed
                    && (n.pos.0 - q.0).abs() < 2.5 * model::HALF
                    && (n.pos.1 - q.1).abs() < 3.0 * model::HALF
            })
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

    pub async fn add_node(&self, kind: &str, at: (f64, f64)) {
        let kind = kind.to_string();
        if let Some((r, name)) = self.link.with_server(move |s| add_job(s, &kind, at)).await {
            if self.report(&r) {
                // selected before a scene shows it
                self.canvas.expect_rename(&name, &name, true);
                self.canvas.select(&[name.as_str()]);
            }
        }
    }

    pub async fn connect(&self, a: &str, pa: Option<String>, b: &str, pb: Option<String>) {
        let (a, b) = (a.to_string(), b.to_string());
        if let Some(r) = self
            .link
            .with_server(move |s| connect_job(s, &a, pa, &b, pb))
            .await
        {
            self.report(&r);
        }
    }

    /// After a cable drawn from `a` to `b`: the ports to use, asked only when there is a
    /// choice.
    fn pick_ports(self: &Rc<Self>, a: String, b: String, at: (f64, f64)) {
        let m = self.canvas.model();
        let (fa, fb) = (m.free_ports(&a), m.free_ports(&b));
        for (n, f) in [(&a, &fa), (&b, &fb)] {
            if f.is_empty() {
                self.toast(&format!("{n} has no free port"));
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
        pop.connect_closed(|p| {
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
        });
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
        let Some(r) = self.link.with_server(move |s| rename_job(s, &o, &n)).await else {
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
            let r = self.link.request(format!("del {n}")).await;
            if !self.report(&r) {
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
        let what = if names.len() == 1 {
            names[0].clone()
        } else {
            let cables = names
                .iter()
                .filter(|n| m.cables.iter().any(|c| &c.name == *n))
                .count();
            match (names.len() - cables, cables) {
                (n, 0) => format!("these {n} components"),
                (0, k) => format!("these {k} cables"),
                (n, k) => format!("these {n} components and {k} cables"),
            }
        };
        if self
            .confirm(
                &format!("Delete {what}?"),
                "Their cables are deleted too. This cannot be undone.",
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
            Target::Cable(_) => {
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
                    add.append_item(&item);
                }
                menu.append_section(Some("Add"), &add);
            }
        }
        self.popup_menu(&menu, at);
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
