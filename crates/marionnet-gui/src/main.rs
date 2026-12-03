// marionnet: the end-user executable (GUI, `--headless`, UML console port helper).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

fn main() {
    // a port helper first, before GTK, threads or any output (fd 0 is a console terminal)
    marionnet_core::port_helper::dispatch();
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(marionnet_gui::app::run(args));
}
