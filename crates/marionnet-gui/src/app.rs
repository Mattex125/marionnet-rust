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
use marionnet_core::{api, config, serve};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

pub const APP_ID: &str = "org.marionnet.Marionnet";

const USAGE: &str =
    "usage: marionnet [--exam] [--exam-allow-delete] [--debug] [--console-log] [--terminal-log]
                 [--control-socket <path>] [PROJECT.mar]
       marionnet --headless --control-socket <path> [OPTIONS]";

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cli {
    pub args: Vec<String>,
    pub headless: bool,
    pub socket: Option<PathBuf>,
    pub project: Option<PathBuf>,
}

const SWITCHES: &[&str] = &[
    "--exam",
    "--exam-allow-delete",
    "--debug",
    "--console-log",
    "--terminal-log",
    "--headless",
];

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
            } else if a.starts_with("--control-socket=") || SWITCHES.contains(&a.as_str()) {
            } else if a.starts_with('-') {
                return Err(format!("unknown option {a}"));
            } else if cli.project.replace(PathBuf::from(a)).is_some() {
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
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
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
    // the order of the oracle: options, start-up probes, the socket, the session
    config::set_options(config::Options::from_args(&cli.args));
    serve::startup_probes();
    let listener = match cli.socket.as_deref().map(serve::bind).transpose() {
        Ok(l) => l,
        Err(d) => {
            eprintln!("marionnet: --control-socket: {d}");
            return 1;
        }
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
    let app = application(CoreLink::new(server), cli.project, |_| {});
    // GTK must not see our options
    i32::from(app.run_with_args(&["marionnet"]))
}

/// The application of `link`; `ready` is called with the window once it is shown (tests).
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
    for (action, keys) in [
        ("win.new", &["<Ctrl>n"][..]),
        ("win.open", &["<Ctrl>o"]),
        ("win.save", &["<Ctrl>s"]),
        ("win.save-as", &["<Ctrl><Shift>s"]),
        ("win.close-project", &["<Ctrl>w"]),
        ("app.quit", &["<Ctrl>q"]),
        ("app.preferences", &["<Ctrl>comma"]),
    ] {
        app.set_accels_for_action(action, keys);
    }
    let project = RefCell::new(project);
    app.connect_activate(move |app| {
        if let Some(u) = ui.borrow().as_ref() {
            u.window.present();
            return;
        }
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

    let prefs = gio::SimpleAction::new("preferences", None);
    let u = ui.clone();
    prefs.connect_activate(move |_, _| {
        if let Some(ui) = u.borrow().as_ref() {
            preferences_dialog(ui).present(Some(&ui.window));
        }
    });
    app.add_action(&prefs);
}

pub fn about_dialog() -> adw::AboutDialog {
    adw::AboutDialog::builder()
        .application_name("Marionnet")
        .application_icon("network-workgroup")
        .version(env!("CARGO_PKG_VERSION"))
        .comments("A virtual network laboratory: build networks of Linux machines, routers, switches and hubs, then run them.")
        .website("https://github.com/Mattex125/marionnet-rust")
        .license_type(gtk::License::Gpl20)
        .developers(["The marionnet-rs contributors"])
        .copyright("Rust port © 2026 the marionnet-rs contributors\nMarionnet © 2007-2023 Jean-Vincent Loddo, Luca Saiu and the Marionnet contributors")
        .build()
}

/// The oracle's Options menu.
pub fn preferences_dialog(ui: &Rc<Ui>) -> adw::PreferencesDialog {
    let opts = config::options();
    let page = adw::PreferencesPage::new();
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
    let (w, row) = (ui.window.clone(), tmp.clone());
    choose.connect_clicked(move |_| {
        let (w, row) = (w.clone(), row.clone());
        glib::spawn_future_local(async move {
            let d = gtk::FileDialog::builder()
                .title("Temporary Working Directory")
                .modal(true)
                .build();
            if let Some(p) = d
                .select_folder_future(Some(&w))
                .await
                .ok()
                .and_then(|f| f.path())
            {
                row.set_subtitle(&p.display().to_string());
                api::set_temporary_directory(Some(p));
            }
        });
    });
    tmp.add_suffix(&choose);
    general.add(&tmp);
    page.add(&general);

    let exam = adw::PreferencesGroup::builder()
        .title("Exam")
        .description(if opts.exam {
            "The session runs in exam mode."
        } else {
            "Effective when the session runs in exam mode (--exam)."
        })
        .build();
    let forbid = adw::SwitchRow::builder()
        .title("Forbid removing components which have run")
        .active(!opts.exam_allow_delete)
        .build();
    forbid.connect_active_notify(|r| api::set_exam_forbids_deletion(r.is_active()));
    exam.add(&forbid);
    page.add(&exam);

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
    fn the_command_line() {
        let c = Cli::parse(&v(&["--exam", "lab.mar"])).unwrap();
        assert_eq!(c.project, Some(PathBuf::from("lab.mar")));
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
