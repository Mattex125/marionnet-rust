// The oracle's drawing of the network, in the dot language.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Ported from `network#dotTrad` (`user_level.ml`), the nodes' `dotTrad`, `dotImg`,
//! `label_for_dot`, `dot_fontsize_statement`, `dotPortForEdges`/`dotLabelForEdges`, the cables'
//! `dot_traduction` (`cable.ml`) and the drawing options (`sketch.ml`). The oracle writes this
//! text to `<project>/tmp/sketch.dot` and renders it with `dot -Tpng`; the GUI of the port uses
//! it to place the components of a project which has no positions yet ([`layout`]), and to
//! export the classic drawing. L2-22 checks it against the oracle's own file.

use crate::model::{Cable, DevState, Kind, Network, Node};
use crate::ocaml::string_of_float;
use std::collections::HashMap;
use std::io::Write;
use std::process::{Command, Stdio};

const DIRECT_CABLE_COLOR: &str = "#949494";
const CROSSOVER_CABLE_COLOR: &str = "#6d8dc0";
const LABEL_COLOR: &str = "#3a3936";
const TABLE: &str = "<TABLE BORDER=\"0\" CELLBORDER=\"0\" CELLSPACING=\"0\" CELLPADDING=\"0\">";

/// `Simulated_device.icon_suffix`.
fn icon_suffix(s: DevState) -> &'static str {
    match s {
        DevState::On => "on",
        DevState::Sleeping => "pause",
        DevState::Off | DevState::NoDevice => "off",
    }
}

/// The prefix of the icon files (`ico.<prefix>.<state>.<size>.png`).
fn icon_prefix(k: Kind) -> &'static str {
    match k {
        Kind::WorldBridge => "lan_bridge",
        k => k.name(),
    }
}

/// The first three bytes of a dotted address.
fn three_bytes(a: &str) -> String {
    a.split('.').take(3).collect::<Vec<_>>().join(".")
}

/// `label_for_dot`: the label, but a gateway or a NAT bridge shows its address first.
fn label_for_dot(n: &Node) -> String {
    let address = match n.kind {
        Kind::WorldGateway => Some(format!("{}.2/24", three_bytes(&n.network_address))),
        Kind::NatBridge => Some(format!("{}.1/24", three_bytes(&n.network_address))),
        _ => None,
    };
    match (address, n.label.as_str()) {
        (Some(a), "") => a,
        (Some(a), l) => format!("{a} <br/> {l}"),
        (None, l) => l.to_string(),
    }
}

fn node_dot(n: &Node, iconsize: &str, images: &str) -> String {
    let fontsize = if n.kind == Kind::Machine {
        ""
    } else {
        "fontsize=8,"
    };
    let label = label_for_dot(n);
    let label_line = if label.is_empty() {
        String::new()
    } else {
        format!("<TR><TD><FONT COLOR=\"{LABEL_COLOR}\">{label}</FONT></TD></TR>")
    };
    let img = format!(
        "{images}ico.{}.{}.{iconsize}.png",
        icon_prefix(n.kind),
        icon_suffix(n.state)
    );
    format!(
        "{name} [{fontsize}shape=plaintext,label=<\n{TABLE}\n  <TR><TD>{name}</TD></TR>\n  <TR><TD PORT=\"img\"><IMG SRC=\"{img}\"></IMG></TD></TR>\n{label_line}\n</TABLE>>];",
        name = n.name
    )
}

/// `dotLabelForEdges`: every kind of node shows the user index of the port, `[X]`.
fn port_label(net: &Network, node: &str, port: &str) -> String {
    let index = net
        .node_index(node)
        .and_then(|i| {
            let n = &net.nodes[i];
            net.user_port_names(n)
                .iter()
                .position(|p| p == port)
                .map(|p| p as i64 + n.kind.user_port_offset())
        })
        .unwrap_or(0);
    format!("[{index}]")
}

/// `vertexlab`: no port (`dotPortForEdges` is empty for every kind), a label: a table.
fn vertex_label(iden: &str, portlabel: &str) -> String {
    format!(
        ",{iden}=<\n{TABLE}\n\n<TR><TD><FONT COLOR=\"{LABEL_COLOR}\">{portlabel}</FONT></TD></TR>\n</TABLE>\n>"
    )
}

fn node_label(net: &Network, name: &str) -> String {
    net.node_index(name)
        .map(|i| net.nodes[i].label.clone())
        .unwrap_or_default()
}

fn cable_dot(net: &Network, c: &Cable, curved_lines: bool) -> String {
    let (mut n1, mut r1, mut n2, mut r2) = (&c.left.0, &c.left.1, &c.right.0, &c.right.1);
    if c.reversed {
        std::mem::swap(&mut n1, &mut n2);
        std::mem::swap(&mut r1, &mut r2);
    }
    let corner = if curved_lines { "" } else { ":c" };
    let end = |n: &str| {
        if node_label(net, n).is_empty() {
            format!("{n}:img{corner}")
        } else {
            n.to_string()
        }
    };
    let (tail, head) = (end(n1), end(n2));
    let taillabel = vertex_label("taillabel", &port_label(net, n1, r1));
    let headlabel = vertex_label("headlabel", &port_label(net, n2, r2));
    let cable_label = if c.label.is_empty() {
        c.name.clone()
    } else {
        format!("{}  {}", c.name, c.label)
    };
    let dashed = if c.connected { "" } else { "style=dashed," };
    let color = if c.crossover {
        CROSSOVER_CABLE_COLOR
    } else {
        DIRECT_CABLE_COLOR
    };
    format!(
        "{tail} -> {head} [arrowhead=obox, arrowtail=obox, arrowsize=0.4,{dashed}label=<<FONT COLOR=\"{color}\">{cable_label}</FONT>>{taillabel}{headlabel}];"
    )
}

/// `StringExtra.Text.to_string`: every line ends with a newline.
fn text(lines: impl Iterator<Item = String>) -> String {
    lines
        .map(|l| if l.ends_with('\n') { l } else { l + "\n" })
        .collect()
}

/// The text the oracle writes to `tmp/sketch.dot`. `images` is the directory of the icons,
/// with its trailing slash (the oracle's `Initialization.Path.images`).
pub fn sketch(net: &Network, images: &str) -> String {
    let d = &net.dot;
    // `ListExtra.permute (asFunction shuffler)`: position i shows node shuffler[i] (the
    // identity where the list says nothing); an index out of range makes the oracle raise,
    // here it falls back to the identity
    let nodes: Vec<&Node> = (0..net.nodes.len())
        .map(|i| {
            let j = d
                .shuffler
                .get(i)
                .and_then(|x| usize::try_from(*x).ok())
                .filter(|j| *j < net.nodes.len())
                .unwrap_or(i);
            &net.nodes[j]
        })
        .collect();
    let nodes = text(nodes.iter().map(|n| node_dot(n, &d.iconsize, images)));
    let edges = |crossover: bool| {
        text(
            net.cables
                .iter()
                .filter(|c| c.crossover == crossover)
                .map(|c| cable_dot(net, c, d.curved_lines)),
        )
    };
    let nodesep = string_of_float(d.nodesep);
    format!(
        "digraph plan {{\n\n\nrankdir={rankdir};\nnodesep={nodesep}; ranksep={nodesep};\n\n/* ***************\n        NODES\n   *************** */\n\n{nodes}\n/* ***********************\n      DIRECT CABLE EDGES\n   *********************** */\n\n\nedge [dir=none,color=\"{DIRECT_CABLE_COLOR}\",fontsize=8,labelfontsize=8,minlen=1.6,labeldistance={labeldistance},tailclip=true];\n\n{direct}\n/* *********************************\n      CROSSOVER/SERIAL CABLE EDGES\n   ********************************* */\n\nedge [headclip=true,minlen=1.6,color=\"{CROSSOVER_CABLE_COLOR}\",weight=1];\n\n{crossover}}} //END of digraph\n",
        rankdir = d.rankdir,
        labeldistance = string_of_float(d.labeldistance),
        direct = edges(false),
        crossover = edges(true),
    )
}

/// The centre of every node as `dot -Tplain` places it, in points (1/72 inch), y growing
/// downwards (the GUI's convention). `None` when `dot` cannot run or says nothing usable.
pub fn layout(dot_text: &str) -> Option<HashMap<String, (f64, f64)>> {
    let mut child = Command::new("dot")
        .arg("-Tplain")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(dot_text.as_bytes()).ok()?;
    let out = child.wait_with_output().ok()?;
    parse_plain(&String::from_utf8_lossy(&out.stdout))
}

/// `graph <scale> <width> <height>` then `node <name> <x> <y> …` lines, in inches, y upwards.
pub fn parse_plain(plain: &str) -> Option<HashMap<String, (f64, f64)>> {
    let mut height = None;
    let mut nodes = HashMap::new();
    for line in plain.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        match w.as_slice() {
            ["graph", _scale, _width, h, ..] => height = h.parse::<f64>().ok(),
            ["node", name, x, y, ..] => {
                if let (Ok(x), Ok(y)) = (x.parse::<f64>(), y.parse::<f64>()) {
                    nodes.insert(name.trim_matches('"').to_string(), (x, y));
                }
            }
            _ => {}
        }
    }
    let h = height?;
    Some(
        nodes
            .into_iter()
            .map(|(n, (x, y))| (n, (x * 72.0, (h - y) * 72.0)))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::Inventory;
    use std::sync::Arc;

    fn net() -> Network {
        let mut net = Network::new(Arc::new(Inventory::default()));
        net.new_node(Kind::Switch, "s1", None).unwrap();
        net.new_node(Kind::Hub, "h1", None).unwrap();
        net.new_node(Kind::WorldGateway, "g1", None).unwrap();
        net.new_cable("c1", true, ("s1", "port1"), ("h1", "port2"))
            .unwrap();
        net.new_cable("c2", false, ("g1", "port1"), ("s1", "port2"))
            .unwrap();
        net
    }

    #[test]
    fn nodes_and_both_kinds_of_cables_are_drawn() {
        let n = net();
        let d = sketch(&n, "/img/");
        assert!(d.starts_with("digraph plan {\n\n\nrankdir=TB;\nnodesep=0.5; ranksep=0.5;\n"));
        assert!(d.contains("s1 [fontsize=8,shape=plaintext,label=<"));
        assert!(d.contains("<IMG SRC=\"/img/ico.switch.off.large.png\">"));
        assert!(d.contains("s1:img:c -> h1:img:c [arrowhead=obox"));
        assert!(d.contains("<FONT COLOR=\"#3a3936\">[1]</FONT>"));
        assert!(d.contains("<FONT COLOR=\"#3a3936\">10.0.2.2/24</FONT>"));
        assert!(d.ends_with("} //END of digraph\n"));
        // crossover edges come after the direct ones
        assert!(d.find("g1:img:c -> s1").unwrap() < d.find("s1:img:c -> h1").unwrap());
    }

    #[test]
    fn plain_output_is_read_in_points_with_y_downwards() {
        let p = "graph 1 4 3\nnode s1 1 2.5 0.75 0.5 x solid plaintext black lightgrey\nnode \"h1\" 3 0.5 1 1 y\nedge s1 h1 0\nstop\n";
        let m = parse_plain(p).unwrap();
        assert_eq!(m["s1"], (72.0, 36.0));
        assert_eq!(m["h1"], (216.0, 180.0));
        assert!(parse_plain("node a 1 1").is_none());
    }

    #[test]
    fn the_layout_comes_from_graphviz_when_it_is_installed() {
        if Command::new("dot").arg("-V").output().is_err() {
            return;
        }
        let m = layout(&sketch(&net(), "/nonexistent/")).unwrap();
        assert_eq!(m.len(), 3);
    }
}
