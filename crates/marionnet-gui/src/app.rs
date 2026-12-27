// The application: command line, session, window, preferences, about.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! `marionnet [OPTIONS] [PROJECT.mar]`: the graphical Marionnet. With `--headless` it is the
//! headless one (`--control-socket` required, as `marionnet-rs`); with `--control-socket` the
//! GUI's own session is also served on that socket, as the oracle's GUI does.

use crate::link::CoreLink;
use crate::ui::Ui;
use adw::prelude::*;
use gtk::{gio, glib};
use marionnet_core::{api, config, recovery, serve};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

pub const APP_ID: &str = "org.marionnet.Marionnet";

const USAGE: &str =
    "usage: marionnet [--exam] [--exam-allow-delete] [--debug] [--console-log] [--terminal-log]
                 [--control-socket <path>] [PROJECT.mar]
       marionnet --headless --control-socket <path> [OPTIONS]";

/// The keyboard shortcuts of the application: action, keys, what it does, its group (also
/// the content of the Shortcuts window). Keys a text field needs (letters, Delete) are never
/// global: the canvas handles Delete, F2, the arrows and Escape itself, when it has the focus.
pub const SHORTCUTS: &[(&str, &[&str], &str, &str)] = &[
    ("win.new", &["<Ctrl>n"], "New project", "Project"),
    ("win.open", &["<Ctrl>o"], "Open a project", "Project"),
    ("win.save", &["<Ctrl>s"], "Save", "Project"),
    ("win.save-as", &["<Ctrl><Shift>s"], "Save as", "Project"),
    (
        "win.close-project",
        &["<Ctrl><Shift>w"],
        "Close the project",
        "Project",
    ),
    ("app.quit", &["<Ctrl>q"], "Quit", "Project"),
    ("win.view::topology", &["<Alt>1"], "Topology", "Views"),
    ("win.view::interfaces", &["<Alt>2"], "Interfaces", "Views"),
    ("win.view::defects", &["<Alt>3"], "Defects", "Views"),
    ("win.view::snapshots", &["<Alt>4"], "Snapshots", "Views"),
    ("win.view::documents", &["<Alt>5"], "Documents", "Views"),
    ("win.start-all", &["F5"], "Start all", "Simulation"),
    ("win.stop-all", &["<Shift>F5"], "Stop all", "Simulation"),
    ("win.zoom-fit", &["<Ctrl>0"], "Show everything", "Canvas"),
    (
        "win.zoom-in",
        &["<Ctrl>plus", "<Ctrl>equal"],
        "Zoom in",
        "Canvas",
    ),
    ("win.zoom-out", &["<Ctrl>minus"], "Zoom out", "Canvas"),
    ("win.zoom-reset", &["<Ctrl>1"], "Zoom to 100 %", "Canvas"),
    (
        "app.preferences",
        &["<Ctrl>comma"],
        "Preferences",
        "Application",
    ),
    (
        "app.shortcuts",
        &["<Ctrl>question"],
        "Keyboard shortcuts",
        "Application",
    ),
];

/// The keys that change the network, or its drawing (the same fields). They act in the Topology
/// view only, wherever the keyboard is there, but not while a text is being written, nor behind a
/// dialog (`ui/keys.rs`). Those that add a component are a letter of its name.
pub const TOPOLOGY_SHORTCUTS: &[(&str, &[&str], &str, &str)] = &[
    (
        "win.add-node::machine",
        &["<Ctrl>h"],
        "Add a machine (a host)",
        "Building the Network",
    ),
    (
        "win.add-node::router",
        &["<Ctrl>r"],
        "Add a router",
        "Building the Network",
    ),
    (
        "win.add-node::switch",
        &["<Ctrl>w"],
        "Add a switch",
        "Building the Network",
    ),
    (
        "win.add-node::hub",
        &["<Ctrl>u"],
        "Add a hub",
        "Building the Network",
    ),
    (
        "win.add-node::cloud",
        &["<Ctrl>d"],
        "Add a cloud",
        "Building the Network",
    ),
    (
        "win.add-node::world_gateway",
        &["<Ctrl>g"],
        "Add a world gateway",
        "Building the Network",
    ),
    (
        "win.add-node::nat_bridge",
        &["<Ctrl>t"],
        "Add a NAT bridge",
        "Building the Network",
    ),
    (
        "win.add-node::world_bridge",
        &["<Ctrl>l"],
        "Add a LAN bridge",
        "Building the Network",
    ),
    (
        "win.cable",
        &["<Ctrl>c"],
        "Connect the two selected, or the selected one and the next clicked",
        "Building the Network",
    ),
    (
        "win.cable-tool",
        &["<Ctrl>k"],
        "Draw many cables, and choose their ports",
        "Building the Network",
    ),
    (
        "win.arrange",
        &["<Ctrl><Shift>a"],
        "Arrange with Graphviz",
        "Canvas",
    ),
];

/// The key of an action (`<Ctrl>h`), if it has one.
pub fn key_of(action: &str) -> Option<&'static str> {
    let all = TOPOLOGY_SHORTCUTS.iter().chain(SHORTCUTS);
    let (_, keys, _, _) = all.into_iter().find(|s| s.0 == action)?;
    keys.first().copied()
}

/// The keys the canvas handles itself, when it has the focus: keys, what they do, the action
/// they send if any (the Shortcuts window lists them).
pub const CANVAS_KEYS: &[(&str, &str, &str)] = &[
    ("Delete", "Delete the selection", "win.delete"),
    ("F2", "Rename the selected component or cable", "win.rename"),
    (
        "Return",
        "Open the terminal of the selected running component",
        "win.console",
    ),
    ("Menu <Shift>F10", "The menu of the selection", ""),
    ("<Ctrl>a", "Select everything", ""),
    (
        "Escape",
        "Select nothing, give up the cable",
        "win.cable-tool",
    ),
    (
        "Left Right Up Down",
        "Move the selection (with Shift: further)",
        "",
    ),
];

/// The Shortcuts window.
pub fn shortcuts_window() -> gtk::ShortcutsWindow {
    let section = gtk::ShortcutsSection::builder()
        .section_name("main")
        .build();
    let mut groups: Vec<(&str, gtk::ShortcutsGroup)> = vec![];
    let mut group = |title: &'static str| {
        if let Some((_, g)) = groups.iter().find(|(t, _)| *t == title) {
            return g.clone();
        }
        let g = gtk::ShortcutsGroup::builder().title(title).build();
        groups.push((title, g.clone()));
        g
    };
    for (_, keys, what, g) in TOPOLOGY_SHORTCUTS.iter().chain(SHORTCUTS) {
        let sc = gtk::ShortcutsShortcut::builder()
            .accelerator(keys.join(" "))
            .title(*what)
            .build();
        group(g).add_shortcut(&sc);
    }
    for (keys, what, _) in CANVAS_KEYS {
        let sc = gtk::ShortcutsShortcut::builder()
            .accelerator(*keys)
            .title(*what)
            .build();
        group("Canvas").add_shortcut(&sc);
    }
    for (_, g) in &groups {
        section.add_group(g);
    }
    let w = gtk::ShortcutsWindow::builder().modal(true).build();
    w.add_section(&section);
    w
}

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cli {
    pub args: Vec<String>,
    pub headless: bool,
    pub socket: Option<PathBuf>,
    pub project: Option<PathBuf>,
}

/// A path of the command line, made absolute (the core's `open` takes only absolute paths).
fn absolute(p: &str) -> PathBuf {
    let p = PathBuf::from(p);
    if p.is_absolute() {
        p
    } else {
        std::env::current_dir().map(|d| d.join(&p)).unwrap_or(p)
    }
}

impl Cli {
    /// Parse the arguments (without the program name); `Err` is the message to print.
    pub fn parse(args: &[String]) -> Result<Cli, String> {
        let mut cli = Cli {
            args: args.to_vec(),
            ..Cli::default()
        };
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if a == "--control-socket" {
                if it.next().is_none() {
                    return Err("--control-socket needs a path".into());
                }
            } else if a.starts_with("--control-socket=")
                || a == "--headless"
                || config::SWITCHES.contains(&a.as_str())
            {
            } else if a.starts_with('-') {
                return Err(format!("unknown option {a}"));
            } else if cli.project.replace(absolute(a)).is_some() {
                return Err("at most one project can be opened".into());
            }
        }
        cli.headless = args.iter().any(|a| a == "--headless");
        cli.socket = serve::socket_path_of(args);
        if cli.headless && cli.socket.is_none() {
            return Err("--headless needs --control-socket".into());
        }
        if cli.headless && cli.project.is_some() {
            return Err("--headless opens no project: use the control socket".into());
        }
        Ok(cli)
    }
}

/// The program (after the port-helper dispatch).
pub fn run(args: Vec<String>) -> i32 {
    if let Some(code) = crate::commands::dispatch(&args) {
        return code;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}\n{}", crate::commands::USAGE);
        return 0;
    }
    let cli = match Cli::parse(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("marionnet: {e}\n{USAGE}");
            return 2;
        }
    };
    if let (true, Some(path)) = (cli.headless, &cli.socket) {
        serve::run_headless("marionnet", &cli.args, path);
    }
    let refused = |d: String| {
        eprintln!("marionnet: --control-socket: {d}");
        1
    };
    let socket = cli.socket.as_deref();
    if let Some(Err(d)) = socket.map(serve::check_path) {
        return refused(d);
    }
    // asked here, before anything is begun: GTK would say little of it, and end the program (the
    // name is the class of the window, taken when the display is opened: the desktop entry has it)
    glib::set_prgname(Some("marionnet"));
    if gtk::init().is_err() {
        eprintln!(
            "marionnet: there is no screen to open the window on (from another computer, `ssh -X` \
             lends its own). Without a window: marionnet --headless --control-socket=PATH"
        );
        return 1;
    }
    // the order of the oracle: options, start-up probes, the socket, the session
    config::set_options(config::Options::from_args(&cli.args));
    serve::startup_probes();
    let listener = match socket.map(serve::bind).transpose() {
        Ok(l) => l,
        Err(d) => return refused(d),
    };
    let server = match serve::new_server(&cli.args) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("marionnet: {e}");
            return 1;
        }
    };
    if let Some(l) = listener {
        let s = server.clone();
        std::thread::Builder::new()
            .name("control-socket".into())
            .spawn(move || serve::serve(s, l))
            .expect("a thread for the control socket");
    }
    // what sessions that died left: looked for apart (it can take a while)
    let open = cli.project.is_none();
    let ask = recovery::to_be_asked();
    if !ask {
        serve::tell_of_unsaved_work("marionnet");
    }
    let offer = move |ui: Rc<Ui>| {
        if ask {
            glib::spawn_future_local(async move {
                let found = gio::spawn_blocking(recovery::at_start).await;
                ui.offer_recovery(found.unwrap_or_default(), open).await;
            });
        }
    };
    let app = application(CoreLink::new(server), cli.project, offer);
    // as the button that closes the window: what is not saved is asked about
    serve::on_ending_signals(|_| {
        glib::MainContext::default().invoke(|| {
            if let Some(app) = gio::Application::default() {
                app.activate_action("quit", None);
            }
        });
    });
    // GTK must not see our options
    let code = app.run_with_args(&["marionnet"]);
    serve::at_exit();
    i32::from(code)
}

/// The application of `link`; `ready` is called with the window once it is shown.
pub fn application(
    link: CoreLink,
    project: Option<PathBuf>,
    ready: impl Fn(Rc<Ui>) + 'static,
) -> adw::Application {
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let ui: Rc<RefCell<Option<Rc<Ui>>>> = Rc::default();
    install_app_actions(&app, &ui);
    for (action, keys, _, _) in SHORTCUTS {
        app.set_accels_for_action(action, keys);
    }
    let project = RefCell::new(project);
    app.connect_activate(move |app| {
        if let Some(u) = ui.borrow().as_ref() {
            u.window.present();
            return;
        }
        if let Some((_, scheme)) = STYLES.iter().find(|(n, _)| *n == saved_style()) {
            adw::StyleManager::default().set_color_scheme(*scheme);
        }
        if let Some(s) = gtk::Settings::default() {
            // a text to read is not selected as a whole when its dialog opens
            s.set_gtk_label_select_on_focus(false);
            // On Wayland GTK hears of the size of the text from GNOME's settings. Where they are
            // not installed it says -1, the usual one; libadwaita takes that for a size, and what
            // it keeps in the middle is as narrow as it can be, a word on each line.
            if s.gtk_xft_dpi() <= 0 {
                s.set_gtk_xft_dpi(96 * 1024);
            }
        }
        // the xterms of the guests and switches take the window's style
        let sm = adw::StyleManager::default();
        config::set_dark_terminals(sm.is_dark());
        sm.connect_dark_notify(|sm| config::set_dark_terminals(sm.is_dark()));
        gtk::Window::set_default_icon_name(app_icon());
        let u = Ui::build(app, link.clone());
        u.window.present();
        *ui.borrow_mut() = Some(u.clone());
        if let Some(p) = project.borrow_mut().take() {
            let u = u.clone();
            glib::spawn_future_local(async move { u.open_project(&p).await });
        }
        ready(u);
    });
    app
}

fn install_app_actions(app: &adw::Application, ui: &Rc<RefCell<Option<Rc<Ui>>>>) {
    let quit = gio::SimpleAction::new("quit", None);
    let u = ui.clone();
    let a = app.clone();
    quit.connect_activate(move |_, _| match u.borrow().clone() {
        Some(ui) => {
            glib::spawn_future_local(async move { ui.quit().await });
        }
        None => a.quit(),
    });
    app.add_action(&quit);

    let about = gio::SimpleAction::new("about", None);
    let u = ui.clone();
    about.connect_activate(move |_, _| {
        if let Some(ui) = u.borrow().as_ref() {
            about_dialog().present(Some(&ui.window));
        }
    });
    app.add_action(&about);

    let shortcuts = gio::SimpleAction::new("shortcuts", None);
    let u = ui.clone();
    shortcuts.connect_activate(move |_, _| {
        if let Some(ui) = u.borrow().as_ref() {
            let w = shortcuts_window();
            w.set_transient_for(Some(&ui.window));
            w.present();
        }
    });
    app.add_action(&shortcuts);

    let prefs = gio::SimpleAction::new("preferences", None);
    let u = ui.clone();
    prefs.connect_activate(move |_, _| {
        if let Some(ui) = u.borrow().as_ref() {
            preferences_dialog(ui).present(Some(&ui.window));
        }
    });
    app.add_action(&prefs);

    let check = gio::SimpleAction::new("system-check", None);
    let u = ui.clone();
    check.connect_activate(move |_, _| {
        if let Some(ui) = u.borrow().as_ref() {
            system_check_dialog(&ui.window);
        }
    });
    app.add_action(&check);
}

/// `marionnet doctor` in a dialog: the checks run off the main loop, then show.
pub fn system_check_dialog(parent: &impl IsA<gtk::Widget>) {
    let text = gtk::TextView::builder()
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(12)
        .bottom_margin(12)
        .left_margin(12)
        .right_margin(12)
        .build();
    text.buffer().set_text("Checking this computer…");
    let scroll = gtk::ScrolledWindow::builder()
        .child(&text)
        .min_content_height(420)
        .min_content_width(640)
        .vexpand(true)
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&scroll));
    let dialog = adw::Dialog::builder()
        .title("System Check")
        .child(&view)
        .content_width(720)
        .content_height(520)
        .build();
    dialog.present(Some(parent));
    glib::spawn_future_local(async move {
        let report = gio::spawn_blocking(|| {
            marionnet_core::doctor::report(&marionnet_core::doctor::run()).0
        })
        .await
        .unwrap_or_else(|_| "The checks could not run.".into());
        let m = marionnet_core::doctor::command_name();
        // a container's images belong to one user, always
        let everybody = if marionnet_core::container::UML_RUNS_HERE {
            format!(" (for you) or sudo {m} images fetch --system")
        } else {
            String::new()
        };
        text.buffer().set_text(&format!(
            "{report}\nThe same report in a terminal: {m} doctor\n\
             Guest images: {m} images fetch{everybody}\n"
        ));
    });
}

/// The application's icon: installed (scripts/install.sh), or the build tree's own
/// (`target/<profile>/marionnet` → `data/icons`); a theme icon when neither is there.
fn app_icon() -> &'static str {
    let installed = gtk::gdk::Display::default()
        .map(|d| {
            let theme = gtk::IconTheme::for_display(&d);
            if let Some(tree) = std::env::current_exe()
                .ok()
                .and_then(|e| Some(e.parent()?.parent()?.parent()?.join("data/icons")))
                .filter(|p| p.is_dir())
            {
                theme.add_search_path(tree);
            }
            theme.has_icon(APP_ID)
        })
        .unwrap_or(false);
    if installed {
        APP_ID
    } else {
        "network-workgroup"
    }
}

/// As NOTICE has it.
const COPYRIGHT: &str = "Rust port © 2026 the marionnet-rs contributors
Marionnet © 2007-2026 Jean-Vincent Loddo, Luca Saiu, Université Sorbonne Paris Nord and the \
Marionnet contributors";

pub fn about_dialog() -> adw::AboutDialog {
    adw::AboutDialog::builder()
        .application_name("Marionnet")
        .application_icon(app_icon())
        .version(env!("CARGO_PKG_VERSION"))
        .comments("A virtual network laboratory: build networks of Linux machines, routers, switches and hubs, then run them.")
        .website("https://github.com/Mattex125/marionnet-rust")
        .license_type(gtk::License::Gpl20)
        .developers(["The marionnet-rs contributors"])
        .copyright(COPYRIGHT)
        .build()
}

/// Where the GUI keeps its own preferences (the style): `$MARIONNET_GUI_CONFIG`, else
/// `$XDG_CONFIG_HOME/marionnet-rs/gui.json`, else `~/.config/marionnet-rs/gui.json`.
fn gui_config() -> PathBuf {
    if let Ok(p) = std::env::var("MARIONNET_GUI_CONFIG") {
        return PathBuf::from(p);
    }
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".config")
        });
    base.join("marionnet-rs/gui.json")
}

const STYLES: [(&str, adw::ColorScheme); 3] = [
    ("system", adw::ColorScheme::Default),
    ("light", adw::ColorScheme::ForceLight),
    ("dark", adw::ColorScheme::ForceDark),
];

/// The style chosen last time (`system`, `light`, `dark`).
pub fn saved_style() -> String {
    std::fs::read_to_string(gui_config())
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["style"].as_str().map(String::from))
        .filter(|s| STYLES.iter().any(|(n, _)| n == s))
        .unwrap_or_else(|| "system".into())
}

/// Use a style, and remember it.
pub fn set_style(style: &str) {
    if let Some((_, scheme)) = STYLES.iter().find(|(n, _)| *n == style) {
        adw::StyleManager::default().set_color_scheme(*scheme);
        let p = gui_config();
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(&p, serde_json::json!({"style": style}).to_string() + "\n");
    }
}

/// The oracle's Options menu.
pub fn preferences_dialog(ui: &Rc<Ui>) -> adw::PreferencesDialog {
    let opts = config::options();
    let page = adw::PreferencesPage::new();
    let look = adw::PreferencesGroup::builder().title("Appearance").build();
    let style = adw::ComboRow::builder()
        .title("Style")
        .model(&gtk::StringList::new(&[
            "Follow the system",
            "Light",
            "Dark",
        ]))
        .selected(
            STYLES
                .iter()
                .position(|(n, _)| *n == saved_style())
                .unwrap_or(0) as u32,
        )
        .build();
    style.connect_selected_notify(|r| {
        if let Some((n, _)) = STYLES.get(r.selected() as usize) {
            set_style(n);
        }
    });
    look.add(&style);
    page.add(&look);
    let general = adw::PreferencesGroup::builder().title("General").build();
    let debug = adw::SwitchRow::builder()
        .title("Debug mode")
        .subtitle("Log what the simulation does on the standard error")
        .active(opts.debug)
        .build();
    debug.connect_active_notify(|r| api::set_debug(r.is_active()));
    let keep = adw::SwitchRow::builder()
        .title("Keep all snapshots when saving")
        .subtitle("Otherwise only the most recent state of each component is saved")
        .active(config::keep_all_snapshots_when_saving())
        .build();
    keep.connect_active_notify(|r| api::set_keep_all_snapshots_when_saving(r.is_active()));
    general.add(&debug);
    general.add(&keep);

    let tmp = adw::ActionRow::builder()
        .title("Temporary working directory")
        .subtitle(
            config::temporary_directory_override()
                .unwrap_or_else(marionnet_core::model::temporary_directory)
                .display()
                .to_string(),
        )
        .build();
    let choose = gtk::Button::builder()
        .icon_name("folder-open-symbolic")
        .valign(gtk::Align::Center)
        .tooltip_text("Choose where the next project is unpacked")
        .css_classes(["flat"])
        .build();
    let (weak, row) = (Rc::downgrade(ui), tmp.clone());
    choose.connect_clicked(move |_| {
        let (Some(ui), row) = (weak.upgrade(), row.clone()) else {
            return;
        };
        glib::spawn_future_local(async move {
            let d = gtk::FileDialog::builder()
                .title("Temporary Working Directory")
                .modal(true)
                .build();
            if let Some(p) = d
                .select_folder_future(Some(&ui.window))
                .await
                .ok()
                .and_then(|f| f.path())
            {
                match marionnet_core::model::why_not_temporary(&p) {
                    Some(why) => ui.toast(&format!("{} is not used: {why}", p.display())),
                    None => {
                        row.set_subtitle(&p.display().to_string());
                        api::set_temporary_directory(Some(p));
                    }
                }
            }
        });
    });
    tmp.add_suffix(&choose);
    general.add(&tmp);
    page.add(&general);

    if opts.exam {
        // a witness, not a command: the lock is lifted by who starts the session, not by who
        // sits the exam
        let exam = adw::PreferencesGroup::builder().title("Exam").build();
        exam.add(
            &adw::SwitchRow::builder()
                .title("Forbid removing components which have run")
                .subtitle("Chosen when Marionnet starts (--exam-allow-delete)")
                .active(!opts.exam_allow_delete)
                .sensitive(false)
                .build(),
        );
        page.add(&exam);
    }

    let d = adw::PreferencesDialog::new();
    d.set_title("Preferences");
    d.add(&page);
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn what_is_said_here_and_what_is_so() {
        for switch in config::SWITCHES {
            assert!(USAGE.contains(&format!("[{switch}]")), "{switch}");
            assert!(Cli::parse(&v(&[switch])).is_ok(), "{switch}");
        }
        // Copyright (C) 2007-2026  Somebody
        let notice = include_str!("../../../NOTICE");
        let of = |l: &'static str| l.trim().strip_prefix("Copyright (C) ")?.split_once("  ");
        let theirs: Vec<_> = notice.lines().filter_map(of).collect();
        assert_eq!(theirs.len(), 3, "{theirs:?}");
        let years = theirs.iter().flat_map(|(years, _)| years.split('-'));
        let (first, last) = (years.clone().min().unwrap(), years.max().unwrap());
        assert!(COPYRIGHT.contains(&format!("Marionnet © {first}-{last} ")));
        for (_, name) in theirs {
            assert!(COPYRIGHT.contains(name), "{name}");
        }
    }

    /// Each kind of component has its key, in its name (a machine is a host), no key does two
    /// things, and the guide has those of the drawing.
    #[test]
    fn the_keys() {
        for d in marionnet_core::registry::all() {
            let key = key_of(&format!("win.add-node::{}", d.key));
            let letter = key.and_then(|k| k.strip_prefix("<Ctrl>"));
            let name = match d.key {
                "machine" => "host".into(),
                _ => d.title.to_lowercase(),
            };
            assert!(letter.is_some_and(|l| name.contains(l)), "{key:?}: {name}");
        }
        let window = TOPOLOGY_SHORTCUTS.iter().chain(SHORTCUTS);
        let window = window.flat_map(|(_, keys, _, _)| *keys).copied();
        let canvas = CANVAS_KEYS.iter().flat_map(|(keys, _, _)| keys.split(' '));
        let all: Vec<&str> = window.chain(canvas).collect();
        let once: std::collections::BTreeSet<&str> = all.iter().copied().collect();
        assert_eq!(all.len(), once.len(), "{all:?}");
        let guide = include_str!("../../../USER-GUIDE.md");
        for (action, keys, _, _) in TOPOLOGY_SHORTCUTS {
            let key = keys[0].replace(">", "+").replace('<', "");
            let (modifiers, letter) = key.rsplit_once('+').unwrap();
            let key = format!("`{modifiers}+{}`", letter.to_uppercase());
            assert!(guide.contains(&key), "{action}: no {key} in the guide");
        }
    }

    #[test]
    fn the_command_line() {
        let c = Cli::parse(&v(&["--exam", "lab.mar"])).unwrap();
        assert_eq!(
            c.project,
            Some(std::env::current_dir().unwrap().join("lab.mar"))
        );
        let c = Cli::parse(&v(&["/srv/labs/a.mar"])).unwrap();
        assert_eq!(c.project, Some(PathBuf::from("/srv/labs/a.mar")));
        assert!(!c.headless);
        let c = Cli::parse(&v(&["--headless", "--control-socket", "/tmp/x/s"])).unwrap();
        assert!(c.headless);
        assert_eq!(c.socket, Some(PathBuf::from("/tmp/x/s")));
        let c = Cli::parse(&v(&["--control-socket=/tmp/x/s", "a.mar"])).unwrap();
        assert_eq!(c.socket, Some(PathBuf::from("/tmp/x/s")));
        assert!(Cli::parse(&v(&["--headless"])).is_err());
        assert!(Cli::parse(&v(&["--frobnicate"])).is_err());
        assert!(Cli::parse(&v(&["a.mar", "b.mar"])).is_err());
        assert!(Cli::parse(&v(&["--control-socket"])).is_err());
    }
}
