// The oracle's drawing of the network, in the dot language.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Ported from `network#dotTrad` (`user_level.ml`), the nodes' `dotTrad`, `dotImg`,
//! `label_for_dot`, `dot_fontsize_statement`, `dotPortForEdges`/`dotLabelForEdges`, the cables'
//! `dot_traduction` (`cable.ml`) and the drawing options (`sketch.ml`). The oracle writes this
//! text to `<project>/tmp/sketch.dot` and renders it with `dot -Tpng`; the GUI of the port asks
//! Graphviz with it where to put the components of a project which has no positions yet
//! ([`placement`], [`layout`]), and exports the classic drawing ([`export`]). L2-22 checks
//! [`sketch`] against the oracle's own file.

use crate::model::{Cable, DevState, Kind, Network, Node};
use crate::ocaml::string_of_float;
use std::collections::HashMap;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

const DIRECT_CABLE_COLOR: &str = "#949494";
const CROSSOVER_CABLE_COLOR: &str = "#6d8dc0";
const LABEL_COLOR: &str = "#3a3936";
const TABLE: &str = "<TABLE BORDER=\"0\" CELLBORDER=\"0\" CELLSPACING=\"0\" CELLPADDING=\"0\">";

/// Who reads the text.
#[derive(Clone, Copy)]
enum Reader<'a> {
    /// The oracle, which has the icons in this directory.
    Oracle(&'a str),
    /// The Graphviz of this computer, asked for the places alone. It is told nothing that it
    /// could refuse: since its version 16 a picture that it does not find, or a word that it
    /// does not understand, leaves it without an answer.
    Placement,
    /// Whoever is given an exported drawing: no icon goes with it.
    Export,
}

impl Reader<'_> {
    /// `node`, `edge` and `graph` are good names for a component, and words of the language.
    fn name(self, name: &str) -> String {
        match self {
            Reader::Oracle(_) => name.to_string(),
            Reader::Placement | Reader::Export => format!("\"{name}\""),
        }
    }

    /// What the user wrote, in a label (the oracle leaves `<` and `&` to Graphviz, which takes
    /// them for its own marks).
    fn text(self, written: &str) -> String {
        match self {
            Reader::Oracle(_) => written.to_string(),
            Reader::Placement | Reader::Export => {
                let plain: String = written.chars().filter(|c| !c.is_control()).collect();
                plain
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
            }
        }
    }

    /// The cell of the icon.
    fn icon(self, n: &Node, size: &str) -> String {
        match self {
            Reader::Oracle(images) => format!(
                "<TD PORT=\"img\"><IMG SRC=\"{images}ico.{}.{}.{size}.png\"></IMG></TD>",
                icon_prefix(n.kind),
                icon_suffix(n.state)
            ),
            Reader::Placement => "<TD PORT=\"img\"></TD>".to_string(),
            Reader::Export => format!(
                "<TD PORT=\"img\" BORDER=\"1\" CELLPADDING=\"6\">{}</TD>",
                n.kind.name().replace('_', " ")
            ),
        }
    }
}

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
fn label_for_dot(n: &Node, reader: Reader) -> String {
    let address = match n.kind {
        Kind::WorldGateway => Some(format!("{}.2/24", three_bytes(&n.network_address))),
        Kind::NatBridge => Some(format!("{}.1/24", three_bytes(&n.network_address))),
        _ => None,
    };
    match (address, reader.text(&n.label).as_str()) {
        (Some(a), "") => a,
        (Some(a), l) => format!("{a} <br/> {l}"),
        (None, l) => l.to_string(),
    }
}

fn node_dot(n: &Node, iconsize: &str, reader: Reader) -> String {
    let fontsize = if n.kind == Kind::Machine {
        ""
    } else {
        "fontsize=8,"
    };
    let label = label_for_dot(n, reader);
    let label_line = if label.is_empty() {
        String::new()
    } else {
        format!("<TR><TD><FONT COLOR=\"{LABEL_COLOR}\">{label}</FONT></TD></TR>")
    };
    format!(
        "{id} [{fontsize}shape=plaintext,label=<\n{TABLE}\n  <TR><TD>{name}</TD></TR>\n  <TR>{icon}</TR>\n{label_line}\n</TABLE>>];",
        id = reader.name(&n.name),
        name = n.name,
        icon = reader.icon(n, iconsize)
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

fn cable_dot(net: &Network, c: &Cable, curved_lines: bool, reader: Reader) -> String {
    let (mut n1, mut r1, mut n2, mut r2) = (&c.left.0, &c.left.1, &c.right.0, &c.right.1);
    if c.reversed {
        std::mem::swap(&mut n1, &mut n2);
        std::mem::swap(&mut r1, &mut r2);
    }
    let corner = if curved_lines { "" } else { ":c" };
    let end = |n: &str| {
        let id = reader.name(n);
        if node_label(net, n).is_empty() {
            format!("{id}:img{corner}")
        } else {
            id
        }
    };
    let (tail, head) = (end(n1), end(n2));
    let taillabel = vertex_label("taillabel", &port_label(net, n1, r1));
    let headlabel = vertex_label("headlabel", &port_label(net, n2, r2));
    let cable_label = if c.label.is_empty() {
        c.name.clone()
    } else {
        format!("{}  {}", c.name, reader.text(&c.label))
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
    drawing(net, Reader::Oracle(images))
}

/// The same drawing for [`layout`].
pub fn placement(net: &Network) -> String {
    drawing(net, Reader::Placement)
}

/// The same drawing for a file of its own, which any Graphviz renders: the kind of each
/// component is written where the oracle has its icon.
pub fn export(net: &Network) -> String {
    drawing(net, Reader::Export)
}

fn drawing(net: &Network, reader: Reader) -> String {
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
    let nodes = text(nodes.iter().map(|n| node_dot(n, &d.iconsize, reader)));
    let edges = |crossover: bool| {
        text(
            net.cables
                .iter()
                .filter(|c| c.crossover == crossover)
                .map(|c| cable_dot(net, c, d.curved_lines, reader)),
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

/// Why there is no layout.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum NoLayout {
    #[error("Graphviz (dot) is needed to arrange the components")]
    NotInstalled,
    #[error("Graphviz could not arrange the components: {0}")]
    Refused(String),
}

/// How long Graphviz may look for its best drawing: it takes a tenth of a second for a few
/// hundred components, and minutes when they have several cables each, at random.
const PATIENCE: Duration = Duration::from_secs(5);

/// The first drawing that it finds.
const IN_A_HURRY: &[&str] = &["-Gnslimit=2", "-Gnslimit1=2", "-Gsplines=none"];

/// The centre of every node as `dot -Tplain` places it, in points (1/72 inch), y growing
/// downwards (the GUI's convention).
pub fn layout(dot_text: &str) -> Result<HashMap<String, (f64, f64)>, NoLayout> {
    for options in [&[], IN_A_HURRY] {
        let mut dot = Command::new("dot");
        dot.arg("-Tplain").args(options);
        let Some(out) = ask(dot, dot_text, PATIENCE)? else {
            continue;
        };
        // (it may end with an error and still have placed everything)
        return parse_plain(&String::from_utf8_lossy(&out.stdout)).ok_or_else(|| {
            let said = String::from_utf8_lossy(&out.stderr);
            let error = said.lines().find_map(|l| l.strip_prefix("Error: "));
            let why = error.or_else(|| said.lines().find(|l| !l.trim().is_empty()));
            NoLayout::Refused(why.unwrap_or("it gave no answer").trim().to_string())
        });
    }
    Err(NoLayout::Refused("it takes too long".into()))
}

/// What the program answers to `question`; `None` when it has not finished in time.
fn ask(mut program: Command, question: &str, limit: Duration) -> Result<Option<Output>, NoLayout> {
    let refused = |e: std::io::Error| NoLayout::Refused(e.to_string());
    let mut child = program
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => NoLayout::NotInstalled,
            _ => refused(e),
        })?;
    if let Some(mut input) = child.stdin.take() {
        // (one that ends without reading everything says why)
        let _ = input.write_all(question.as_bytes());
    }
    let pid = child.id() as libc::pid_t;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(child.wait_with_output()));
    match rx.recv_timeout(limit) {
        Ok(out) => out.map(Some).map_err(refused),
        Err(_) => {
            unsafe { libc::kill(pid, libc::SIGKILL) };
            Ok(None)
        }
    }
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

    fn graphviz() -> bool {
        Command::new("dot").arg("-V").output().is_ok()
    }

    #[test]
    fn the_layout_comes_from_graphviz_when_it_is_installed() {
        if !graphviz() {
            return;
        }
        let places = layout(&placement(&net())).unwrap();
        assert_eq!(places.len(), 3);
        // those of the oracle's text without its icons, for a version that still answers
        if let Ok(same) = layout(&sketch(&net(), "/nonexistent/")) {
            assert_eq!(places, same);
        }
        let refused = layout("digraph { a -> }").unwrap_err().to_string();
        assert!(refused.contains("syntax error"), "{refused}");
    }

    /// The Graphviz of 2026 gives nothing at all when it has something to complain about, the
    /// earlier ones a drawing with something missing: no version is to complain.
    #[test]
    fn graphviz_has_nothing_to_say_of_what_the_port_writes() {
        let mut n = Network::new(Arc::new(Inventory::default()));
        for (kind, name, label) in [
            (Kind::Switch, "edge", "R&D"),
            (Kind::Hub, "node", "a < b"),
            (Kind::Cloud, "Graph", ""),
            (Kind::WorldGateway, "strict", "<b>out</i> &amp;\u{1}"),
        ] {
            let i = n.new_node(kind, name, None).unwrap();
            n.nodes[i].label = label.to_string();
        }
        n.new_cable("subgraph", true, ("edge", "port1"), ("node", "port2"))
            .unwrap();
        n.new_cable("c1", false, ("strict", "port1"), ("edge", "port2"))
            .unwrap();
        n.new_cable("c2", false, ("Graph", "port0"), ("edge", "port3"))
            .unwrap();
        n.cables[0].label = "10 > 5 & more".into();
        for text in [placement(&n), export(&n)] {
            assert!(!text.contains("<IMG"), "{text}");
            if !graphviz() {
                continue;
            }
            let mut dot = Command::new("dot");
            dot.arg("-Tplain");
            let out = ask(dot, &text, Duration::from_secs(60)).unwrap().unwrap();
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success() && said.is_empty(), "{said}\n{text}");
            let places = parse_plain(&String::from_utf8_lossy(&out.stdout)).unwrap();
            let mut names: Vec<&str> = places.keys().map(String::as_str).collect();
            names.sort_unstable();
            assert_eq!(names, ["Graph", "edge", "node", "strict"]);
        }
        assert!(export(&n).contains(">world gateway</TD>"));
        // the oracle's own text stays as it was
        assert!(sketch(&n, "/img/").contains("\nedge [fontsize=8,shape=plaintext"));
        assert!(sketch(&n, "/img/").contains(">R&D</FONT>"));
    }

    #[test]
    fn nobody_waits_for_a_graphviz_that_does_not_end() {
        let mut slow = Command::new("sleep");
        slow.arg("30");
        let t0 = std::time::Instant::now();
        assert!(ask(slow, "digraph {}", Duration::from_millis(100))
            .unwrap()
            .is_none());
        assert!(t0.elapsed() < Duration::from_secs(5));
        let none = ask(Command::new("no-such-dot"), "", PATIENCE);
        assert_eq!(none.unwrap_err(), NoLayout::NotInstalled);
    }
}
