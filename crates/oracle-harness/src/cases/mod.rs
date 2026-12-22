// The registry of the differential cases.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

pub mod common;
pub mod containers;
pub mod k1;
pub mod k2;
pub mod klive;
pub mod l1;
pub mod l2;
pub mod l3;

use crate::suite::Case;

pub fn all() -> Vec<&'static Case> {
    let mut v: Vec<&'static Case> = vec![];
    v.extend(l1::CASES.iter());
    v.extend(l2::CASES.iter());
    v.extend(l3::CASES.iter());
    v.extend(k1::CASES.iter());
    v.extend(k2::CASES.iter());
    v.extend(klive::CASES.iter());
    v.extend(containers::CASES.iter());
    v
}
