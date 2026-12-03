// The main window: header bar, views, simulation bar, toasts.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Everything here runs on the GTK main thread and talks to the core only through the
//! [`CoreLink`] (requests and events), never through its lock.
//!
//! Actions (`win.*`) are the single entry point of every gesture: the menus and the buttons
//! activate them, and so do the tests. Those which need a file have two forms: `win.open`
//! asks with a file chooser, `win.open-at` takes the path as a parameter.

use crate::link::CoreLink;
use adw::prelude::*;
use gtk::{gio, glib};
use marionnet_core::events::Event;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// What the window knows of the project (from the core's events).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectView {
    pub active: bool,
    pub file: Option<PathBuf>,
    pub saved: bool,
}

/// A component as `ls` lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Component {
    pub name: String,
    pub kind: String,
    pub state: String,
}

pub struct Ui {
    pub window: adw::ApplicationWindow,
    pub link: CoreLink,
    app: adw::Application,
    toasts: adw::ToastOverlay,
    topology: gtk::Stack,
    components: gtk::ListBox,
    project_label: gtk::Label,
    project: RefCell<ProjectView>,
    listed: RefCell<Vec<Component>>,
    toast_log: RefCell<Vec<String>>,
    refresh_pending: Cell<bool>,
    /// For tests: the answer to give instead of asking ("save", "discard", "cancel").
    answer: RefCell<Option<String>>,
    /// The actions that need an open project.
    project_actions: RefCell<Vec<gio::SimpleAction>>,
}

const EXAM_BANNER: &str =
    "Exam mode: powering off, and removing components which have run, are disabled";

fn status_page(icon: &str, title: &str, description: &str) -> adw::StatusPage {
    adw::StatusPage::builder()
        .icon_name(icon)
        .title(title)
        .description(description)
        .build()
}

fn button(icon: &str, label: &str, action: &str, tooltip: &str) -> gtk::Button {
    let content = adw::ButtonContent::builder()
        .icon_name(icon)
        .label(label)
        .build();
    gtk::Button::builder()
        .child(&content)
        .action_name(action)
        .tooltip_text(tooltip)
        .build()
}

impl Ui {
    /// Build the window of `app`, wired to `link`.
    pub fn build(app: &adw::Application, link: CoreLink) -> Rc<Ui> {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Marionnet")
            .default_width(1200)
            .default_height(800)
            .build();

        // header bar: project menu, view switcher, main menu
        let header = adw::HeaderBar::new();
        let project_menu = gio::Menu::new();
        let s1 = gio::Menu::new();
        s1.append(Some("New…"), Some("win.new"));
        s1.append(Some("Open…"), Some("win.open"));
        let s2 = gio::Menu::new();
        s2.append(Some("Save"), Some("win.save"));
        s2.append(Some("Save As…"), Some("win.save-as"));
        s2.append(Some("Copy To…"), Some("win.copy-to"));
        let s3 = gio::Menu::new();
        s3.append(Some("Close"), Some("win.close-project"));
        project_menu.append_section(None, &s1);
        project_menu.append_section(None, &s2);
        project_menu.append_section(None, &s3);
        header.pack_start(
            &gtk::MenuButton::builder()
                .label("Project")
                .menu_model(&project_menu)
                .build(),
        );
        let main_menu = gio::Menu::new();
        main_menu.append(Some("Preferences"), Some("app.preferences"));
        main_menu.append(Some("About Marionnet"), Some("app.about"));
        main_menu.append(Some("Quit"), Some("app.quit"));
        header.pack_end(
            &gtk::MenuButton::builder()
                .icon_name("open-menu-symbolic")
                .menu_model(&main_menu)
                .primary(true)
                .tooltip_text("Main menu")
                .build(),
        );

        // the views
        let stack = adw::ViewStack::new();
        let topology = gtk::Stack::new();
        let empty = status_page(
            "network-workgroup-symbolic",
            "No project",
            "Create a new project or open an existing one.",
        );
        let buttons = gtk::Box::builder()
            .spacing(12)
            .halign(gtk::Align::Center)
            .build();
        let new_b = gtk::Button::builder()
            .label("New Project…")
            .action_name("win.new")
            .css_classes(["pill", "suggested-action"])
            .build();
        let open_b = gtk::Button::builder()
            .label("Open…")
            .action_name("win.open")
            .css_classes(["pill"])
            .build();
        buttons.append(&new_b);
        buttons.append(&open_b);
        empty.set_child(Some(&buttons));
        topology.add_named(&empty, Some("empty"));
        let components = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .valign(gtk::Align::Start)
            .css_classes(["boxed-list"])
            .build();
        let clamp = adw::Clamp::builder()
            .maximum_size(720)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(12)
            .margin_end(12)
            .child(&components)
            .build();
        topology.add_named(
            &gtk::ScrolledWindow::builder().child(&clamp).build(),
            Some("project"),
        );
        topology.set_visible_child_name("empty");
        stack.add_titled_with_icon(
            &topology,
            Some("topology"),
            "Topology",
            "network-workgroup-symbolic",
        );
        for (name, title, icon, what) in [
            (
                "interfaces",
                "Interfaces",
                "network-wired-symbolic",
                "The addresses of the machines' and routers' interfaces.",
            ),
            (
                "defects",
                "Defects",
                "network-error-symbolic",
                "Loss, delay, duplication and flipped bits of ports and cables.",
            ),
            (
                "snapshots",
                "Snapshots",
                "document-open-recent-symbolic",
                "The saved disk states of the machines and routers.",
            ),
            (
                "documents",
                "Documents",
                "text-x-generic-symbolic",
                "The documents of the project.",
            ),
        ] {
            stack.add_titled_with_icon(&status_page(icon, title, what), Some(name), title, icon);
        }
        header.set_title_widget(Some(
            &adw::ViewSwitcher::builder()
                .stack(&stack)
                .policy(adw::ViewSwitcherPolicy::Wide)
                .build(),
        ));

        let banner = adw::Banner::new(EXAM_BANNER);
        banner.set_revealed(marionnet_core::config::options().exam);

        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&stack));

        // the simulation bar
        let bar = gtk::ActionBar::new();
        let project_label = gtk::Label::builder()
            .label("No project")
            .css_classes(["dim-label"])
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        bar.pack_start(&project_label);
        bar.pack_end(&button(
            "system-shutdown-symbolic",
            "Power Off All",
            "win.poweroff-all",
            "Ungracefully shut down every component, as in a power cut",
        ));
        bar.pack_end(&button(
            "media-playback-stop-symbolic",
            "Stop All",
            "win.stop-all",
            "Gracefully stop every component",
        ));
        bar.pack_end(&button(
            "media-playback-start-symbolic",
            "Start All",
            "win.start-all",
            "Start every component",
        ));

        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.add_top_bar(&banner);
        view.set_content(Some(&toasts));
        view.add_bottom_bar(&bar);
        window.set_content(Some(&view));

        let ui = Rc::new(Ui {
            window,
            link,
            app: app.clone(),
            toasts,
            topology,
            components,
            project_label,
            project: RefCell::default(),
            listed: RefCell::default(),
            toast_log: RefCell::default(),
            refresh_pending: Cell::new(false),
            answer: RefCell::default(),
            project_actions: RefCell::default(),
        });
        ui.install_actions();
        ui.listen();
        {
            let ui2 = ui.clone();
            ui.window.connect_close_request(move |_| {
                let ui = ui2.clone();
                glib::spawn_future_local(async move { ui.quit().await });
                glib::Propagation::Stop
            });
        }
        ui.update_project(ProjectView::default());
        ui
    }

    // ---- state, as the tests see it -----------------------------------------------------

    pub fn project(&self) -> ProjectView {
        self.project.borrow().clone()
    }

    pub fn components(&self) -> Vec<Component> {
        self.listed.borrow().clone()
    }

    pub fn toasts_shown(&self) -> Vec<String> {
        self.toast_log.borrow().clone()
    }

    /// Answer the next questions with `answer` instead of asking (tests).
    pub fn set_answer(&self, answer: Option<&str>) {
        *self.answer.borrow_mut() = answer.map(String::from);
    }

    // ---- events ---------------------------------------------------------------------------

    fn listen(self: &Rc<Self>) {
        let rx = self.link.events();
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(e) = rx.recv().await {
                let Some(ui) = ui.upgrade() else { break };
                ui.apply(e);
            }
        });
    }

    fn apply(self: &Rc<Self>, e: Event) {
        match e {
            Event::ProjectChanged {
                active,
                file,
                saved,
            } => {
                self.update_project(ProjectView {
                    active,
                    file,
                    saved,
                });
                self.schedule_refresh();
            }
            Event::Notification(n) => self.toast(&n.title),
            Event::Traffic { .. } => {}
            _ => self.schedule_refresh(),
        }
    }

    fn update_project(&self, p: ProjectView) {
        let name = p
            .file
            .as_ref()
            .and_then(|f| f.file_stem())
            .map(|s| s.to_string_lossy().into_owned());
        let title = match (&name, p.active, p.saved) {
            (Some(n), true, false) => format!("• {n} — Marionnet"),
            (Some(n), true, true) => format!("{n} — Marionnet"),
            _ => "Marionnet".into(),
        };
        self.window.set_title(Some(&title));
        self.project_label
            .set_label(&match (&p.file, p.active, p.saved) {
                (Some(f), true, false) => format!("{} (unsaved changes)", f.display()),
                (Some(f), true, true) => f.display().to_string(),
                _ => "No project".into(),
            });
        self.topology
            .set_visible_child_name(if p.active { "project" } else { "empty" });
        for a in self.project_actions.borrow().iter() {
            a.set_enabled(p.active);
        }
        if p.active {
            if let Some(a) = self
                .window
                .lookup_action("poweroff-all")
                .and_then(|a| a.downcast::<gio::SimpleAction>().ok())
            {
                a.set_enabled(marionnet_core::config::options().poweroff_allowed());
            }
        }
        *self.project.borrow_mut() = p;
    }

    /// Refetch what is shown, at most once per main-loop turn (events come in bursts).
    fn schedule_refresh(self: &Rc<Self>) {
        if self.refresh_pending.replace(true) {
            return;
        }
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let v = ui.link.request("ls").await;
            ui.refresh_pending.set(false);
            ui.show_components(&v);
        });
    }

    fn show_components(&self, ls: &Value) {
        let list: Vec<Component> = ls["nodes"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|n| Component {
                        name: n["name"].as_str().unwrap_or("").into(),
                        kind: n["kind"].as_str().unwrap_or("").into(),
                        state: n["state"].as_str().unwrap_or("").into(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        while let Some(row) = self.components.first_child() {
            self.components.remove(&row);
        }
        for c in &list {
            let row = adw::ActionRow::builder()
                .title(&c.name)
                .subtitle(&c.kind)
                .build();
            row.add_suffix(&gtk::Label::new(Some(&c.state)));
            self.components.append(&row);
        }
        *self.listed.borrow_mut() = list;
    }

    pub fn toast(&self, title: &str) {
        let t = adw::Toast::new(&glib::markup_escape_text(title));
        t.set_timeout(5);
        self.toasts.add_toast(t);
        self.toast_log.borrow_mut().push(title.to_string());
    }

    /// The reply of a request: its `detail` as a toast when it is a refusal.
    fn report(&self, reply: &Value) -> bool {
        let ok = reply["ok"] == true;
        if !ok {
            self.toast(
                reply["detail"]
                    .as_str()
                    .unwrap_or("the request was refused"),
            );
        }
        ok
    }

    // ---- actions --------------------------------------------------------------------------

    fn install_actions(self: &Rc<Self>) {
        let string = Some(glib::VariantTy::STRING);
        let add = |name: &str,
                   param: Option<&glib::VariantTy>,
                   needs_project: bool,
                   f: fn(Rc<Ui>, Option<String>)| {
            let a = gio::SimpleAction::new(name, param);
            let ui = Rc::downgrade(self);
            a.connect_activate(move |_, p| {
                if let Some(ui) = ui.upgrade() {
                    f(ui, p.and_then(|v| v.get::<String>()));
                }
            });
            self.window.add_action(&a);
            if needs_project {
                self.project_actions.borrow_mut().push(a);
            }
        };
        add("new", None, false, |ui, _| {
            glib::spawn_future_local(async move {
                if let Some(p) = ui.choose_file(true, "New Project").await {
                    ui.new_project(&p).await;
                }
            });
        });
        add("new-at", string, false, |ui, p| {
            glib::spawn_future_local(async move {
                if let Some(p) = p {
                    ui.new_project(Path::new(&p)).await;
                }
            });
        });
        add("open", None, false, |ui, _| {
            glib::spawn_future_local(async move {
                if let Some(p) = ui.choose_file(false, "Open Project").await {
                    ui.open_project(&p).await;
                }
            });
        });
        add("open-at", string, false, |ui, p| {
            glib::spawn_future_local(async move {
                if let Some(p) = p {
                    ui.open_project(Path::new(&p)).await;
                }
            });
        });
        add("save", None, true, |ui, _| {
            glib::spawn_future_local(async move {
                let r = ui.link.request("save").await;
                if ui.report(&r) {
                    ui.toast("Project saved");
                }
            });
        });
        add("save-as", None, true, |ui, _| {
            glib::spawn_future_local(async move {
                if let Some(p) = ui.choose_file(true, "Save Project As").await {
                    ui.save_as(&p).await;
                }
            });
        });
        add("save-as-at", string, true, |ui, p| {
            glib::spawn_future_local(async move {
                if let Some(p) = p {
                    ui.save_as(Path::new(&p)).await;
                }
            });
        });
        add("copy-to", None, true, |ui, _| {
            glib::spawn_future_local(async move {
                if let Some(p) = ui.choose_file(true, "Copy Project To").await {
                    ui.copy_to(&p).await;
                }
            });
        });
        add("copy-to-at", string, true, |ui, p| {
            glib::spawn_future_local(async move {
                if let Some(p) = p {
                    ui.copy_to(Path::new(&p)).await;
                }
            });
        });
        add("close-project", None, true, |ui, _| {
            glib::spawn_future_local(async move {
                ui.close_project().await;
            });
        });
        add("start-all", None, true, |ui, _| {
            glib::spawn_future_local(async move {
                let r = ui.link.request("start-all").await;
                ui.report(&r);
            });
        });
        add("stop-all", None, true, |ui, _| {
            glib::spawn_future_local(async move {
                if ui
                    .confirm(
                        "Stop all components?",
                        "Are you sure that you want to stop all the running components?",
                        "Stop All",
                    )
                    .await
                {
                    let r = ui.link.request("shutdown-all").await;
                    ui.report(&r);
                }
            });
        });
        add("poweroff-all", None, true, |ui, _| {
            glib::spawn_future_local(async move {
                if ui
                    .confirm(
                        "Power off all components?",
                        "Are you sure that you want to power off all the running components? It is also possible to shut them down gracefully.",
                        "Power Off All",
                    )
                    .await
                {
                    let r = ui.link.request("poweroff-all").await;
                    ui.report(&r);
                }
            });
        });
    }

    // ---- questions ------------------------------------------------------------------------

    async fn ask(&self, dialog: adw::AlertDialog) -> String {
        if let Some(a) = self.answer.borrow().clone() {
            return a;
        }
        dialog.choose_future(Some(&self.window)).await.to_string()
    }

    async fn confirm(&self, heading: &str, body: &str, verb: &str) -> bool {
        let d = adw::AlertDialog::new(Some(heading), Some(body));
        d.add_responses(&[("cancel", "Cancel"), ("ok", verb)]);
        d.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
        d.set_close_response("cancel");
        matches!(self.ask(d).await.as_str(), "ok" | "save" | "discard")
    }

    /// What to do with unsaved changes before leaving the project: `Some(" --save")`,
    /// `Some(" --no-save")`, `Some("")` (nothing to save), `None` (cancelled).
    async fn leave_policy(&self) -> Option<&'static str> {
        let p = self.project();
        if !p.active || p.saved {
            return Some("");
        }
        let d = adw::AlertDialog::new(
            Some("Save changes?"),
            Some("The current project has unsaved changes. Do you want to save them first?"),
        );
        d.add_responses(&[
            ("cancel", "Cancel"),
            ("discard", "Discard"),
            ("save", "Save"),
        ]);
        d.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        d.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("save"));
        d.set_close_response("cancel");
        match self.ask(d).await.as_str() {
            "save" => Some(" --save"),
            "discard" => Some(" --no-save"),
            _ => None,
        }
    }

    async fn choose_file(&self, save: bool, title: &str) -> Option<PathBuf> {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Marionnet projects"));
        filter.add_pattern("*.mar");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let d = gtk::FileDialog::builder()
            .title(title)
            .modal(true)
            .filters(&filters)
            .build();
        let f = if save {
            d.set_initial_name(Some("lab.mar"));
            d.save_future(Some(&self.window)).await
        } else {
            d.open_future(Some(&self.window)).await
        };
        let p = f.ok()?.path()?;
        Some(if save && p.extension().is_none() {
            p.with_extension("mar")
        } else {
            p
        })
    }

    // ---- project ---------------------------------------------------------------------------

    pub async fn new_project(&self, path: &Path) {
        let Some(policy) = self.leave_policy().await else {
            return;
        };
        let r = self
            .link
            .request(format!("new {}{policy}", path.display()))
            .await;
        self.report(&r);
    }

    pub async fn open_project(&self, path: &Path) {
        let Some(policy) = self.leave_policy().await else {
            return;
        };
        if self.project().active {
            let r = self.link.request(format!("close{policy}")).await;
            if !self.report(&r) {
                return;
            }
        }
        let r = self.link.request(format!("open {}", path.display())).await;
        self.report(&r);
    }

    pub async fn save_as(&self, path: &Path) {
        let r = self
            .link
            .request(format!("save-as {}", path.display()))
            .await;
        if self.report(&r) {
            self.toast("Project saved");
        }
    }

    pub async fn copy_to(&self, path: &Path) {
        let p = path.to_path_buf();
        let r = self
            .link
            .with_state(move |st| marionnet_core::api::copy_to(st, &p))
            .await;
        match r {
            Some(Ok(())) => self.toast(&format!("Project copied to {}", path.display())),
            Some(Err(e)) => self.toast(&format!("Copying the project failed: {e}")),
            None => {}
        }
    }

    pub async fn close_project(&self) {
        let Some(policy) = self.leave_policy().await else {
            return;
        };
        let r = self.link.request(format!("close{policy}")).await;
        self.report(&r);
    }

    /// Leave: the project is closed (saved or not, as the user says; its components are
    /// powered off), what the close did not give back is released, and the application ends.
    pub async fn quit(&self) {
        let Some(policy) = self.leave_policy().await else {
            return;
        };
        if self.project().active {
            let r = self.link.request(format!("close{policy}")).await;
            if !self.report(&r) {
                return;
            }
        }
        let _ = self.link.with_state(|st| st.close()).await;
        marionnet_core::host::at_exit();
        self.app.quit();
    }
}
