// marionnet-core — headless engine of the Rust port of Marionnet.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Headless engine of the Rust port of Marionnet.
//!
//! Every module enters behind the differential suite of `oracle-harness`: it is done when the
//! cases that observe it pass against the Rust backend and still pass against the OCaml oracle.
//!
//! - [`persist`]: the `.mar` v3 project format (JSON documents in a tar.gz archive).

pub mod persist;
