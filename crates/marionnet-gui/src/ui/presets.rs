// VM templates in the window: saved from a component, offered in the dock, applied to new
// components.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Actions: `win.template-save` (the selected component; asks a name),
//! `win.template-save-at` ("<component> <template name>"), `win.template-add` (a template
//! name: a new component in view), `win.template-add-at` ("<template> <x> <y>"),
//! `win.template-delete` (a template name).

use super::Ui;
use crate::canvas::Positions;
use crate::templates::{self, Template};
use adw::prelude::*;
use gtk::{gio, glib};
use marionnet_core::control::Server;
use serde_json::{json, Value};
use std::rc::Rc;

/// A new component made from a template: `add` (the oracle's name suggestion, the position),
/// then the template's settings, in one job: the reply, the name, and what of the template
/// was refused.
fn add_from_job(
    s: &Server,
    t: &Template,
    at: (f64, f64),
    places: Positions,
) -> (Value, String, Vec<String>) {
    let (r, name) = super::edit::add_job(s, &t.kind, at, places);
    let refused = if r["ok"] == true {
        templates::apply(s, t, &name)
    } else {
        vec![]
    };
    (r, name, refused)
}

impl Ui {
    pub(super) fn install_templates(self: &Rc<Self>) {
        let string = Some(glib::VariantTy::STRING);
        let add = |name: &str, param: Option<&glib::VariantTy>, f: fn(Rc<Ui>, String)| {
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
        add("template-save", None, |ui, _| {
            let sel = ui.canvas.model().selection;
            let Some(node) = (sel.len() == 1).then(|| sel.into_iter().next()).flatten() else {
                ui.toast("Select one component to save as a template");
                return;
            };
            glib::spawn_future_local(async move {
                if let Some(name) = ui.ask_template_name(&node).await {
                    ui.save_template(&node, &name).await;
                }
            });
        });
        add("template-save-at", string, |ui, p| {
            let Some((node, name)) = p.split_once(' ') else {
                return;
            };
            let (node, name) = (node.to_string(), name.to_string());
            glib::spawn_future_local(async move { ui.save_template(&node, &name).await });
        });
        add("template-add", string, |ui, name| {
            let at = ui.free_spot_near(ui.canvas.center());
            glib::spawn_future_local(async move { ui.add_from_template(&name, at).await });
        });
        add("template-add-at", string, |ui, p| {
            let w: Vec<&str> = p.rsplitn(3, ' ').collect();
            let [y, x, name] = w.as_slice() else { return };
            let (Ok(x), Ok(y)) = (x.parse::<f64>(), y.parse::<f64>()) else {
                return;
            };
            let name = name.to_string();
            glib::spawn_future_local(async move { ui.add_from_template(&name, (x, y)).await });
        });
        add("template-delete", string, |ui, name| {
            match templates::delete(&name) {
                Ok(()) => ui.toast(&format!("Template {name} deleted")),
                Err(e) => ui.toast(&format!("The template could not be deleted: {e}")),
            }
            ui.show_templates();
        });
        self.show_templates();
    }

    /// The templates section of the dock, made again.
    pub fn show_templates(&self) {
        let b = &self.templates_box;
        super::take_focus_off(b.upcast_ref());
        while let Some(c) = b.first_child() {
            b.remove(&c);
        }
        let list = templates::list();
        b.set_visible(!list.is_empty());
        if list.is_empty() {
            return;
        }
        b.append(
            &gtk::Label::builder()
                .label("Templates")
                .xalign(0.0)
                .margin_top(10)
                .margin_start(6)
                .css_classes(["caption-heading", "dim-label"])
                .build(),
        );
        for t in list {
            let row = gtk::Box::builder().spacing(2).build();
            let title = marionnet_core::registry::by_key(&t.kind)
                .map(|d| d.title)
                .unwrap_or("?");
            // (however long, the name leaves the dock as wide as its components make it: it asks
            // for one letter, and gets the width there is)
            let name = gtk::Label::builder()
                .label(&t.name)
                .single_line_mode(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .width_chars(1)
                .max_width_chars(1)
                .hexpand(true)
                .build();
            let add = gtk::Button::builder()
                .child(&name)
                .hexpand(true)
                .action_name("win.template-add")
                .action_target(&t.name.to_variant())
                .tooltip_text(format!(
                    "Add a {} made from the template {}",
                    title.to_lowercase(),
                    t.name
                ))
                .css_classes(["flat"])
                .build();
            let del = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .action_name("win.template-delete")
                .action_target(&t.name.to_variant())
                .tooltip_text("Delete this template")
                .css_classes(["flat", "circular"])
                .build();
            row.append(&add);
            row.append(&del);
            b.append(&row);
        }
        super::name_icon_buttons(b.upcast_ref());
    }

    /// The templates the dock shows (tests).
    pub fn templates_shown(&self) -> Vec<String> {
        templates::list().into_iter().map(|t| t.name).collect()
    }

    async fn ask_template_name(&self, node: &str) -> Option<String> {
        let entry = gtk::Entry::builder()
            .text(node)
            .activates_default(true)
            .build();
        let d = adw::AlertDialog::new(
            Some("Save as Template"),
            Some("Its settings, scripts and interfaces, to make new components like it in any project."),
        );
        d.set_extra_child(Some(&entry));
        d.add_responses(&[("cancel", "Cancel"), ("save", "Save")]);
        d.set_default_response(Some("save"));
        d.set_close_response("cancel");
        d.set_focus(Some(&entry));
        let preset = self.answer.borrow().clone();
        let answer = match preset {
            Some(a) => a,
            None => d.choose_future(Some(&self.window)).await.to_string(),
        };
        let name = entry.text().trim().to_string();
        (answer == "save" && !name.is_empty()).then_some(name)
    }

    pub async fn save_template(&self, node: &str, name: &str) {
        let (n, t) = (node.to_string(), name.to_string());
        let r = self
            .link
            .with_server(move |s| templates::capture(s, &n, &t))
            .await;
        match r.map(|t| t.and_then(|t| templates::save(&t))) {
            Some(Ok(_)) => self.toast(&format!("Template {name} saved")),
            Some(Err(e)) => self.toast(&format!("The template could not be saved: {e}")),
            None => {}
        }
        self.show_templates();
    }

    pub async fn add_from_template(&self, name: &str, at: (f64, f64)) {
        let Some(t) = templates::list().into_iter().find(|t| t.name == name) else {
            self.toast(&format!("No template named {name}"));
            return;
        };
        let places = self.canvas.places();
        let (r, node, refused) = self
            .link
            .with_server(move |s| add_from_job(s, &t, at, places))
            .await
            .unwrap_or_else(|| (json!({"ok": false}), String::new(), vec![]));
        if self.report(&r) {
            self.canvas.expect_rename(&node, &node, true);
            self.canvas.select(&[node.as_str()]);
        }
        if !refused.is_empty() {
            let why = refused.join("; ");
            self.toast(&format!("{node} is not all that the template says: {why}"));
        }
    }
}
