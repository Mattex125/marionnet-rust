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
    /// Has run since the project was made (a stopped guest has no device again).
    pub ever_started: bool,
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
    /// The addresses (with their prefix) of each `(node, port)` that has some: IPv4, then IPv6.
    pub addresses: BTreeMap<(String, String), Vec<String>>,
    /// The ports (`(node, port)`) and the cables (`(cable, "")`) with an active defect
    /// (loss, duplication, flipped bits or delay above zero, in a direction).
    pub defective: std::collections::BTreeSet<(String, String)>,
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
                let mut a = vec![port.str("IPv4 address"), port.str("IPv6 address")];
                a.retain(|a| !a.is_empty());
                if !a.is_empty() {
                    addresses.insert((node.str("Name"), port.str("Name")), a);
                }
            }
        }
        let mut defective = std::collections::BTreeSet::new();
        let active = |r: &marionnet_core::treeview::Row| -> bool {
            fn any(r: &marionnet_core::treeview::Row) -> bool {
                [
                    "Loss %",
                    "Duplication %",
                    "Flipped bits %",
                    "Minimum delay (ms)",
                    "Maximum delay (ms)",
                ]
                .iter()
                .any(|h| r.str(h).trim().parse::<f64>().is_ok_and(|v| v > 0.0))
                    || r.children.iter().any(any)
            }
            any(r)
        };
        for root in &net.defects.rows {
            let name = root.str("Name");
            if net.node_index(&name).is_some() {
                for port in &root.children {
                    if active(port) {
                        defective.insert((name.clone(), port.str("Name")));
                    }
                }
            } else if active(root) {
                defective.insert((name, String::new()));
            }
        }
        Scene {
            active: st.active(),
            defective,
            project: st.working_dir.clone(),
            nodes: net
                .nodes
                .iter()
                .map(|n| SceneNode {
                    name: n.name.clone(),
                    kind: n.kind,
                    state: n.state,
                    ever_started: n.ever_started,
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
