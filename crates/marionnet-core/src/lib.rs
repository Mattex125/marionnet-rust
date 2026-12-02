// marionnet-core — headless engine of the Rust port of Marionnet.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// Phase 2: intentionally empty. The implementation starts in Phase 3, module by module,
// each one gated by the differential suite of `oracle-harness` (see docs/).

//! Headless engine of the Rust port of Marionnet.
//!
//! Planned modules (Phase 3): `persist` (.mar v3), `model` (user-level network),
//! `control` (the `--control-socket` protocol), `sim` (process orchestration),
//! `host` (privileged gates, reused verbatim from the OCaml project).
