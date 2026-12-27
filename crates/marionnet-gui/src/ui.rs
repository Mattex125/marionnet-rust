// The main window: header bar, views, simulation bar, toasts.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Everything here runs on the GTK main thread and talks to the core only through the
//! [`CoreLink`] (requests and events), never through its lock.
//!
//! Actions (`win.*`) are the single entry point of every gesture: the menus and the buttons
//! activate them, and so do the tests. Those which need a file have two forms: `win.open`
//! asks with a file chooser, `win.open-at` takes the path as a parameter.

mod edit;
mod inspector;
mod keys;
mod presets;
pub use inspector::validate;
mod sim;
mod tables;

use crate::canvas::model::VNode;
use crate::canvas::Canvas;
use crate::link::CoreLink;
use crate::scene::Scene;
use adw::prelude::*;
use gtk::{gio, glib};
use marionnet_core::control::{Reply, Server};
use marionnet_core::events::Event;
use marionnet_core::inventory::Inventory;
use marionnet_core::project::{Notification, State};
use marionnet_core::recovery::Leftover;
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

/// A component as the canvas shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Component {
    pub name: String,
    pub kind: String,
    pub state: String,
}

/// The characters of a toast that are seen in the narrowest window: GTK cuts the rest.
const TOAST_LENGTH: usize = 60;

const STOP_FIRST: &str = "Stop the running components before saving the project";

fn escape(text: &str) -> String {
    glib::markup_escape_text(text).to_string()
}

/// Something that takes its time, off the main loop.
async fn blocking<T: Send + Default + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    gio::spawn_blocking(f).await.unwrap_or_default()
}

/// Is there a machine that can start? (An image is there also while it is being installed.)
fn machines_are_installed() -> bool {
    Inventory::discover().has_a_machine()
}

/// A dialog with a text to read (Pango markup): it scrolls, and can be copied.
fn text_dialog(heading: Option<&str>, markup: &str) -> adw::AlertDialog {
    let label = gtk::Label::builder()
        .label(markup)
        .use_markup(true)
        .xalign(0.0)
        .yalign(0.0)
        .wrap(true)
        .selectable(true)
        .build();
    let sw = gtk::ScrolledWindow::builder()
        .child(&label)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(360)
        .width_request(480)
        .build();
    let d = adw::AlertDialog::new(heading, None);
    d.set_extra_child(Some(&sw));
    d.add_responses(&[("ok", "OK")]);
    d.set_default_response(Some("ok"));
    d
}

pub struct Ui {
    pub window: adw::ApplicationWindow,
    pub link: CoreLink,
    app: adw::Application,
    toasts: adw::ToastOverlay,
    topology: gtk::Stack,
    pub canvas: Rc<Canvas>,
    inspector: inspector::Inspector,
    /// The tables of the other views.
    pub tables: tables::Tables,
    views: adw::ViewStack,
    /// The templates of the dock.
    templates_box: gtk::Box,
    /// The canvas, and the inspector beside it.
    split: adw::OverlaySplitView,
    project_label: gtk::Label,
    /// "No guest images are installed", as long as it is so.
    no_images: adw::Banner,
    project: RefCell<ProjectView>,
    /// The last scene read from the core.
    scene: RefCell<Scene>,
    /// Graphviz is placing components: one placement at a time.
    placing: Cell<bool>,
    toast_log: RefCell<Vec<String>>,
    /// The answer to the last thing the user did.
    last_toast: RefCell<Option<adw::Toast>>,
    refresh_pending: Cell<bool>,
    /// Something changed while a refresh was reading: read again once it is done.
    refresh_again: Cell<bool>,
    /// For tests: the answer to give instead of asking ("save", "discard", "cancel").
    answer: RefCell<Option<String>>,
    /// The actions that need an open project.
    project_actions: RefCell<Vec<gio::SimpleAction>>,
    /// It is quitting, or asking whether to.
    leaving: Cell<bool>,
    /// What keeps the desktop from ending the user's session without a word, while there is
    /// something to save.
    unsaved: Cell<u32>,
}

/// Every button that shows only an icon gets its tooltip as accessible name (a screen reader
/// would otherwise say nothing about it). Run on a part of the window once it is built.
pub fn name_icon_buttons(root: &gtk::Widget) {
    let mut stack = vec![root.clone()];
    while let Some(w) = stack.pop() {
        let icon_only = if let Some(b) = w.downcast_ref::<gtk::Button>() {
            b.label().is_none() && b.child().is_none_or(|c| c.is::<gtk::Image>())
        } else if let Some(b) = w.downcast_ref::<gtk::MenuButton>() {
            b.label().is_none() && b.child().is_none()
        } else {
            false
        };
        if icon_only {
            if let Some(t) = w.tooltip_text() {
                w.update_property(&[gtk::accessible::Property::Label(&t)]);
            }
        }
        let mut c = w.first_child();
        while let Some(x) = c {
            c = x.next_sibling();
            stack.push(x);
        }
    }
}

/// The icon-only buttons of a part of the window that have no tooltip, hence no name (tests).
pub fn unnamed_icon_buttons(root: &gtk::Widget) -> Vec<String> {
    let mut out = vec![];
    let mut stack = vec![root.clone()];
    while let Some(w) = stack.pop() {
        let icon = if let Some(b) = w.downcast_ref::<gtk::Button>() {
            (b.label().is_none() && b.child().is_none_or(|c| c.is::<gtk::Image>()))
                .then(|| b.icon_name().map(|s| s.to_string()).unwrap_or_default())
        } else if let Some(b) = w.downcast_ref::<gtk::MenuButton>() {
            (b.label().is_none() && b.child().is_none())
                .then(|| b.icon_name().map(|s| s.to_string()).unwrap_or_default())
        } else {
            None
        };
        // the window's own controls and a toast's dismiss button are named by GTK and
        // libadwaita themselves
        let own = w.ancestor(gtk::WindowControls::static_type()).is_some()
            || std::iter::successors(w.parent(), |p| p.parent())
                .any(|p| p.type_().name() == "AdwToastWidget");
        if let Some(icon) = icon {
            if w.tooltip_text().is_none_or(|t| t.is_empty()) && !own && w.is_visible() {
                let mut chain = vec![];
                let mut p = w.parent();
                while let Some(x) = p {
                    chain.push(x.type_().name().to_string());
                    p = x.parent();
                }
                out.push(format!(
                    "{} ({icon}) in {}",
                    w.type_().name(),
                    chain.join(" < ")
                ));
            }
        }
        let mut c = w.first_child();
        while let Some(x) = c {
            c = x.next_sibling();
            stack.push(x);
        }
    }
    out
}

/// The floating toolbar of the canvas: zoom, arrangement, labels, export.
fn canvas_toolbar() -> gtk::Box {
    let bar = gtk::Box::builder()
        .spacing(4)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Start)
        .margin_top(12)
        .margin_end(12)
        .css_classes(["toolbar", "card"])
        .build();
    let icon = |icon: &str, action: &str, tip: &str| {
        gtk::Button::builder()
            .icon_name(icon)
            .action_name(action)
            .tooltip_text(tip)
            .css_classes(["flat"])
            .build()
    };
    bar.append(&icon(
        "zoom-out-symbolic",
        "win.zoom-out",
        "Zoom out (Ctrl+minus)",
    ));
    bar.append(&icon(
        "zoom-in-symbolic",
        "win.zoom-in",
        "Zoom in (Ctrl+plus)",
    ));
    bar.append(&icon(
        "zoom-fit-best-symbolic",
        "win.zoom-fit",
        "Show everything (Ctrl+0)",
    ));

    // auto-arrange: the options of the oracle's tuning bar that make sense here
    let pop = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    let direction = gtk::DropDown::from_strings(&["Top to bottom", "Left to right"]);
    let spacing = gtk::SpinButton::with_range(0.1, 5.0, 0.1);
    spacing.set_value(0.5);
    spacing.set_digits(1);
    let curved = gtk::Switch::builder().valign(gtk::Align::Center).build();
    let grid = gtk::Grid::builder()
        .row_spacing(8)
        .column_spacing(12)
        .build();
    for (row, (label, w)) in [
        ("Direction", direction.clone().upcast::<gtk::Widget>()),
        ("Spacing (inches)", spacing.clone().upcast()),
        ("Curved lines (classic drawing)", curved.clone().upcast()),
    ]
    .into_iter()
    .enumerate()
    {
        let l = gtk::Label::builder().label(label).xalign(0.0).build();
        grid.attach(&l, 0, row as i32, 1, 1);
        grid.attach(&w, 1, row as i32, 1, 1);
    }
    pop.append(&grid);
    let apply = gtk::Button::builder()
        .label("Arrange All")
        .css_classes(["suggested-action"])
        .build();
    apply.connect_clicked(move |b| {
        let rankdir = if direction.selected() == 1 {
            "LR"
        } else {
            "TB"
        };
        let p = format!("{rankdir} {} {}", spacing.value(), curved.is_active());
        let _ = WidgetExt::activate_action(b, "win.arrange-with", Some(&p.to_variant()));
    });
    pop.append(&apply);
    let popover = gtk::Popover::builder().child(&pop).build();
    bar.append(
        &gtk::MenuButton::builder()
            .icon_name("view-grid-symbolic")
            .tooltip_text("Arrange the components with Graphviz")
            .popover(&popover)
            .css_classes(["flat"])
            .build(),
    );

    let view = gio::Menu::new();
    view.append(Some("Port Names"), Some("win.show-ports"));
    view.append(Some("IP Addresses"), Some("win.show-addresses"));
    let export = gio::Menu::new();
    export.append(Some("PNG Image…"), Some("win.export-png"));
    export.append(Some("SVG Image…"), Some("win.export-svg"));
    export.append(
        Some("Graphviz Source (Classic Drawing)…"),
        Some("win.export-dot"),
    );
    let menu = gio::Menu::new();
    menu.append_section(Some("Labels"), &view);
    menu.append_section(Some("Export"), &export);
    bar.append(
        &gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text("Labels and export")
            .menu_model(&menu)
            .css_classes(["flat"])
            .build(),
    );
    bar
}

/// Take the keyboard's focus and the pointer off `w` and what it holds, before that goes away.
/// GTK (4.14) goes on giving the keys to what is no longer in the window, until the next frame,
/// and if the window becomes the active one before that, the program dies. It dies too (before
/// 4.18) when the window is laid out with the pointer on a menu that is gone: the pointer comes
/// back on a menu that has just been closed, with what the screen had said of it before.
fn leave(w: &gtk::Widget) {
    if let Some(root) = w.root() {
        if root.focus().is_some_and(|f| f.is_ancestor(w)) {
            root.set_focus(None::<&gtk::Widget>);
        }
    }
    // (GTK looks again for what is under the pointer)
    let sensitive = w.get_sensitive();
    w.set_sensitive(!sensitive);
    w.set_sensitive(sensitive);
}

/// Take a menu away, once it has been closed. The keyboard, if the menu has it, goes back to
/// what the menu was opened on: GTK would do it with the next frame, and give it to the first
/// button of the window when the menu is already gone.
fn gone_when_closed(menu: &gtk::Popover) {
    menu.connect_closed(|menu| {
        let focus = menu.root().and_then(|r| r.focus());
        if focus.is_some_and(|f| f.is_ancestor(menu)) {
            std::iter::successors(menu.parent(), |w| w.parent()).any(|w| w.grab_focus());
        }
        let menu = menu.clone();
        glib::idle_add_local_once(move || {
            leave(menu.upcast_ref());
            menu.unparent();
        });
    });
}

fn exam_banner(delete_allowed: bool) -> &'static str {
    if delete_allowed {
        "Exam mode: powering off is disabled"
    } else {
        "Exam mode: powering off, and removing components which have run, are disabled"
    }
}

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
        s1.append(Some("Import Kathará Lab…"), Some("win.import-kathara"));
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
        main_menu.append(Some("System Check"), Some("app.system-check"));
        main_menu.append(Some("Preferences"), Some("app.preferences"));
        main_menu.append(Some("Keyboard Shortcuts"), Some("app.shortcuts"));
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
        let canvas = Canvas::new();
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&canvas.area));
        overlay.add_overlay(&canvas_toolbar());
        let page = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let (dock, templates_box) = edit::dock();
        page.append(&dock);
        page.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        page.append(&overlay);
        let inspector = inspector::Inspector::new();
        let split = adw::OverlaySplitView::builder()
            .content(&page)
            .sidebar(&inspector.root)
            .sidebar_position(gtk::PackType::End)
            .show_sidebar(false)
            .min_sidebar_width(320.0)
            .max_sidebar_width(420.0)
            .build();
        topology.add_named(&split, Some("project"));
        topology.set_visible_child_name("empty");
        stack.add_titled_with_icon(
            &topology,
            Some("topology"),
            "Topology",
            "network-workgroup-symbolic",
        );
        let (tables, table_pages) = tables::Tables::new();
        for (name, title, icon, page) in &table_pages {
            stack.add_titled_with_icon(page, Some(name), title, icon);
        }
        header.set_title_widget(Some(
            &adw::ViewSwitcher::builder()
                .stack(&stack)
                .policy(adw::ViewSwitcherPolicy::Wide)
                .build(),
        ));

        let options = marionnet_core::config::options();
        let banner = adw::Banner::new(exam_banner(options.delete_allowed()));
        banner.set_revealed(options.exam);

        // no guest image: nothing but switches, hubs and cables can start
        let no_images = adw::Banner::builder()
            .title("No guest images are installed: machines and routers cannot start")
            .button_label("System Check")
            .action_name("app.system-check")
            .build();
        no_images.set_revealed(!machines_are_installed());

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
        let more = gio::Menu::new();
        more.append(Some("Suspend All"), Some("win.suspend-all"));
        more.append(Some("Resume All"), Some("win.resume-all"));
        bar.pack_end(
            &gtk::MenuButton::builder()
                .icon_name("view-more-symbolic")
                .tooltip_text("More simulation actions")
                .menu_model(&more)
                .build(),
        );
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
        view.add_top_bar(&no_images);
        view.set_content(Some(&toasts));
        view.add_bottom_bar(&bar);
        window.set_content(Some(&view));

        let ui = Rc::new(Ui {
            window,
            link,
            app: app.clone(),
            toasts,
            topology,
            canvas,
            inspector,
            split,
            tables,
            views: stack.clone(),
            templates_box,
            project_label,
            no_images,
            project: RefCell::default(),
            scene: RefCell::default(),
            placing: Cell::new(false),
            toast_log: RefCell::default(),
            last_toast: RefCell::default(),
            refresh_pending: Cell::new(false),
            refresh_again: Cell::new(false),
            answer: RefCell::default(),
            project_actions: RefCell::default(),
            leaving: Cell::new(false),
            unsaved: Cell::new(0),
        });
        ui.install_actions();
        ui.install_canvas();
        ui.install_editing();
        ui.install_keys();
        ui.install_simulation();
        ui.install_inspector();
        ui.install_tables();
        ui.install_templates();
        let weak = Rc::downgrade(&ui);
        ui.views.connect_visible_child_name_notify(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.keyboard_follows();
                if ui.table_shown() {
                    ui.refresh_tables();
                }
            }
        });
        ui.listen();
        ui.wait_for_images();
        {
            let ui2 = ui.clone();
            ui.window.connect_close_request(move |_| {
                let ui = ui2.clone();
                glib::spawn_future_local(async move { ui.quit().await });
                glib::Propagation::Stop
            });
        }
        ui.update_project(ProjectView::default());
        name_icon_buttons(ui.window.upcast_ref());
        ui
    }

    /// While the banner says that no guest image is installed: they may be, from a terminal, and
    /// then the banner goes, and a machine can be drawn at once.
    fn wait_for_images(self: &Rc<Self>) {
        let (ui, link) = (Rc::downgrade(self), self.link.clone());
        glib::spawn_future_local(async move {
            while ui.upgrade().is_some_and(|ui| ui.says_no_images()) {
                glib::timeout_future_seconds(2).await;
                if blocking(machines_are_installed).await {
                    link.with_server(|s| s.look_again()).await;
                    if let Some(ui) = ui.upgrade() {
                        ui.no_images.set_revealed(false);
                    }
                }
            }
        });
    }

    // ---- state, as the tests see it -----------------------------------------------------

    pub fn says_no_images(&self) -> bool {
        self.no_images.is_revealed()
    }

    pub fn project(&self) -> ProjectView {
        self.project.borrow().clone()
    }

    pub fn components(&self) -> Vec<Component> {
        self.canvas
            .model()
            .nodes
            .into_iter()
            .map(|n| Component {
                name: n.name,
                kind: n.kind.name().into(),
                state: format!("{:?}", n.state).to_lowercase(),
            })
            .collect()
    }

    /// Wait (bounded) until every component has a place on the canvas (tests).
    pub fn all_placed(&self) -> bool {
        !self.placing.get() && !self.canvas.model().to_place()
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
        let ui = Rc::downgrade(self);
        self.link.listen(move |e| {
            let ui = ui.upgrade();
            ui.map(|ui| ui.apply(e)).is_some()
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
            Event::Notification(n) => self.notify(&n),
            Event::Traffic { cable } => {
                self.canvas.flash(&cable);
                if self.inspector.strip.is_visible() {
                    self.inspector.strip.queue_draw();
                    let strip = self.inspector.strip.downgrade();
                    glib::timeout_add_local_once(
                        std::time::Duration::from_millis(200),
                        move || {
                            if let Some(s) = strip.upgrade() {
                                s.queue_draw();
                            }
                        },
                    );
                }
            }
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
        let to_save = p.active && !p.saved;
        if to_save && self.unsaved.get() == 0 {
            self.unsaved.set(self.app.inhibit(
                Some(&self.window),
                gtk::ApplicationInhibitFlags::LOGOUT,
                Some("The project has unsaved changes"),
            ));
        } else if !to_save && self.unsaved.get() != 0 {
            self.app.uninhibit(self.unsaved.take());
        }
        self.topology
            .set_visible_child_name(if p.active { "project" } else { "empty" });
        for a in self.project_actions.borrow().iter() {
            a.set_enabled(p.active);
        }
        if !p.active {
            self.take_tool(crate::canvas::Tool::Off, None);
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

    /// Show a view: `topology`, `interfaces`, `defects`, `snapshots`, `documents`.
    pub fn show_view(&self, name: &str) {
        self.views.set_visible_child_name(name);
    }

    /// The view that is shown gives the keyboard back to what had it there: that may not take it
    /// any more, or not be in sight (the text of a cell, the buttons of the page without a
    /// project). Then it goes to what is around it, or to the drawing, or to what comes first.
    fn keyboard_follows(&self) {
        let (views, focus) = (&self.views, GtkWindowExt::focus(&self.window));
        let (Some(focus), Some(page)) = (focus, views.visible_child()) else {
            return;
        };
        let seen = |w: &gtk::Widget| w.is_ancestor(&page) && w.is_mapped();
        if seen(&focus) || !focus.is_ancestor(views) {
            return;
        }
        let mut around = std::iter::successors(Some(focus), |w| w.parent());
        let drawing = self.canvas.area.upcast_ref();
        if !around.any(|w| seen(&w) && w.grab_focus()) && !(seen(drawing) && drawing.grab_focus()) {
            page.child_focus(gtk::DirectionType::TabForward);
        }
    }

    /// A table is what the window shows.
    fn table_shown(&self) -> bool {
        self.views
            .visible_child_name()
            .is_some_and(|n| n != "topology")
    }

    /// Read the scene again: at most one read at a time, and never a change lost (one that
    /// lands while a read is on its way is followed by another read).
    fn schedule_refresh(self: &Rc<Self>) {
        if self.refresh_pending.replace(true) {
            self.refresh_again.set(true);
            return;
        }
        let ui = self.clone();
        glib::spawn_future_local(async move {
            loop {
                ui.refresh_again.set(false);
                let scene = ui.link.read_state(Scene::of).await;
                if let Some(scene) = scene {
                    ui.show_scene(scene).await;
                }
                if ui.table_shown() {
                    ui.load_tables().await;
                }
                ui.read_inspected().await;
                if !ui.refresh_again.get() {
                    break;
                }
            }
            ui.refresh_pending.set(false);
        });
    }

    async fn show_scene(self: &Rc<Self>, scene: Scene) {
        let fresh = scene.project != self.scene.borrow().project;
        let to_place = self.canvas.set_scene(&scene, fresh);
        if fresh {
            let labels = self.canvas.model().labels;
            for (which, on) in [("show-ports", labels.ports), ("show-addresses", labels.ip)] {
                if let Some(a) = self.window.lookup_action(which) {
                    a.change_state(&on.to_variant());
                }
            }
        }
        let dot = scene.dot.clone();
        *self.scene.borrow_mut() = scene;
        if to_place && !self.placing.replace(true) {
            // Graphviz, off the main thread; a component still unplaced afterwards (the
            // scene changed meanwhile) is placed at the next refresh
            let positions = gio::spawn_blocking(move || marionnet_core::dot::layout(&dot))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            self.canvas.place(&positions, false);
            self.placing.set(false);
            if self.canvas.model().to_place() {
                self.schedule_refresh();
            }
        }
    }

    /// Everything placed again by Graphviz, with these drawing options (saved in the
    /// project's `dotoptions`, as the oracle's tuning bar does).
    pub async fn arrange(self: &Rc<Self>, rankdir: String, nodesep: f64, curved: bool) {
        let dot = self
            .link
            .with_state(move |st| {
                marionnet_core::api::set_dot_options(st, &rankdir, nodesep, curved);
                marionnet_core::dot::placement(&st.net)
            })
            .await;
        let Some(dot) = dot else { return };
        self.placing.set(true);
        let positions = gio::spawn_blocking(move || marionnet_core::dot::layout(&dot)).await;
        self.placing.set(false);
        match positions {
            Ok(Ok(p)) => self.canvas.place(&p, true),
            Ok(Err(e)) => self.toast(&e.to_string()),
            Err(_) => {}
        }
    }

    /// Export the drawing: `png`, `svg`, or `dot` (the oracle's Graphviz source).
    pub async fn export(&self, path: &Path, format: &str) {
        let r = match format {
            "dot" => {
                let text = self
                    .link
                    .read_state(|st| marionnet_core::dot::export(&st.net))
                    .await;
                let Some(text) = text else { return };
                std::fs::write(path, text).map_err(|e| e.to_string())
            }
            f => crate::canvas::draw::export(
                &self.canvas.model(),
                &crate::canvas::draw::Palette::light(),
                path,
                f == "svg",
            ),
        };
        match r {
            Ok(()) => self.toast(&format!("Exported to {}", path.display())),
            Err(e) => self.toast(&format!("The export failed: {e}")),
        }
    }

    fn install_canvas(self: &Rc<Self>) {
        let view = gio::SimpleAction::new("view", Some(glib::VariantTy::STRING));
        let ui = Rc::downgrade(self);
        view.connect_activate(move |_, p| {
            if let (Some(ui), Some(v)) = (ui.upgrade(), p.and_then(|v| v.get::<String>())) {
                if ui.project().active {
                    ui.show_view(&v);
                }
            }
        });
        self.window.add_action(&view);
        let simple =
            |name: &str, param: Option<&glib::VariantTy>, f: fn(Rc<Ui>, Option<String>)| {
                let a = gio::SimpleAction::new(name, param);
                let ui = Rc::downgrade(self);
                a.connect_activate(move |_, p| {
                    if let Some(ui) = ui.upgrade() {
                        f(ui, p.and_then(|v| v.get::<String>()));
                    }
                });
                self.window.add_action(&a);
                self.project_actions.borrow_mut().push(a);
            };
        let string = Some(glib::VariantTy::STRING);
        simple("zoom-in", None, |ui, _| ui.canvas.zoom_by(1.25));
        simple("zoom-out", None, |ui, _| ui.canvas.zoom_by(0.8));
        simple("zoom-fit", None, |ui, _| ui.canvas.fit());
        simple("zoom-reset", None, |ui, _| ui.canvas.reset_zoom());
        simple("arrange", None, |ui, _| {
            let (r, n, c) = {
                let s = ui.scene.borrow();
                (s.rankdir.clone(), s.nodesep, s.curved)
            };
            glib::spawn_future_local(async move { ui.arrange(r, n, c).await });
        });
        // "<TB|LR> <spacing> <curved: true|false>"
        simple("arrange-with", string, |ui, p| {
            let p = p.unwrap_or_default();
            let w: Vec<&str> = p.split_whitespace().collect();
            let rankdir = w.first().copied().unwrap_or("TB").to_string();
            let nodesep = w.get(1).and_then(|x| x.parse().ok()).unwrap_or(0.5);
            let curved = w.get(2) == Some(&"true");
            glib::spawn_future_local(async move { ui.arrange(rankdir, nodesep, curved).await });
        });
        for (format, title) in [
            ("png", "Export as PNG"),
            ("svg", "Export as SVG"),
            ("dot", "Export the Graphviz Source"),
        ] {
            let ui = Rc::downgrade(self);
            let a = gio::SimpleAction::new(&format!("export-{format}"), None);
            a.connect_activate(move |_, _| {
                let Some(ui) = ui.upgrade() else { return };
                glib::spawn_future_local(async move {
                    let name = format!("network.{format}");
                    if let Some(p) = ui.choose_path(title, &name, format).await {
                        ui.export(&p, format).await;
                    }
                });
            });
            self.window.add_action(&a);
            self.project_actions.borrow_mut().push(a);
            let ui = Rc::downgrade(self);
            let a = gio::SimpleAction::new(&format!("export-{format}-at"), string);
            a.connect_activate(move |_, p| {
                let (Some(ui), Some(p)) = (ui.upgrade(), p.and_then(|v| v.get::<String>())) else {
                    return;
                };
                glib::spawn_future_local(async move { ui.export(Path::new(&p), format).await });
            });
            self.window.add_action(&a);
            self.project_actions.borrow_mut().push(a);
        }
        for which in ["show-ports", "show-addresses"] {
            let a = gio::SimpleAction::new_stateful(which, None, &false.to_variant());
            let ui = Rc::downgrade(self);
            a.connect_activate(move |a, _| {
                let Some(ui) = ui.upgrade() else { return };
                let on = !a.state().and_then(|v| v.get::<bool>()).unwrap_or(false);
                a.set_state(&on.to_variant());
                let mut labels = ui.canvas.model().labels;
                if a.name() == "show-ports" {
                    labels.ports = on;
                } else {
                    labels.ip = on;
                }
                ui.canvas.set_labels(labels);
                let link = ui.link.clone();
                glib::spawn_future_local(async move {
                    link.with_state(move |st| marionnet_core::api::set_labels(st, labels))
                        .await;
                });
            });
            self.window.add_action(&a);
            self.project_actions.borrow_mut().push(a);
        }
        let link = self.link.clone();
        self.canvas.on_positions(move |p| {
            let link = link.clone();
            glib::spawn_future_local(async move {
                link.with_state(move |st| marionnet_core::api::set_positions(st, &p))
                    .await;
            });
        });
        let link = self.link.clone();
        self.canvas.on_view(move |v| {
            let link = link.clone();
            glib::spawn_future_local(async move {
                // remembered only with positions: a view alone does not make a layout file
                link.with_state(move |st| {
                    if st.net.layout.is_some() {
                        marionnet_core::api::set_view(st, v);
                    }
                })
                .await;
            });
        });
    }

    /// The answer to what the user has just done, in the place of the one before. What does
    /// not fit in a toast is behind its button. (Not `ToastPriority::High`, which would jump the
    /// queue: libadwaita 1.5 aborts when such toasts follow one another closely.)
    pub fn toast(&self, text: &str) {
        let t = self.new_toast(text);
        if text.chars().count() > TOAST_LENGTH {
            self.add_details(&t, None, escape(text));
        }
        if let Some(before) = self.last_toast.replace(Some(t.clone())) {
            before.dismiss();
        }
        self.toasts.add_toast(t);
    }

    fn new_toast(&self, title: &str) -> adw::Toast {
        let t = adw::Toast::new(&glib::markup_escape_text(title));
        t.set_timeout(5);
        self.toast_log.borrow_mut().push(title.to_string());
        t
    }

    /// What the core has to say: its title in a toast, the rest behind the toast's button. When
    /// the project just opened has lost something, a dialog says it at once: saving it now would
    /// lose it for good.
    fn notify(self: &Rc<Self>, n: &Notification) {
        let items: Vec<String> = n
            .items
            .iter()
            .map(|i| format!("<b>{}</b>\n{}", escape(&i.summary), escape(&i.detail)))
            .collect();
        // (the text around the items speaks of the original's window; the bodies that quote a
        // command are markup)
        let body = n.body.trim();
        let text = if !items.is_empty() {
            items.join("\n\n")
        } else if gtk::pango::parse_markup(body, '\0').is_ok() {
            body.to_string()
        } else {
            escape(body)
        };
        if n.items.iter().any(|i| i.severity == "warning") {
            let d = text_dialog(Some("Before you save this project"), &text);
            let ui = self.clone();
            glib::spawn_future_local(async move {
                let _ = ui.tell(d).await;
            });
            return;
        }
        let t = self.new_toast(&n.title);
        if !text.is_empty() {
            self.add_details(&t, Some(n.title.clone()), text);
        }
        self.toasts.add_toast(t);
    }

    /// The button of a toast that opens what there is to read.
    fn add_details(&self, t: &adw::Toast, heading: Option<String>, markup: String) {
        t.set_button_label(Some("Details"));
        let window = self.window.downgrade();
        t.connect_button_clicked(move |_| {
            text_dialog(heading.as_deref(), &markup).present(window.upgrade().as_ref());
        });
    }

    /// The reply of a request: why, when it is a refusal.
    fn report(&self, reply: &Value) -> bool {
        let ok = reply["ok"] == true;
        if reply["error"] == "components_running" {
            self.toast(STOP_FIRST);
        } else if !ok {
            let detail = reply["detail"].as_str();
            self.toast(detail.unwrap_or("the request was refused"));
        }
        ok
    }

    /// Nothing is running: asked before a file to save to is chosen (the core refuses it too).
    fn can_save(&self) -> bool {
        let model = self.canvas.model();
        let running = model
            .nodes
            .iter()
            .any(|n| n.state.can_gracefully_shutdown());
        if running {
            self.toast(STOP_FIRST);
        }
        !running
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
        add("import-kathara", None, false, |ui, _| {
            glib::spawn_future_local(async move {
                ui.import_kathara().await;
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
                ui.texts_given().await;
                let r = ui.link.request("save").await;
                if ui.report(&r) {
                    ui.toast("Project saved");
                }
            });
        });
        add("save-as", None, true, |ui, _| {
            glib::spawn_future_local(async move {
                if !ui.can_save() {
                    return;
                }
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
                if !ui.can_save() {
                    return;
                }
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
                ui.texts_given().await;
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

    /// Ask, and wait for the answer. The same question, when it is there already, is not put on
    /// top of itself: this one takes its place (the other answers as when it is closed); but one
    /// that is not even drawn yet cannot be closed, and stays: this one is not asked.
    async fn ask(&self, dialog: adw::AlertDialog) -> String {
        let there = || self.window.visible_dialog();
        let same = there().and_downcast::<adw::AlertDialog>();
        let same = same.filter(|d| d.heading() == dialog.heading());
        if let (Some(same), None) = (same, &*self.answer.borrow()) {
            same.close();
            if there() == Some(same.upcast()) {
                return dialog.close_response().to_string();
            }
        }
        self.tell(dialog).await
    }

    /// Show a dialog, and wait for the button that closes it.
    async fn tell(&self, dialog: adw::AlertDialog) -> String {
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

    /// What to do with unsaved changes before leaving the project: `Some(Some(true))` to save
    /// them, `Some(Some(false))` to lose them, `Some(None)` (there are none), `None` (cancelled).
    async fn leave_policy(&self) -> Option<Option<bool>> {
        let policy = self.ask_to_save().await;
        let on = |n: &VNode| n.kind.is_vm() && n.state.can_gracefully_shutdown();
        if policy.is_some() && self.canvas.model().nodes.iter().any(on) {
            self.toast("The machines are shutting down…");
        }
        policy
    }

    async fn ask_to_save(&self) -> Option<Option<bool>> {
        self.texts_given().await;
        // as the core has it: what is shown comes a moment later. And when it has nothing to
        // save now, what was asked just before may still be on its way
        let to_save = |st: &State| (st.active() && !st.saved()).then(|| st.what_discarding_loses());
        let now = self.link.read_state_now(to_save).await.flatten();
        let lost = match now {
            None => self.link.read_state(to_save).await.flatten(),
            now => now,
        };
        let Some(lost) = lost else {
            return Some(None);
        };
        // whoever sits an exam is not asked: leaving is saving, as in the original
        if marionnet_core::config::options().exam {
            return Some(Some(true));
        }
        let mut question =
            "The current project has unsaved changes. Do you want to save them first?".to_string();
        if let Some(lost) = lost {
            question = format!("{question}\n\n{lost}");
        }
        let d = adw::AlertDialog::new(Some("Save changes?"), Some(&question));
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
            "save" => Some(Some(true)),
            "discard" => Some(Some(false)),
            _ => None,
        }
    }

    async fn choose_path(&self, title: &str, name: &str, ext: &str) -> Option<PathBuf> {
        let d = gtk::FileDialog::builder()
            .title(title)
            .modal(true)
            .initial_name(name)
            .build();
        let p = d.save_future(Some(&self.window)).await.ok()?.path()?;
        self.to_be_written(p, ext).await
    }

    /// The file chosen to write in, under the extension of what is written there. Whoever chose it
    /// was asked before another one is replaced, but as they typed it: asked here if it is the
    /// extension that makes it the name of a file that exists.
    pub async fn to_be_written(&self, chosen: PathBuf, ext: &str) -> Option<PathBuf> {
        let its = |e: &std::ffi::OsStr| e.eq_ignore_ascii_case(ext);
        if chosen.extension().is_some_and(its) {
            return Some(chosen);
        }
        let mut name = chosen.file_name()?.to_os_string();
        name.push(format!(".{ext}"));
        let file = chosen.with_file_name(&name);
        let free = !file.exists();
        let heading = format!("Replace {}?", name.to_string_lossy());
        let why = "A file of this name exists already. Replacing it loses what it contains.";
        (free || self.confirm(&heading, why, "Replace").await).then_some(file)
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
        if save {
            self.to_be_written(p, "mar").await
        } else {
            Some(p)
        }
    }

    // ---- project ---------------------------------------------------------------------------

    pub async fn new_project(&self, path: &Path) {
        let Some(policy) = self.leave_policy().await else {
            return;
        };
        let p = path.to_path_buf();
        self.report(&self.project_call(move |s| s.new_project(&p, policy)).await);
    }

    /// Close the current project before leaving it. The window's view of the project may be
    /// a moment behind the core (a script may just have closed it): a `close` refused because
    /// no project is open any more is what was wanted. `false`: the close was refused.
    async fn close_current(&self, policy: Option<bool>) -> bool {
        let r = self.project_call(move |s| s.close(policy)).await;
        r["ok"] == true || r["error"] == "no_active_project" || self.report(&r)
    }

    pub async fn open_project(&self, path: &Path) {
        let Some(policy) = self.leave_policy().await else {
            return;
        };
        if !self.close_current(policy).await {
            return;
        }
        let p = path.to_path_buf();
        let opened = move |s: &Server| {
            let r = s.open(&p);
            // of a file that could not be unpacked the core keeps the name: nothing to show
            let mut st = s.lock();
            if st.active() && !st.loaded() {
                st.close();
            }
            r
        };
        self.report(&self.project_call(opened).await);
    }

    /// What sessions that ended abruptly left unsaved: to make projects of it, to remove it, or
    /// to be asked again another time. A project made again is opened, where `open` says so and
    /// it is the only one.
    pub async fn offer_recovery(&self, found: Vec<Leftover>, open: bool) {
        if found.is_empty() {
            return;
        }
        let list = found.iter().map(|l| format!("{} ({})", l.name(), l.when()));
        let list = list.collect::<Vec<_>>().join("\n");
        let d = adw::AlertDialog::new(
            Some("Recover unsaved work?"),
            Some(&format!(
                "Marionnet ended abruptly, before this was saved:\n\n{list}\n\nIt can be made a \
                 new project, with the network and the disks of the machines as they were. The \
                 project that it comes from stays as you saved it."
            )),
        );
        d.add_responses(&[
            ("later", "Not Now"),
            ("discard", "Discard"),
            ("recover", "Recover"),
        ]);
        d.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        d.set_response_appearance("recover", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("recover"));
        d.set_close_response("later");
        match self.ask(d).await.as_str() {
            "recover" => self.recover(found, open).await,
            "discard" => {
                let sure = format!("{list}\n\nIt will be lost for good.");
                if self
                    .confirm("Discard unsaved work?", &sure, "Discard")
                    .await
                {
                    let discard = || found.into_iter().map(Leftover::discard).collect();
                    let done: Vec<Result<(), String>> = blocking(discard).await;
                    for e in done.into_iter().filter_map(Result::err) {
                        self.toast(&e);
                    }
                }
            }
            _ => {}
        }
    }

    async fn recover(&self, found: Vec<Leftover>, open: bool) {
        self.toast("Recovering the unsaved work…");
        let recover = || {
            let one = |l: Leftover| (l.name(), l.recover());
            found.into_iter().map(one).collect::<Vec<_>>()
        };
        let (mut made, mut not_all) = (vec![], vec![]);
        for (name, done) in blocking(recover).await {
            match done {
                Ok(r) => {
                    if let (Some(what), Some(dir)) = (r.missing, r.left) {
                        let file = r.file.display();
                        let dir = dir.display();
                        not_all.push(format!(
                            "{file} has not:\n{what}\n(what is left is in {dir})"
                        ));
                    }
                    made.push(r.file);
                }
                Err(e) => not_all.push(format!("{name}: {e}")),
            }
        }
        match &made[..] {
            [] => {}
            [file] if open && !self.project().active => {
                self.open_project(file).await;
                self.toast(&format!("Recovered: {}", file.display()));
            }
            files => {
                let files: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
                self.toast(&format!("Recovered: {}", files.join(", ")));
            }
        }
        if !not_all.is_empty() {
            let text = escape(&not_all.join("\n\n"));
            let _ = self
                .tell(text_dialog(Some("Not everything was recovered"), &text))
                .await;
        }
    }

    /// An operation on the project, as the verb of its name; the paths go as they are.
    async fn project_call(&self, f: impl FnOnce(&Server) -> Reply + Send + 'static) -> Value {
        let failed = || serde_json::json!({"ok": false, "detail": crate::link::FAILED});
        let r = self.link.with_server(move |s| f(s).to_value()).await;
        r.unwrap_or_else(failed)
    }

    /// Project → Import Kathará Lab: the lab (a folder or a .zip), the project to make of it, then
    /// the import report before the project is shown.
    pub async fn import_kathara(&self) {
        let d = adw::AlertDialog::new(
            Some("Import a Kathará lab"),
            Some(
                "The lab becomes a new Marionnet project: each device a machine, the collision \
                 domains cables and hubs, the lab's files and startup scripts run by each \
                 machine at boot. Is the lab a folder or a .zip?",
            ),
        );
        d.add_responses(&[
            ("cancel", "Cancel"),
            ("zip", ".zip…"),
            ("folder", "Folder…"),
        ]);
        d.set_response_appearance("folder", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("folder"));
        d.set_close_response("cancel");
        let kind = self.ask(d).await;
        let fd = gtk::FileDialog::builder()
            .title("Kathará Lab")
            .modal(true)
            .build();
        let src = match kind.as_str() {
            "folder" => fd.select_folder_future(Some(&self.window)).await,
            "zip" => {
                let filter = gtk::FileFilter::new();
                filter.set_name(Some("Kathará labs (.zip)"));
                filter.add_pattern("*.zip");
                let filters = gio::ListStore::new::<gtk::FileFilter>();
                filters.append(&filter);
                fd.set_filters(Some(&filters));
                fd.open_future(Some(&self.window)).await
            }
            _ => return,
        };
        let Some(src) = src.ok().and_then(|f| f.path()) else {
            return;
        };
        let stem = src
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "lab".into());
        let Some(out) = self
            .choose_path("Save the Imported Project", &format!("{stem}.mar"), "mar")
            .await
        else {
            return;
        };
        let Some(policy) = self.leave_policy().await else {
            return;
        };
        let (s2, o2) = (src.clone(), out.clone());
        let r = self
            .link
            .with_server(move |s| {
                s.import_kathara(&s2, &o2, false, policy)
                    .map(|rep| rep.text())
            })
            .await;
        match r {
            Some(Ok(text)) => {
                let text = format!("{text}Project: {}", out.display());
                let text = glib::markup_escape_text(&text);
                let _ = self
                    .tell(text_dialog(Some("Kathará lab imported"), &text))
                    .await;
            }
            Some(Err(e)) => {
                let d = adw::AlertDialog::new(Some("The lab was not imported"), Some(&e));
                d.add_responses(&[("ok", "OK")]);
                d.set_default_response(Some("ok"));
                let _ = self.tell(d).await;
            }
            None => self.toast(crate::link::FAILED),
        }
    }

    pub async fn save_as(&self, path: &Path) {
        self.texts_given().await;
        let p = path.to_path_buf();
        if self.report(&self.project_call(move |s| s.save_as(&p)).await) {
            self.toast("Project saved");
        }
    }

    pub async fn copy_to(&self, path: &Path) {
        self.texts_given().await;
        let p = path.to_path_buf();
        if self.report(&self.project_call(move |s| s.copy_to(&p)).await) {
            self.toast(&format!("Project copied to {}", path.display()));
        }
    }

    pub async fn close_project(&self) {
        let Some(policy) = self.leave_policy().await else {
            return;
        };
        self.report(&self.project_call(move |s| s.close(policy)).await);
    }

    /// Leave: the project is closed (saved or not, as the user says; its components are
    /// powered off), what the close did not give back is released, and the application ends.
    /// `false`: the user cancelled, or the close was refused (the application goes on), or the
    /// question is there already.
    pub async fn quit(&self) -> bool {
        if self.leaving.replace(true) {
            return false;
        }
        let left = self.close_and_quit().await;
        self.leaving.set(left);
        left
    }

    async fn close_and_quit(&self) -> bool {
        let Some(policy) = self.leave_policy().await else {
            return false;
        };
        if policy == Some(false) {
            // nothing will be kept: no wait for a clean shutdown
            let _ = self.link.request("poweroff-all").await;
        }
        if !self.close_current(policy).await {
            return false;
        }
        let _ = self.link.with_state(|st| st.close()).await;
        self.app.quit();
        true
    }
}
