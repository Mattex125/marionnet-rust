// The tables: interfaces, defects, snapshots, documents.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The four treeviews of the oracle's notebook, as tables with in-cell editing, a filter by
//! component, and the actions of their menus. Every edit and every action is a verb
//! (`ifconfig-set`, `defects-set`, `history-*`) or a typed operation of the core (documents);
//! a table shows what the core answers, read again when the core says something changed.
//!
//! Actions: `win.history-action` ("<action> <cow file>", the actions of the oracle's menu:
//! `start`, `export:<variant name>`, `delete`, `delete-others`, `delete-old-of`,
//! `delete-all-of`, `delete-old`, `delete-all`), `win.document-import-at` (a path),
//! `win.document-open` (an id), `win.document-remove` (an id).

use super::Ui;
use crate::table::{Row, Table};
use adw::prelude::*;
use gtk::{gio, glib};
use marionnet_core::control::Server;
use marionnet_core::treeview::Row as TvRow;
use serde_json::{json, Value};
use std::rc::Rc;

const IFCONFIG: [(&str, &str); 6] = [
    ("MAC address", "mac-address"),
    ("MTU", "mtu"),
    ("IPv4 address", "ipv4-address"),
    ("IPv4 gateway", "ipv4-gateway"),
    ("IPv6 address", "ipv6-address"),
    ("IPv6 gateway", "ipv6-gateway"),
];
const DEFECTS: [(&str, &str); 5] = [
    ("Loss %", "loss"),
    ("Duplication %", "duplication"),
    ("Flipped bits %", "flipped-bits"),
    ("Minimum delay (ms)", "minimum-delay-ms"),
    ("Maximum delay (ms)", "maximum-delay-ms"),
];
const HISTORY: [&str; 5] = [
    "Name",
    "Activation scenario",
    "Timestamp",
    "Comment",
    "File name",
];
const DOCUMENTS: [&str; 5] = ["Title", "Author", "Type", "Comment", "FileName"];

/// The four tables and their filters.
pub struct Tables {
    pub interfaces: Rc<Table>,
    pub defects: Rc<Table>,
    pub history: Rc<Table>,
    pub documents: Rc<Table>,
    /// The filter of each page it applies to (interfaces, defects, snapshots): one choice,
    /// shown on the three.
    filters: Vec<gtk::DropDown>,
    filter_names: std::cell::RefCell<Vec<String>>,
    /// The component shown, by name (`None`: all of them).
    filter_name: std::cell::RefCell<Option<String>>,
    /// The filters are being updated by the program, not by a person.
    syncing: std::cell::Cell<bool>,
    /// The latest read of the tables: an older one still on its way, when it lands, shows
    /// nothing (it may have been read with another filter).
    generation: std::cell::Cell<u64>,
    /// The edits, of the cells and of the panel, that are on their way to the core: it ends when
    /// they all have.
    edits: std::cell::RefCell<Option<glib::JoinHandle<()>>>,
}

fn page(table: &Table, top: Option<&gtk::Widget>) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    if let Some(t) = top {
        b.append(t);
    }
    b.append(&table.root);
    b
}

fn toolbar() -> gtk::Box {
    gtk::Box::builder()
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build()
}

impl Tables {
    /// The tables, and their pages for the view stack (name, title, icon, page).
    pub fn new() -> (
        Tables,
        Vec<(&'static str, &'static str, &'static str, gtk::Widget)>,
    ) {
        let mut cols = vec!["Name"];
        cols.extend(IFCONFIG.iter().map(|(c, _)| *c));
        let interfaces = Table::new(&cols);
        let mut cols = vec!["Name"];
        cols.extend(DEFECTS.iter().map(|(c, _)| *c));
        let defects = Table::new(&cols);
        let history = Table::new(&HISTORY);
        let documents = Table::new(&DOCUMENTS);
        let filters: Vec<gtk::DropDown> = (0..3)
            .map(|_| {
                let f = gtk::DropDown::from_strings(&["All components"]);
                f.set_tooltip_text(Some("Show the rows of one component"));
                f
            })
            .collect();
        let bar_with_filter = |f: &gtk::DropDown| {
            let b = toolbar();
            b.append(&gtk::Label::new(Some("Show")));
            b.append(f);
            b
        };
        let ifc_bar = bar_with_filter(&filters[0]);
        let def_bar = bar_with_filter(&filters[1]);
        let hist_bar = bar_with_filter(&filters[2]);
        let actions = gtk::MenuButton::builder()
            .label("Snapshot Actions")
            .tooltip_text("What to do with the selected snapshot")
            .build();
        hist_bar.append(&actions);
        let doc_bar = toolbar();
        for (label, action) in [
            ("Import…", "win.document-import"),
            ("Open", "win.document-open-selected"),
            ("Remove", "win.document-remove-selected"),
        ] {
            doc_bar.append(
                &gtk::Button::builder()
                    .label(label)
                    .action_name(action)
                    .build(),
            );
        }
        let pages = vec![
            (
                "interfaces",
                "Interfaces",
                "network-wired-symbolic",
                page(&interfaces, Some(ifc_bar.upcast_ref())).upcast(),
            ),
            (
                "defects",
                "Defects",
                "network-error-symbolic",
                page(&defects, Some(def_bar.upcast_ref())).upcast(),
            ),
            (
                "snapshots",
                "Snapshots",
                "document-open-recent-symbolic",
                page(&history, Some(hist_bar.upcast_ref())).upcast(),
            ),
            (
                "documents",
                "Documents",
                "text-x-generic-symbolic",
                page(&documents, Some(doc_bar.upcast_ref())).upcast(),
            ),
        ];
        let t = Tables {
            interfaces,
            defects,
            history,
            documents,
            filters,
            filter_names: Default::default(),
            filter_name: Default::default(),
            syncing: Default::default(),
            generation: Default::default(),
            edits: Default::default(),
        };
        actions.set_menu_model(Some(&history_menu()));
        (t, pages)
    }
}

impl Tables {
    /// Show the rows of one component (`""`: every component); read again to see it.
    pub fn select_filter(&self, name: &str) {
        *self.filter_name.borrow_mut() = (!name.is_empty()).then(|| name.to_string());
        self.show_filter();
    }

    /// Put the chosen component in the three filters (by name; gone: every component).
    fn show_filter(&self) {
        let names = self.filter_names.borrow();
        let wanted = self.filter_name.borrow().clone();
        let i = match wanted.and_then(|w| names.iter().position(|n| *n == w)) {
            Some(i) => i as u32 + 1,
            None => {
                *self.filter_name.borrow_mut() = None;
                0
            }
        };
        self.syncing.set(true);
        for f in &self.filters {
            if f.selected() != i {
                f.set_selected(i);
            }
        }
        self.syncing.set(false);
    }
}

/// The oracle's menu of a snapshot, on the selected row.
fn history_menu() -> gio::Menu {
    let m = gio::Menu::new();
    let s1 = gio::Menu::new();
    s1.append(
        Some("Export as Variant…"),
        Some("win.history-selected::export"),
    );
    s1.append(
        Some("Start in This State"),
        Some("win.history-selected::start"),
    );
    let s2 = gio::Menu::new();
    s2.append(
        Some("Delete This State"),
        Some("win.history-selected::delete"),
    );
    s2.append(
        Some("Delete All States Except This"),
        Some("win.history-selected::delete-others"),
    );
    let s3 = gio::Menu::new();
    s3.append(
        Some("Delete All States of This Component Except the Most Recent"),
        Some("win.history-selected::delete-old-of"),
    );
    s3.append(
        Some("Delete All States of This Component"),
        Some("win.history-selected::delete-all-of"),
    );
    let s4 = gio::Menu::new();
    s4.append(
        Some("Delete All States Except the Most Recent Ones"),
        Some("win.history-selected::delete-old"),
    );
    s4.append(
        Some("Delete All States"),
        Some("win.history-selected::delete-all"),
    );
    for s in [s1, s2, s3, s4] {
        m.append_section(None, &s);
    }
    m
}

/// The states of a component, in the tree's order (the first is its root), with the most
/// recent apart.
fn states_of(st: &marionnet_core::project::State, name: &str) -> (Vec<String>, Option<String>) {
    fn walk(rows: &[TvRow], name: &str, out: &mut Vec<String>) {
        for r in rows {
            if r.str("Name") == name {
                out.push(r.str("File name"));
            }
            walk(&r.children, name, out);
        }
    }
    let mut v = vec![];
    walk(&st.net.history.rows, name, &mut v);
    let recent = st.net.history_most_recent(name).map(|r| r.str("File name"));
    (v, recent)
}

fn names_in_history(st: &marionnet_core::project::State) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    fn walk(rows: &[TvRow], out: &mut Vec<String>) {
        for r in rows {
            let n = r.str("Name");
            if !out.contains(&n) {
                out.push(n);
            }
            walk(&r.children, out);
        }
    }
    walk(&st.net.history.rows, &mut v);
    v
}

/// The bulk deletions of the oracle's menu (`treeview_history.ml`): its root state always
/// stays; `keep_recent` keeps the most recent one too. Each state goes with `history-del`.
fn delete_states_of(s: &Server, name: &str, keep_recent: bool) -> Value {
    let doomed: Vec<String> = {
        let st = s.lock();
        let (all, recent) = states_of(&st, name);
        all.iter()
            .skip(1)
            .filter(|c| !(keep_recent && recent.as_ref() == Some(c)))
            .cloned()
            .collect()
    };
    let mut removed = vec![];
    for cow in doomed {
        let still = states_of(&s.lock(), name).0.contains(&cow);
        if !still {
            continue; // gone with an earlier one
        }
        let r = s.dispatch(&format!("history-del {cow}")).0.to_value();
        if r["ok"] != true {
            return r;
        }
        removed.extend(r["removed"].as_array().cloned().unwrap_or_default());
    }
    json!({"ok": true, "removed": removed})
}

pub(super) fn history_job(s: &Server, action: &str, cow: &str) -> Value {
    let name = {
        let st = s.lock();
        st.net.history_row_of_cow(cow).map(|r| r.str("Name"))
    };
    let Some(name) = name else {
        return json!({"ok": false, "detail": format!("no state {cow}")});
    };
    let all_names = || names_in_history(&s.lock());
    match action {
        "start" => s.dispatch(&format!("history-start {cow}")).0.to_value(),
        "delete" => s.dispatch(&format!("history-del {cow}")).0.to_value(),
        "delete-others" => s
            .dispatch(&format!("history-del {cow} --except"))
            .0
            .to_value(),
        "delete-old-of" => delete_states_of(s, &name, true),
        "delete-all-of" => delete_states_of(s, &name, false),
        "delete-old" | "delete-all" => {
            let mut last = json!({"ok": true});
            for n in all_names() {
                last = delete_states_of(s, &n, action == "delete-old");
                if last["ok"] != true {
                    break;
                }
            }
            last
        }
        a => match a.strip_prefix("export:") {
            Some(variant) => s
                .dispatch(&format!("history-export {cow} {variant}"))
                .0
                .to_value(),
            None => json!({"ok": false, "detail": format!("no action {a}")}),
        },
    }
}

/// Flatten a treeview reply (`rows` with `children`) into table rows.
fn flatten(
    rows: &Value,
    cols: &[&str],
    depth: usize,
    key: &[String],
    editable_at: usize,
    out: &mut Vec<Row>,
) {
    for r in rows.as_array().into_iter().flatten() {
        let f = &r["fields"];
        let name = f["Name"].as_str().unwrap_or_default().to_string();
        let mut k = key.to_vec();
        // a direction is known by its type (a cable's names say "to m1 (eth0)")
        k.push(match f["Type"].as_str() {
            Some(t @ ("inward" | "outward" | "leftward" | "rightward")) => t.to_string(),
            _ => name.clone(),
        });
        let children = r["children"]
            .as_array()
            .map(|c| !c.is_empty())
            .unwrap_or(false);
        let editable = !children && depth >= editable_at && f["_uneditable"] != true;
        out.push(Row {
            depth,
            cells: cols
                .iter()
                .map(|c| f[*c].as_str().unwrap_or_default().to_string())
                .collect(),
            editable: cols
                .iter()
                .enumerate()
                .map(|(i, _)| i > 0 && editable)
                .collect(),
            id: match f["File name"].as_str() {
                Some(cow) => cow.to_string(),
                None => k.join(" "),
            },
            key: k.clone(),
        });
        flatten(&r["children"], cols, depth + 1, &k, editable_at, out);
    }
}

impl Ui {
    pub(super) fn install_tables(self: &Rc<Self>) {
        let t = &self.tables;
        let ui = Rc::downgrade(self);
        t.interfaces.on_edit(move |row, col, text| {
            let Some(ui) = ui.upgrade() else { return };
            let (Some(node), Some(port)) = (row.key.first().cloned(), row.key.get(1).cloned())
            else {
                return;
            };
            let Some((_, slug)) = IFCONFIG.get(col.wrapping_sub(1)) else {
                return;
            };
            let slug = slug.to_string();
            ui.clone().edits(async move {
                let restart = ui.restart_choice_if_running(&node).await;
                let r = ui
                    .link
                    .request(format!("ifconfig-set {node} {port} {slug} {text}{restart}"))
                    .await;
                ui.report(&r);
                ui.refresh_tables();
            });
        });
        let ui = Rc::downgrade(self);
        t.defects.on_edit(move |row, col, text| {
            let Some(ui) = ui.upgrade() else { return };
            let Some((_, slug)) = DEFECTS.get(col.wrapping_sub(1)) else {
                return;
            };
            let slug = slug.to_string();
            let key = row.key.clone();
            ui.clone().edits(async move {
                let line = match key.as_slice() {
                    [node, port, dir] => {
                        let restart = ui.restart_choice_if_running(node).await;
                        format!("defects-set {node} {port} {dir} {slug} {text}{restart}")
                    }
                    [cable, dir] => format!("defects-set {cable} {dir} {slug} {text}"),
                    _ => return,
                };
                let r = ui.link.request(line).await;
                ui.report(&r);
                ui.refresh_tables();
            });
        });
        let ui = Rc::downgrade(self);
        t.history.on_edit(move |row, col, text| {
            let Some(ui) = ui.upgrade() else { return };
            if col != 3 {
                return;
            }
            let Some(cow) = row.cells.get(4).cloned() else {
                return;
            };
            ui.clone().edits(async move {
                let r = ui
                    .link
                    .request(format!("history-set {cow} comment -- {text}"))
                    .await;
                ui.report(&r);
                ui.refresh_tables();
            });
        });
        let ui = Rc::downgrade(self);
        t.documents.on_edit(move |row, col, text| {
            let (Some(ui), Some(column)) = (ui.upgrade(), DOCUMENTS.get(col)) else {
                return;
            };
            let id = row.id.clone();
            ui.clone().edits(async move {
                let job = move |st: &mut marionnet_core::project::State| {
                    marionnet_core::api::edit_document(st, &id, column, &text)
                };
                if ui.link.with_state(job).await != Some(true) {
                    ui.toast("The document could not be changed");
                }
                ui.refresh_tables();
            });
        });
        for table in [&t.interfaces, &t.defects, &t.history, &t.documents] {
            let ui = Rc::downgrade(self);
            table.on_missed(move || {
                if let Some(ui) = ui.upgrade() {
                    ui.refresh_tables();
                }
            });
        }
        let ui = Rc::downgrade(self);
        t.history.on_menu(move |_, x, y| {
            if let Some(ui) = ui.upgrade() {
                let view = ui.tables.history.view.upcast_ref();
                super::sim::popup_menu(view, &history_menu(), (x, y));
            }
        });
        for f in &t.filters {
            let ui = Rc::downgrade(self);
            f.connect_selected_notify(move |f| {
                let Some(ui) = ui.upgrade() else { return };
                if ui.tables.syncing.get() {
                    return;
                }
                let name = match f.selected() {
                    0 | gtk::INVALID_LIST_POSITION => None,
                    i => ui.tables.filter_names.borrow().get(i as usize - 1).cloned(),
                };
                *ui.tables.filter_name.borrow_mut() = name;
                ui.tables.show_filter();
                ui.refresh_tables();
            });
        }

        // actions
        let string = Some(glib::VariantTy::STRING);
        let add = |name: &str, f: fn(Rc<Ui>, String)| {
            let a = gio::SimpleAction::new(name, string);
            let ui = Rc::downgrade(self);
            a.connect_activate(move |_, p| {
                if let Some(ui) = ui.upgrade() {
                    f(ui, p.and_then(|v| v.get::<String>()).unwrap_or_default());
                }
            });
            self.window.add_action(&a);
            self.project_actions.borrow_mut().push(a);
        };
        add("history-action", |ui, p| {
            let Some((action, cow)) = p.split_once(' ') else {
                return;
            };
            let (action, cow) = (action.to_string(), cow.to_string());
            glib::spawn_future_local(async move { ui.history_action(&action, &cow).await });
        });
        add("history-selected", |ui, action| {
            let Some(cow) = ui
                .tables
                .history
                .selected()
                .and_then(|r| r.cells.get(4).cloned())
            else {
                ui.toast("Select a snapshot first");
                return;
            };
            glib::spawn_future_local(async move {
                let action = if action == "export" {
                    match ui.ask_variant_name().await {
                        Some(v) => format!("export:{v}"),
                        None => return,
                    }
                } else {
                    action
                };
                ui.history_action(&action, &cow).await;
            });
        });
        add("document-import-at", |ui, path| {
            glib::spawn_future_local(async move { ui.import_document(path.into()).await });
        });
        add("document-open", |ui, id| {
            glib::spawn_future_local(async move { ui.open_document(&id).await });
        });
        add("document-remove", |ui, id| {
            glib::spawn_future_local(async move { ui.remove_document(&id).await });
        });
        let plain = |name: &str, f: fn(Rc<Ui>)| {
            let a = gio::SimpleAction::new(name, None);
            let ui = Rc::downgrade(self);
            a.connect_activate(move |_, _| {
                if let Some(ui) = ui.upgrade() {
                    f(ui);
                }
            });
            self.window.add_action(&a);
            self.project_actions.borrow_mut().push(a);
        };
        plain("document-import", |ui| {
            glib::spawn_future_local(async move {
                let d = gtk::FileDialog::builder()
                    .title("Import a Document")
                    .modal(true)
                    .build();
                if let Some(p) = d
                    .open_future(Some(&ui.window))
                    .await
                    .ok()
                    .and_then(|f| f.path())
                {
                    ui.import_document(p).await;
                }
            });
        });
        plain("document-open-selected", |ui| {
            if let Some(id) = ui
                .tables
                .documents
                .selected()
                .and_then(|r| r.key.first().cloned())
            {
                glib::spawn_future_local(async move { ui.open_document(&id).await });
            }
        });
        plain("document-remove-selected", |ui| {
            if let Some(id) = ui
                .tables
                .documents
                .selected()
                .and_then(|r| r.key.first().cloned())
            {
                glib::spawn_future_local(async move {
                    if ui
                        .confirm(
                            "Remove this document?",
                            "Its file is removed from the project.",
                            "Remove",
                        )
                        .await
                    {
                        ui.remove_document(&id).await;
                    }
                });
            }
        });
    }

    /// An edit of a person goes to the core.
    pub(super) fn edits(&self, edit: impl std::future::Future<Output = ()> + 'static) {
        let others = self.tables.edits.take();
        let all = glib::spawn_future_local(async move {
            edit.await;
            if let Some(others) = others {
                let _ = others.await;
            }
        });
        self.tables.edits.replace(Some(all));
    }

    /// What is being written, in a cell or in a field of the panel, is given, and the core has
    /// it, with whatever there was to ask about it: it is a part of what is saved, left or started.
    pub(super) async fn texts_given(&self) {
        let field = GtkWindowExt::focus(&self.window);
        let field = field.and_then(|w| w.ancestor(adw::PreferencesRow::static_type()));
        field.inspect(|row| self.give_field(row));
        let t = &self.tables;
        for table in [&t.interfaces, &t.defects, &t.history, &t.documents] {
            table.give();
        }
        if let Some(edits) = t.edits.take() {
            let _ = edits.await;
        }
    }

    async fn restart_choice_if_running(&self, node: &str) -> &'static str {
        let running = self
            .canvas
            .model()
            .node(node)
            .is_some_and(|n| n.state.can_gracefully_shutdown());
        if running {
            self.restart_choice(node).await
        } else {
            ""
        }
    }

    pub async fn history_action(self: &Rc<Self>, action: &str, cow: &str) {
        let (a, c) = (action.to_string(), cow.to_string());
        if let Some(r) = self.link.with_server(move |s| history_job(s, &a, &c)).await {
            if self.report(&r) && action.starts_with("export:") {
                self.toast("The variant has been exported");
            }
        }
        self.refresh_tables();
    }

    async fn ask_variant_name(&self) -> Option<String> {
        let entry = gtk::Entry::builder().activates_default(true).build();
        let d = adw::AlertDialog::new(
            Some("Export as Variant"),
            Some("The name must begin with a letter and can contain letters, numbers, dashes and underscores."),
        );
        d.set_extra_child(Some(&entry));
        d.add_responses(&[("cancel", "Cancel"), ("export", "Export")]);
        d.set_default_response(Some("export"));
        d.set_close_response("cancel");
        d.set_focus(Some(&entry));
        let answer = self.ask(d).await;
        let name = entry.text().trim().to_string();
        (answer == "export" && !name.is_empty()).then_some(name)
    }

    pub async fn import_document(self: &Rc<Self>, path: std::path::PathBuf) {
        let p = path.clone();
        let r = self
            .link
            .with_state(move |st| marionnet_core::api::import_document(st, &p))
            .await;
        match r {
            Some(Ok(_)) => self.toast(&format!("{} imported", path.display())),
            Some(Err(why)) => self.toast(&why),
            None => {}
        }
        self.refresh_tables();
    }

    async fn open_document(&self, id: &str) {
        let id = id.to_string();
        let p = self
            .link
            .read_state(move |st| marionnet_core::api::document_path(st, &id))
            .await
            .flatten();
        if let Some(p) = p {
            let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&p)));
            if let Err(e) = launcher.launch_future(Some(&self.window)).await {
                self.toast(&format!("The document could not be opened: {e}"));
            }
        }
    }

    pub async fn remove_document(self: &Rc<Self>, id: &str) {
        let id = id.to_string();
        let done = self
            .link
            .with_state(move |st| marionnet_core::api::remove_document(st, &id))
            .await;
        if done != Some(true) {
            self.toast("The document could not be removed");
        }
        self.refresh_tables();
    }

    /// Read the tables again (the visible one, or all when `all`).
    pub fn refresh_tables(self: &Rc<Self>) {
        let ui = self.clone();
        glib::spawn_future_local(async move {
            ui.load_tables().await;
        });
    }

    /// Read every table now. `false`: another reading began meanwhile, and shows its rows in
    /// place of this one's (tests: read again, then look at the rows).
    pub async fn load_tables(self: &Rc<Self>) -> bool {
        let t = &self.tables;
        let generation = t.generation.get() + 1;
        t.generation.set(generation);
        let current = || t.generation.get() == generation;
        // the filter: every component, or one
        let names: Vec<String> = self
            .canvas
            .model()
            .nodes
            .iter()
            .map(|n| n.name.clone())
            .collect();
        if *t.filter_names.borrow() != names {
            let mut shown = vec!["All components".to_string()];
            shown.extend(names.iter().cloned());
            let strs: Vec<&str> = shown.iter().map(String::as_str).collect();
            t.syncing.set(true);
            for f in &t.filters {
                f.set_model(Some(&gtk::StringList::new(&strs)));
            }
            t.syncing.set(false);
            *t.filter_names.borrow_mut() = names.clone();
            t.show_filter();
        }
        let only: Option<String> = t.filter_name.borrow().clone();
        let keep = |rows: Vec<Row>| -> Vec<Row> {
            match &only {
                None => rows,
                Some(n) => rows
                    .into_iter()
                    .filter(|r| r.key.first() == Some(n))
                    .collect(),
            }
        };
        let mut cols = vec!["Name"];
        cols.extend(IFCONFIG.iter().map(|(c, _)| *c));
        let ifc = self.link.read_verb("ifconfig").await;
        let mut rows = vec![];
        flatten(&ifc["rows"], &cols, 0, &[], 1, &mut rows);
        if !current() {
            return false;
        }
        t.interfaces.set_rows(keep(rows));
        let mut cols = vec!["Name"];
        cols.extend(DEFECTS.iter().map(|(c, _)| *c));
        let d = self.link.read_verb("defects").await;
        let mut rows = vec![];
        flatten(&d["rows"], &cols, 0, &[], 1, &mut rows);
        if !current() {
            return false;
        }
        t.defects.set_rows(keep(rows));
        let h = self.link.read_verb("history").await;
        let mut rows = vec![];
        flatten(&h["rows"], &HISTORY, 0, &[], 0, &mut rows);
        for r in &mut rows {
            r.editable = (0..HISTORY.len()).map(|i| i == 3).collect();
        }
        if !current() {
            return false;
        }
        t.history.set_rows(keep(rows));
        let read = |st: &marionnet_core::project::State| {
            let theirs = st.net.documents.editable_headers();
            let editable: Vec<bool> = DOCUMENTS.iter().map(|c| theirs.contains(c)).collect();
            let row = |r: &TvRow| Row {
                depth: 0,
                cells: DOCUMENTS.iter().map(|c| r.str(c)).collect(),
                editable: editable.clone(),
                key: vec![r.id.clone()],
                id: r.id.clone(),
            };
            st.net.documents.rows.iter().map(row).collect::<Vec<Row>>()
        };
        let documents = self.link.read_state(read).await.unwrap_or_default();
        if !current() {
            return false;
        }
        t.documents.set_rows(documents);
        true
    }
}
