// marionnet-core — headless engine of the Rust port of Marionnet.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Headless engine of the Rust port of Marionnet.
//!
//! Every module enters behind the differential suite of `oracle-harness`: it is done when the
//! cases that observe it pass against the Rust backend and still pass against the OCaml oracle.
//!
//! - [`persist`]: the `.mar` v3 project format (JSON documents in a tar.gz archive).
//! - [`model`], [`treeview`], [`inventory`]: the network model, its four treeviews, the
//!   installed kernels and filesystems.
//! - [`project`]: the session state (open project, working directory, notifications);
//!   [`recovery`]: what is left of it when the session dies.
//! - [`control`]: the control channel (`--control-socket`), verb for verb the oracle's.
//! - [`ocaml`], [`net`]: what the oracle's messages inherit from OCaml and `ocamlbricks`.
//! - [`life`], [`sim`], [`vm`], [`uml`], [`history`]: the simulation level (VDE processes,
//!   UML guests, COW states).
//! - [`container`]: the machines that are containers, in a UML kernel's place.
//! - [`host`], [`bridge`]: the privileged boundary (the oracle's gate scripts) and the two
//!   bridges built on it.

pub mod api;
pub mod bridge;
pub mod config;
pub mod container;
pub mod control;
pub mod doctor;
pub mod documents;
pub mod dot;
pub mod events;
pub mod history;
pub mod host;
pub mod inventory;
pub mod kathara;
pub mod layout;
pub mod life;
pub mod model;
pub mod net;
pub mod ocaml;
pub mod persist;
pub mod port_helper;
pub mod project;
pub mod recovery;
pub mod registry;
pub mod remains;
pub mod screen;
pub mod serve;
pub mod sim;
pub mod treeview;
pub mod uml;
pub mod vm;
pub mod wiring;
