// marionnet-rs: the headless Marionnet, driven through its control socket.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! `marionnet-rs --control-socket <path>`: serve the oracle's control protocol on a Unix
//! socket (see `marionnet_core::serve`). The GTK-free build, for servers, CI and the
//! differential suite; the end-user executable is the GUI, `marionnet`.

use marionnet_core::{config, recovery, serve};

fn usage() -> ! {
    let options = config::SWITCHES.map(|s| format!("[{s}]")).join(" ");
    let recover = recovery::USAGE.replacen("marionnet", "marionnet-rs", 1);
    eprintln!("usage: marionnet-rs --control-socket <path> {options}\n       {recover}");
    std::process::exit(2)
}

fn main() {
    // a port helper first, before anything else (fd 0 is a console terminal)
    marionnet_core::port_helper::dispatch();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        usage();
    }
    if matches!(args.first().map(String::as_str), Some("--version" | "-V")) {
        println!("marionnet-rs {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if args.first().map(String::as_str) == Some("recover") {
        std::process::exit(recovery::command(&args[1..]));
    }
    let Some(path) = serve::socket_path_of(&args) else {
        usage()
    };
    serve::run_headless("marionnet-rs", &args, &path);
}
