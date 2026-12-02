// The `.mar` v3 project format.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The `.mar` v3 project format, interoperable both ways with the OCaml implementation.
//!
//! A project is a tar.gz archive holding one root directory:
//!
//! | Path | Content |
//! |---|---|
//! | `version` | `v3`, no newline |
//! | `netmodel/network.json`, `netmodel/dotoptions.json` | [`xforest`] documents |
//! | `states/{ifconfig,defects,states-forest,texts}.json` | [`treeview`] documents |
//! | `states/ifconfig-counters.json` | [`counters`] |
//! | `states/rc_config.*` | startup scripts of the components (plain text) |
//! | `states/*.cow`, `hostfs/`, `classtest/`, `scripts/` | binary disk states and guest files |
//!
//! Every JSON document shares the envelope of [`json`]: `{"format": …, "version": 3, …}`,
//! byte-safe strings (`{"b64": …}` for non-UTF-8 bytes) and ordered `[name, value]` pairs
//! where the order of the data matters.

pub mod counters;
pub mod json;
pub mod mar;
pub mod treeview;
pub mod xforest;

/// A decoding or I/O failure, with the oracle's wording where the oracle has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn fail<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error(msg.into()))
}
