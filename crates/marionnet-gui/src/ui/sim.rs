// The live simulation: per-component actions, terminals, all-at-once actions.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! What may be done to a component now is the core's answer to `can` (its state, the exam
//! locks): the context menu offers exactly that. The states the canvas shows come from the
//! core's events, never from a poll.
//!
//! Actions: `win.node-action` ("start|stop|suspend|resume|poweroff|restart <name>"; to suspend
//! a cable is to unplug it),
//! `win.console` (a name: its terminal, also on a double click), `win.suspend-all`,
//! `win.resume-all`.

use super::Ui;
use crate::canvas::Target;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::rc::Rc;

/// The actions of the simulation, as `can` names them, with their labels.
pub const NODE_ACTIONS: [(&str, &str); 6] = [
    ("start", "Start"),
    ("stop", "Stop"),
    ("suspend", "Suspend"),
    ("resume", "Resume"),
    ("restart", "Restart"),
    ("poweroff", "Power Off"),
];

/// Open a menu over a widget, at a point of it.
pub(super) fn popup_menu(over: &gtk::Widget, menu: &gio::Menu, at: (f64, f64)) {
    let pop = gtk::PopoverMenu::from_model(Some(menu));
    pop.set_parent(over);
    pop.set_has_arrow(false);
    pop.set_pointing_to(Some(&gdk::Rectangle::new(at.0 as i32, at.1 as i32, 1, 1)));
    pop.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    // (a menu gets the lines between its parts in a moment of rest: measured before, it would be
    // too short for its last entry)
    glib::idle_add_local_once(move || pop.popup());
}

impl Ui {
    pub(super) fn install_simulation(self: &Rc<Self>) {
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
        action("node-action", string, |ui, p| {
            let Some((verb, name)) = p.split_once(' ') else {
                return;
            };
            if !NODE_ACTIONS.iter().any(|(v, _)| *v == verb) {
                return;
            }
            let line = format!("{verb} {name}");
            glib::spawn_future_local(async move {
                let r = ui.link.request(line).await;
                ui.report(&r);
            });
        });
        action("console", string, |ui, name| {
            glib::spawn_future_local(async move { ui.open_console(&name).await });
        });
        for (all, verb) in [("suspend-all", "suspend"), ("resume-all", "resume")] {
            let a = gio::SimpleAction::new(all, None);
            let ui = Rc::downgrade(self);
            a.connect_activate(move |_, _| {
                let Some(ui) = ui.upgrade() else { return };
                glib::spawn_future_local(async move { ui.for_all(verb).await });
            });
            self.window.add_action(&a);
            self.project_actions.borrow_mut().push(a);
        }
        let ui = Rc::downgrade(self);
        self.canvas.on_activate(move |name| {
            let Some(ui) = ui.upgrade() else { return };
            let on = ui
                .canvas
                .model()
                .node(&name)
                .is_some_and(|n| n.state == marionnet_core::model::DevState::On);
            if on {
                glib::spawn_future_local(async move { ui.open_console(&name).await });
            }
        });
    }

    pub async fn open_console(&self, name: &str) {
        let n = name.to_string();
        let r = self
            .link
            .with_server(move |s| marionnet_core::api::open_console(s, &n))
            .await;
        match r {
            Some(Ok(_)) => {}
            Some(Err(e)) => self.toast(&e),
            None => {}
        }
    }

    /// `verb` on every component that can do it now (`ls --can=<verb>`).
    async fn for_all(&self, verb: &str) {
        let ls = self.link.request(format!("ls --can={verb}")).await;
        let names: Vec<String> = ls["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| n["name"].as_str().map(String::from))
            .collect();
        for n in names {
            let r = self.link.request(format!("{verb} {n}")).await;
            if !self.report(&r) {
                break;
            }
        }
    }

    /// The menu of a component: what `can` allows, its terminal, editing.
    pub(super) fn node_menu(self: &Rc<Self>, name: String, at: (f64, f64)) {
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let can = ui.link.request(format!("can {name}")).await;
            let allowed: Vec<String> = can["can"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(String::from))
                .collect();
            let menu = gio::Menu::new();
            let sim = gio::Menu::new();
            for (verb, label) in NODE_ACTIONS {
                if allowed.iter().any(|a| a == verb) {
                    let item = gio::MenuItem::new(Some(label), None);
                    item.set_action_and_target_value(
                        Some("win.node-action"),
                        Some(&format!("{verb} {name}").to_variant()),
                    );
                    sim.append_item(&item);
                }
            }
            let m = ui.canvas.model();
            let terminal = m.node(&name).is_some_and(|n| {
                n.state == marionnet_core::model::DevState::On
                    && matches!(
                        n.kind,
                        marionnet_core::model::Kind::Machine
                            | marionnet_core::model::Kind::Router
                            | marionnet_core::model::Kind::Switch
                    )
            });
            if terminal {
                let item = gio::MenuItem::new(Some("Open Terminal"), None);
                item.set_action_and_target_value(Some("win.console"), Some(&name.to_variant()));
                sim.append_item(&item);
            }
            menu.append_section(None, &sim);
            let edit = gio::Menu::new();
            if allowed.iter().any(|a| a == "set") {
                edit.append(Some("Rename…"), Some("win.rename"));
            }
            if allowed.iter().any(|a| a == "del") {
                edit.append(Some("Delete"), Some("win.delete"));
            }
            edit.append(Some("Save as Template…"), Some("win.template-save"));
            menu.append_section(None, &edit);
            popup_menu(ui.canvas.area.upcast_ref(), &menu, at);
        });
    }

    pub(super) fn is_node_target(t: &Target) -> Option<String> {
        match t {
            Target::Node(n) => Some(n.clone()),
            _ => None,
        }
    }
}
