// marionnet-gui — graphical front-end of the Rust port of Marionnet.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The GTK4/libadwaita front-end (`marionnet`). The core runs in the same process, behind
//! [`link::CoreLink`]; the main thread never takes the core's lock.

pub mod app;
pub mod canvas;
pub mod commands;
mod installer;
pub mod link;
pub mod scene;
pub mod snippets;
pub mod table;
pub mod templates;
pub mod ui;
