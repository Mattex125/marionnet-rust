// What the canvas draws, read from the core in one go.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! A [`Scene`] is a copy of the parts of the session the canvas shows: the components and
//! their states, the cables and their endpoints, the saved positions, the addresses of the
//! interfaces, and the oracle's DOT of the network (for the placement of what has no
//! position). It is built on a worker thread, under a read-only guard (no event is published
//! by reading), and sent to the main thread.

use marionnet_core::layout::Layout;
use marionnet_core::model::{DevState, Kind};
use marionnet_core::project::State;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct SceneNode {
    pub name: String,
    pub kind: Kind,
    pub state: DevState,
    pub label: String,
    /// The user names of its ports (`eth0`…, `port1`…).
    pub ports: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SceneCable {
    pub name: String,
    pub crossover: bool,
    pub left: (String, String),
    pub right: (String, String),
    pub state: DevState,
    pub connected: bool,
    pub alive: u8,
    pub correct: bool,
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scene {
    pub active: bool,
    /// The working directory of the opened project: another one means another project (a
    /// "save as" keeps it).
    pub project: Option<std::path::PathBuf>,
    pub nodes: Vec<SceneNode>,
    pub cables: Vec<SceneCable>,
    pub layout: Option<Layout>,
    /// IPv4 address (with its prefix) of each `(node, port)` that has one.
    pub addresses: BTreeMap<(String, String), String>,
    /// The oracle's drawing of the network (`dot::sketch`), for placement.
    pub dot: String,
    /// `dotoptions`: rankdir, nodesep, curved lines (the auto-arrange popover).
    pub rankdir: String,
    pub nodesep: f64,
    pub curved: bool,
}

impl Scene {
    pub fn of(st: &State) -> Scene {
        let net = &st.net;
        let mut addresses = BTreeMap::new();
        for node in &net.ifconfig.rows {
            for port in &node.children {
                let a = port.str("IPv4 address");
                if !a.is_empty() {
                    addresses.insert((node.str("Name"), port.str("Name")), a);
                }
            }
        }
        Scene {
            active: st.active(),
            project: st.working_dir.clone(),
            nodes: net
                .nodes
                .iter()
                .map(|n| SceneNode {
                    name: n.name.clone(),
                    kind: n.kind,
                    state: n.state,
                    label: n.label.clone(),
                    ports: net.user_port_names(n),
                })
                .collect(),
            cables: net
                .cables
                .iter()
                .map(|c| SceneCable {
                    name: c.name.clone(),
                    crossover: c.crossover,
                    left: c.left.clone(),
                    right: c.right.clone(),
                    state: c.state,
                    connected: c.connected,
                    alive: c.alive,
                    correct: net.cable_is_correct(c),
                    label: c.label.clone(),
                })
                .collect(),
            layout: net.layout.clone(),
            addresses,
            dot: marionnet_core::dot::sketch(net, ""),
            rankdir: net.dot.rankdir.clone(),
            nodesep: net.dot.nodesep,
            curved: net.dot.curved_lines,
        }
    }
}
