// marionnet_uml_port_helper — hands a terminal to a User-Mode Linux console.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// The helper itself lives in the library (`marionnet_core::port_helper`): `marionnet-rs` and
// the GUI can play the same part. This file is the stand-alone executable installed beside
// them, which `MARIONNET_UML_PORT_HELPER` names when it is there.

fn main() {
    let args: Vec<String> = std::env::args().collect();
    marionnet_core::port_helper::run(&args)
}
