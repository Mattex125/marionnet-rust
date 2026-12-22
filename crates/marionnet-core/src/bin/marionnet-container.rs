// marionnet-container — a machine of Marionnet as a container, in a UML kernel's place.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// All of it is in the library (`marionnet_core::container`). A program of its own, not a mode
// of `marionnet`, for two reasons: AppArmor profiles go by path (ours lets the machines'
// programs work, and must cover nothing else), and the machines outlive no crash of the GUI.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(marionnet_core::container::main(&args))
}
