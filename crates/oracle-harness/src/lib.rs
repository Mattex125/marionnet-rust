// oracle-harness — differential test suite of marionnet-rs against the OCaml oracle.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

// Test scenarios build their options field by field, which reads better than one literal.
#![allow(clippy::field_reassign_with_default)]

pub mod cases;
pub mod contract;
pub mod ctl;
pub mod env;
pub mod mar;
pub mod mrn;
pub mod norm;
pub mod session;
pub mod spy;
pub mod suite;
