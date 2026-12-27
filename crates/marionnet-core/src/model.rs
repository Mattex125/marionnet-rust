// The network model: components, their attributes, the treeviews they own.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Ported from the oracle's user level (`user_level.ml` and one module per kind). A component
//! is described by an ordered list of attributes (`to_tree`), and modified one attribute at a
//! time (`eval_attr`, the oracle's `eval_forest_attribute`): this is how a project is loaded,
//! and how the control channel's `set` works. Failures carry the oracle's exception, whose
//! `Printexc` form is part of the channel's messages.

use crate::inventory::{Installations, Inventory, TERMINAL_CHOICES, TERMINAL_DEFAULT};
use crate::net;
use crate::ocaml::{
    self, bool_of_string, failwith, int_of_string, q, string_of_bool, string_of_float, Exn, Rng,
};
use crate::persist::json::Text;
use crate::persist::marshal;
use crate::persist::xforest::Tree;
use crate::treeview::{Item, Treeview, TvKind, NAME, TYPE, UNEDITABLE};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Machine,
    Router,
    Switch,
    Hub,
    Cloud,
    WorldGateway,
    WorldBridge,
    NatBridge,
}

pub const KNOWN_KINDS: [&str; 8] = [
    "machine",
    "router",
    "switch",
    "hub",
    "cloud",
    "world_bridge",
    "nat_bridge",
    "world_gateway",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Polarity {
    Mdi,
    MdiX,
    Auto,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Machine => "machine",
            Kind::Router => "router",
            Kind::Switch => "switch",
            Kind::Hub => "hub",
            Kind::Cloud => "cloud",
            Kind::WorldGateway => "world_gateway",
            Kind::WorldBridge => "world_bridge",
            Kind::NatBridge => "nat_bridge",
        }
    }
    pub fn of_name(s: &str) -> Option<Kind> {
        Some(match s {
            "machine" => Kind::Machine,
            "router" => Kind::Router,
            "switch" => Kind::Switch,
            "hub" => Kind::Hub,
            "cloud" => Kind::Cloud,
            "world_gateway" => Kind::WorldGateway,
            "world_bridge" => Kind::WorldBridge,
            "nat_bridge" => Kind::NatBridge,
            _ => return None,
        })
    }
    /// (min, max, default) number of ports.
    pub fn port_bounds(self) -> (i64, i64, i64) {
        match self {
            Kind::Machine => (1, 8, 1),
            Kind::Router | Kind::Switch | Kind::Hub | Kind::WorldGateway => (4, 16, 4),
            Kind::Cloud => (2, 2, 2),
            Kind::WorldBridge | Kind::NatBridge => (1, 16, 4),
        }
    }
    pub fn port_prefix(self) -> &'static str {
        match self {
            Kind::Machine => "eth",
            _ => "port",
        }
    }
    pub fn user_port_offset(self) -> i64 {
        match self {
            Kind::Machine | Kind::Router | Kind::Cloud => 0,
            _ => 1,
        }
    }
    pub fn defects_device_type(self) -> &'static str {
        match self {
            Kind::WorldGateway => "router",
            k => k.name(),
        }
    }
    pub fn is_vm(self) -> bool {
        matches!(self, Kind::Machine | Kind::Router)
    }
}

pub const QUAGGA: [&str; 7] = ["zebra", "rip", "ripng", "ospf", "bgp", "ospf6", "isis"];

pub fn quagga_default_content(acronym: &str) -> &'static str {
    match acronym {
        "zebra" => include_str!("quagga/zebra.conf"),
        "rip" => include_str!("quagga/rip.conf"),
        "ripng" => include_str!("quagga/ripng.conf"),
        "ospf" => include_str!("quagga/ospf.conf"),
        "bgp" => include_str!("quagga/bgp.conf"),
        "ospf6" => include_str!("quagga/ospf6.conf"),
        "isis" => include_str!("quagga/isis.conf"),
        _ => "",
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RcScript {
    pub active: bool,
    pub content: String,
    pub file: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Quagga {
    pub acronym: &'static str,
    pub selected: bool,
    pub terminal: bool,
    pub rc: RcScript,
}

/// The simulated device of a component (`Simulated_device` of the oracle): `NoDevice` (no
/// process at all), `Off` (a node keeps its hublets), `On`, `Sleeping`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevState {
    NoDevice,
    Off,
    On,
    Sleeping,
}

impl DevState {
    /// The state the control channel publishes.
    pub fn script_name(self) -> &'static str {
        match self {
            DevState::NoDevice | DevState::Off => "off",
            DevState::On => "on",
            DevState::Sleeping => "sleeping",
        }
    }
    pub fn has_device(self) -> bool {
        self != DevState::NoDevice
    }
    pub fn can_startup(self) -> bool {
        matches!(self, DevState::NoDevice | DevState::Off)
    }
    pub fn can_modify(self) -> bool {
        self.can_startup()
    }
    pub fn can_gracefully_shutdown(self) -> bool {
        matches!(self, DevState::On | DevState::Sleeping)
    }
    pub fn can_suspend(self) -> bool {
        self == DevState::On
    }
    pub fn can_resume(self) -> bool {
        self == DevState::Sleeping
    }
}

#[derive(Debug, Clone)]
pub struct Node {
    /// The oracle's component id (one counter for nodes and cables, never reset).
    pub id: u64,
    pub kind: Kind,
    pub name: String,
    /// The name the component was built with: the oracle's `id_name_label` messages keep it.
    pub ctor_name: String,
    pub label: String,
    pub port_no: i64,
    pub state: DevState,
    pub ever_started: bool,
    // virtual machines
    pub epithet: String,
    pub variant: Option<String>,
    pub kernel: String,
    pub terminal: String,
    pub memory: i64,
    pub console_no: i64,
    /// machine and switch: `rc_config`; router: `rc_config_unix`.
    pub rc: Option<RcScript>,
    pub quagga: Vec<Quagga>,
    pub show_unix_terminal: bool,
    // switch
    pub auto_mdix: bool,
    pub show_vde_terminal: bool,
    pub activate_fstp: bool,
    // world gateway, NAT bridge
    pub network_address: String,
    pub dhcp_enabled: bool,
    pub ipv6_enabled: bool,
    pub ipv6_address: String,
    pub radvd_enabled: bool,
}

#[derive(Debug, Clone)]
pub struct Cable {
    pub id: u64,
    pub state: DevState,
    /// Plugged (not suspended by the user).
    pub connected: bool,
    /// `alive_endpoint_no`: 1 when connected, plus one per endpoint whose node has a device;
    /// the wirefilter runs at 3.
    pub alive: u8,
    pub name: String,
    pub ctor_name: String,
    pub label: String,
    pub crossover: bool,
    pub left: (String, String),
    pub right: (String, String),
    /// Drawing option (dotoptions `inverted_cable_names`).
    pub reversed: bool,
    /// End of the reconnection a defect change set off (see [`Cable::reconnection_in_flight`]).
    pub reconnect_at: Option<f64>,
}

/// The memory that a machine can have, in MiB.
pub const MEMORY: std::ops::RangeInclusive<i64> = 8..=1024;

/// How long the oracle's asynchronous reconnection of a cable lasts, as observed.
pub const RECONNECTION_DELAY: f64 = 0.5;

/// The icon of a cable in the table of the defects, by its kind.
pub fn cable_icon(crossover: bool) -> &'static str {
    if crossover {
        "crossover-cable"
    } else {
        "straight-cable"
    }
}

impl Cable {
    /// A cable is connected unless suspended (which needs running endpoints).
    pub fn is_connected(&self) -> bool {
        self.connected
    }
    /// The oracle reconnects a cable after a defect change with two tasks of its task runner
    /// (suspend, then resume). While they run, a second defect change finds the cable
    /// disconnected and does not reconnect it again (`reconnected: false`), whereas `can`
    /// still answers about the connected cable: quirk Q-22.
    pub fn reconnection_in_flight(&self) -> bool {
        matches!(self.reconnect_at, Some(t) if ocaml::now() < t)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Severity {
    Info,
    Warning,
}

#[derive(Debug, Clone)]
pub struct ImportWarning {
    pub summary: String,
    pub detail: String,
    pub severity: Severity,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DotOptions {
    pub iconsize: String,
    pub shuffler: Vec<i64>,
    pub rankdir: String,
    pub curved_lines: bool,
    pub nodesep: f64,
    pub labeldistance: f64,
    pub extrasize: f64,
    pub gui_callbacks_disable: bool,
}

impl Default for DotOptions {
    fn default() -> Self {
        DotOptions {
            iconsize: "large".into(),
            shuffler: vec![],
            rankdir: "TB".into(),
            curved_lines: false,
            nodesep: 0.5,
            labeldistance: 1.6,
            extrasize: 0.0,
            gui_callbacks_disable: false,
        }
    }
}

pub struct Network {
    pub nodes: Vec<Node>,
    pub cables: Vec<Cable>,
    pub ifconfig: Treeview,
    pub defects: Treeview,
    pub history: Treeview,
    pub documents: Treeview,
    pub dot: DotOptions,
    pub inv: Arc<Inventory>,
    pub rng: Rng,
    rc_counter: u64,
    /// The component ids handed out so far (`User_level.generator`).
    pub id_counter: u64,
    pub import_in_progress: bool,
    pub import_warnings: Vec<ImportWarning>,
    /// Something of the project's file is not here (a component whose image is not installed, the
    /// disks of the other kind of machine): written over that file, this network would lose it.
    pub incomplete: bool,
    /// The disk state (a row of the history) which the start in progress was asked to go from.
    pub start_from: Option<String>,
    /// `<working directory>/<root>` of the open project.
    pub root: PathBuf,
    pub working_dir: PathBuf,
    /// Where the GUI draws the components (`netmodel/layout.json`), when the project has it.
    pub layout: Option<crate::layout::Layout>,
}

fn t(s: &str) -> Text {
    Text(ocaml::bytes_of_str(s))
}

fn s_of(x: &Text) -> String {
    ocaml::string_of_bytes(&x.0)
}

pub fn well_formed_label(x: &str) -> bool {
    !x.contains('<') && !x.contains('>')
}

impl Network {
    pub fn new(inv: Arc<Inventory>) -> Network {
        Network {
            nodes: vec![],
            cables: vec![],
            ifconfig: Treeview::new(TvKind::Ifconfig),
            defects: Treeview::new(TvKind::Defects),
            history: Treeview::new(TvKind::History),
            documents: Treeview::new(TvKind::Documents),
            dot: DotOptions::default(),
            inv,
            rng: Rng::new(),
            rc_counter: 0,
            id_counter: 0,
            import_in_progress: false,
            import_warnings: vec![],
            incomplete: false,
            start_from: None,
            root: PathBuf::new(),
            working_dir: PathBuf::new(),
            layout: None,
        }
    }

    /// Forget every component and every treeview row.
    pub fn reset(&mut self) {
        self.nodes.clear();
        self.cables.clear();
        self.ifconfig.clear();
        self.defects.clear();
        self.history.clear();
        self.documents.clear();
        self.dot = DotOptions::default();
        self.import_warnings.clear();
        self.incomplete = false;
        self.start_from = None;
        self.layout = None;
    }

    pub fn states_dir(&self) -> PathBuf {
        self.root.join("states")
    }

    /// The four tables that a project keeps.
    pub fn tables(&self) -> [&Treeview; 4] {
        [
            &self.ifconfig,
            &self.defects,
            &self.history,
            &self.documents,
        ]
    }

    /// The temporary folder in which the project is unpacked, in words for the user.
    pub(crate) fn temporary_folder(&self) -> String {
        let folder = self.working_dir.parent().unwrap_or(Path::new("/tmp"));
        crate::host::markup_escape(&folder.display().to_string())
    }

    pub fn hostfs_of(&self, name: &str) -> PathBuf {
        self.root.join("hostfs").join(name)
    }

    pub fn installations(&self, kind: Kind) -> &Installations {
        if kind == Kind::Router {
            &self.inv.router
        } else {
            &self.inv.machine
        }
    }

    pub fn names(&self) -> Vec<String> {
        self.nodes
            .iter()
            .map(|n| n.name.clone())
            .chain(self.cables.iter().map(|c| c.name.clone()))
            .collect()
    }

    pub fn name_exists(&self, n: &str) -> bool {
        self.nodes.iter().any(|x| x.name == n) || self.cables.iter().any(|x| x.name == n)
    }

    pub fn node_index(&self, n: &str) -> Option<usize> {
        self.nodes.iter().position(|x| x.name == n)
    }

    /// The name that the component `id`, a node or a cable, has now.
    pub fn name_of(&self, id: u64) -> Option<String> {
        let nodes = self.nodes.iter().map(|n| (n.id, &n.name));
        let cables = self.cables.iter().map(|c| (c.id, &c.name));
        let found = nodes.chain(cables).find(|(i, _)| *i == id);
        found.map(|(_, name)| name.clone())
    }

    pub fn cable_index(&self, n: &str) -> Option<usize> {
        self.cables.iter().position(|x| x.name == n)
    }

    fn fresh_rc_basename(&mut self) -> String {
        self.rc_counter += 1;
        format!(
            "rc_config.{:05}{:04}",
            self.rng.int(100000),
            self.rc_counter
        )
    }

    pub(crate) fn fresh_cow_name(&mut self) -> String {
        loop {
            let c = format!(
                "{}-{}-{}.cow",
                self.rng.int(65536),
                self.rng.int(65536),
                self.rng.int(65536)
            );
            if !self.states_dir().join(&c).exists() {
                return c;
            }
        }
    }

    // ---- ports ------------------------------------------------------------------------

    pub fn user_port_names(&self, n: &Node) -> Vec<String> {
        (0..n.port_no)
            .map(|i| format!("{}{}", n.kind.port_prefix(), i + n.kind.user_port_offset()))
            .collect()
    }

    fn busy_ports(&self, node: &str) -> Vec<String> {
        let mut out = vec![];
        for c in &self.cables {
            if c.left.0 == node {
                out.push(c.left.1.clone());
            }
            if c.right.0 == node {
                out.push(c.right.1.clone());
            }
        }
        out
    }

    pub fn free_user_port_names(&self, n: &Node) -> Vec<String> {
        let busy = self.busy_ports(&n.name);
        self.user_port_names(n)
            .into_iter()
            .filter(|p| !busy.contains(p))
            .collect()
    }

    /// `network#port_no_lower_of`: the smallest port count compatible with the cables, a
    /// multiple of the kind's minimum.
    pub fn port_no_lower_of(&self, n: &Node) -> i64 {
        let names = self.user_port_names(n);
        let busy = self.busy_ports(&n.name);
        let max_busy: i64 = names
            .iter()
            .enumerate()
            .filter(|(_, p)| busy.contains(p))
            .map(|(i, _)| i as i64)
            .max()
            .unwrap_or(-1);
        let k = n.kind.port_bounds().0;
        let min_port_no = max_busy + 1;
        let min_multiple = ((min_port_no as f64 / k as f64).ceil() * k as f64) as i64;
        min_multiple.max(k)
    }

    pub fn cables_of(&self, node: &str) -> Vec<String> {
        self.cables
            .iter()
            .filter(|c| c.left.0 == node || c.right.0 == node)
            .map(|c| c.name.clone())
            .collect()
    }

    pub fn polarity(&self, node: &str) -> Polarity {
        match self.node_index(node).map(|i| &self.nodes[i]) {
            Some(n) => match n.kind {
                Kind::Machine | Kind::Router => Polarity::Mdi,
                Kind::Hub => Polarity::MdiX,
                Kind::Switch if n.auto_mdix => Polarity::Auto,
                Kind::Switch => Polarity::MdiX,
                _ => Polarity::Auto,
            },
            None => Polarity::Auto,
        }
    }

    pub fn cable_is_correct(&self, c: &Cable) -> bool {
        match (self.polarity(&c.left.0), self.polarity(&c.right.0)) {
            (Polarity::Auto, _) | (_, Polarity::Auto) => true,
            (Polarity::MdiX, Polarity::Mdi) | (Polarity::Mdi, Polarity::MdiX) => !c.crossover,
            _ => c.crossover,
        }
    }

    // ---- treeview entries -------------------------------------------------------------

    fn defects_add_port(&mut self, device: &str, prefix: &str, offset: i64) {
        let Some(i) = self.defects.root_index(device) else {
            return;
        };
        let current = self.defects.rows[i].children.len() as i64;
        let dev_id = self.defects.rows[i].id.clone();
        let port_type = match self.defects.rows[i].icon(TYPE).as_str() {
            "machine" | "gateway" => "machine-port",
            _ => "other-device-port",
        };
        let rng = &mut self.rng;
        let port_id = self.defects.add_row(
            Some(&dev_id),
            vec![
                (NAME, Item::Str(format!("{prefix}{}", current + offset))),
                (TYPE, Item::Icon(port_type.into())),
                (UNEDITABLE, Item::Check(true)),
            ],
            rng,
        );
        for d in ["inward", "outward"] {
            let mut f = vec![(NAME, Item::Str(d.into())), (TYPE, Item::Icon(d.into()))];
            f.extend(non_defective_defaults());
            self.defects.add_row(Some(&port_id), f, rng);
        }
    }

    fn defects_update_port_no(&mut self, n: &Node, port_no: i64) {
        let (prefix, offset) = (n.kind.port_prefix(), n.kind.user_port_offset());
        let old = self.defects.children_no_of(&n.name) as i64;
        if port_no >= old {
            for _ in old..port_no {
                self.defects_add_port(&n.name, prefix, offset);
            }
        } else {
            self.defects.truncate_children(&n.name, port_no as usize);
        }
    }

    fn ensure_defects_entry(&mut self, n: &Node) {
        if self.defects.root(&n.name).is_none() {
            let rng = &mut self.rng;
            self.defects.add_row(
                None,
                vec![
                    (NAME, Item::Str(n.name.clone())),
                    (TYPE, Item::Icon(n.kind.defects_device_type().into())),
                    (UNEDITABLE, Item::Check(true)),
                ],
                rng,
            );
            self.defects_update_port_no(n, n.port_no);
        } else {
            // repair: as many ports as the component, two directions under each port
            self.defects_update_port_no(n, n.port_no);
            let ports: Vec<String> = self
                .defects
                .root(&n.name)
                .map(|r| r.children.iter().map(|c| c.id.clone()).collect())
                .unwrap_or_default();
            for pid in ports {
                self.complete_direction_rows(&pid, &[("inward", "inward"), ("outward", "outward")]);
            }
        }
    }

    fn complete_direction_rows(&mut self, parent_id: &str, expected: &[(&str, &str)]) {
        let present: Vec<String> = self
            .defects
            .find(parent_id)
            .map(|r| r.children.iter().map(|c| c.icon(TYPE)).collect())
            .unwrap_or_default();
        for (ty, name) in expected {
            if !present.iter().any(|p| p == ty) {
                let mut f = vec![
                    (NAME, Item::Str(name.to_string())),
                    (TYPE, Item::Icon(ty.to_string())),
                ];
                f.extend(non_defective_defaults());
                let rng = &mut self.rng;
                self.defects.add_row(Some(parent_id), f, rng);
            }
        }
    }

    fn ensure_cable_defects_entry(&mut self, c: &Cable) {
        let left = format!("to {} ({})", c.left.0, c.left.1);
        let right = format!("to {} ({})", c.right.0, c.right.1);
        if let Some(r) = self.defects.root(&c.name) {
            let id = r.id.clone();
            self.complete_direction_rows(&id, &[("leftward", &left), ("rightward", &right)]);
            return;
        }
        let rng = &mut self.rng;
        let id = self.defects.add_row(
            None,
            vec![
                (NAME, Item::Str(c.name.clone())),
                (TYPE, Item::Icon(cable_icon(c.crossover).into())),
                (UNEDITABLE, Item::Check(true)),
            ],
            rng,
        );
        for (name, dir) in [(left, "leftward"), (right, "rightward")] {
            let mut f = vec![(NAME, Item::Str(name)), (TYPE, Item::Icon(dir.into()))];
            f.extend(non_defective_defaults());
            self.defects.add_row(Some(&id), f, rng);
        }
    }

    fn ifconfig_add_port(&mut self, device: &str, completions: &[(&str, Vec<(&str, Item)>)]) {
        let Some(i) = self.ifconfig.root_index(device) else {
            return;
        };
        let current = self.ifconfig.rows[i].children.len();
        let dev_id = self.ifconfig.rows[i].id.clone();
        let ty = self.ifconfig.rows[i].icon(TYPE);
        let port_type = match ty.as_str() {
            "machine" | "world_bridge" | "nat_bridge" | "gateway" => "machine-port",
            "router" => "router-port",
            _ => "other-device-port",
        };
        let prefix = match ty.as_str() {
            "machine" | "world_bridge" | "nat_bridge" | "gateway" => "eth",
            _ => "port",
        };
        let port_name = format!("{prefix}{current}");
        let mut f = vec![
            (NAME, Item::Str(port_name.clone())),
            (TYPE, Item::Icon(port_type.into())),
        ];
        if let Some((_, extra)) = completions.iter().find(|(p, _)| *p == port_name) {
            f.extend(extra.iter().cloned());
        }
        let rng = &mut self.rng;
        self.ifconfig.add_row(Some(&dev_id), f, rng);
    }

    fn ifconfig_update_port_no(&mut self, n: &Node, port_no: i64) {
        let old = self.ifconfig.children_no_of(&n.name) as i64;
        let completions = router_completions(n.kind);
        if port_no >= old {
            for _ in old..port_no {
                self.ifconfig_add_port(&n.name, &completions);
            }
        } else {
            self.ifconfig.truncate_children(&n.name, port_no as usize);
        }
    }

    fn add_my_ifconfig(&mut self, n: &Node) {
        if self.ifconfig.root(&n.name).is_some() {
            return;
        }
        let rng = &mut self.rng;
        let e = || Item::Str(String::new());
        self.ifconfig.add_row(
            None,
            vec![
                (NAME, Item::Str(n.name.clone())),
                (TYPE, Item::Icon(n.kind.name().into())),
                (UNEDITABLE, Item::Check(true)),
                ("MTU", e()),
                ("MAC address", e()),
                ("IPv4 address", e()),
                ("IPv4 gateway", e()),
                ("IPv6 address", e()),
                ("IPv6 gateway", e()),
            ],
            rng,
        );
        self.ifconfig_update_port_no(n, n.port_no);
    }

    fn prefixed_epithet(&self, n: &Node) -> String {
        format!("{}{}", self.installations(n.kind).prefix, n.epithet)
    }

    fn add_my_history(&mut self, n: &Node) {
        if self
            .history
            .all_rows()
            .iter()
            .any(|r| r.name() == Some(&n.name))
        {
            return;
        }
        let prefixed = self.prefixed_epithet(n);
        let comment = match &n.variant {
            Some(v) => format!("{prefixed} : variant {}", ocaml_quote_plain(v)),
            None => prefixed.clone(),
        };
        let cow = self.fresh_cow_name();
        let rng = &mut self.rng;
        let id = self.history.add_row(
            None,
            vec![
                (NAME, Item::Str(n.name.clone())),
                ("Comment", Item::Str(comment)),
                (TYPE, Item::Icon(n.kind.name().into())),
                ("Activation scenario", Item::Str("[no scenario]".into())),
                ("Timestamp", Item::Str("-".into())),
                ("Prefixed filesystem", Item::Str(prefixed)),
                ("File name", Item::Str(cow)),
            ],
            rng,
        );
        self.history
            .set_field(&id, crate::treeview::HIGHLIGHT, Item::Check(true));
    }

    /// `has_left_traces`: has this component run, in this session or in an earlier one that the
    /// project remembers?
    pub fn has_run(&self, n: &Node) -> bool {
        n.ever_started || self.history_states_named(&n.name) > 1
    }

    /// History rows of a component (every level).
    pub fn history_row_ids_of(&self, name: &str) -> Vec<String> {
        self.history
            .all_rows()
            .iter()
            .filter(|r| r.name() == Some(name))
            .map(|r| r.id.clone())
            .collect()
    }

    fn without_cow_states(&self, name: &str) -> bool {
        let dir = self.states_dir();
        self.history_row_ids_of(name)
            .iter()
            .all(|id| !dir.join(self.history.field(id, "File name")).exists())
    }

    /// Were the saved disks of a component written by the other kind of machine than this one
    /// (`container`, or User-Mode Linux)? It cannot read them, on any computer. An empty file
    /// says nothing of the others: a container that changed nothing leaves one, and so does a
    /// copy on a full disk. Only empty files are nothing to lose, and no User-Mode Linux guest
    /// starts from them.
    fn has_disks_of_the_other_kind(&self, name: &str, container: bool) -> bool {
        let dir = self.states_dir();
        let disks: Vec<PathBuf> = self
            .history_row_ids_of(name)
            .iter()
            .map(|id| self.history.field(id, "File name"))
            // a name that leads out of the project is not read (`unsafe_file_names`)
            .filter(|f| plain_file_name(f))
            .map(|f| dir.join(f))
            .filter(|f| f.exists())
            .collect();
        let mut written = disks
            .iter()
            .filter(|f| std::fs::metadata(f).is_ok_and(|m| m.len() > 0))
            .peekable();
        if written.peek().is_none() {
            return !container && !disks.is_empty();
        }
        written.any(|f| crate::container::is_container_disk(f) != container)
    }

    /// Delete the saved disks of a component: its history is that of a new one.
    fn forget_disks(&mut self, name: &str) {
        let dir = self.states_dir();
        for id in self.history_row_ids_of(name) {
            let file = self.history.field(&id, "File name");
            if plain_file_name(&file) {
                let _ = std::fs::remove_file(dir.join(file));
            }
        }
        let mut first = true;
        self.history.rows.retain_mut(|r| {
            r.name() != Some(name) || {
                r.children.clear();
                r.set(crate::treeview::HIGHLIGHT, Item::Check(true));
                std::mem::take(&mut first)
            }
        });
    }

    fn redirect_history(&mut self, name: &str, prefixed: &str) {
        for id in self.history_row_ids_of(name) {
            let old_prefixed = self.history.field(&id, "Prefixed filesystem");
            let old_comment = self.history.field(&id, "Comment");
            self.history
                .set_field(&id, "Prefixed filesystem", Item::Str(prefixed.into()));
            if !old_prefixed.is_empty() && old_comment.starts_with(&old_prefixed) {
                let suffix = &old_comment[old_prefixed.len()..];
                self.history
                    .set_field(&id, "Comment", Item::Str(format!("{prefixed}{suffix}")));
            }
        }
    }

    // ---- creation ---------------------------------------------------------------------

    /// The oracle's constructors: defaults, then the component's treeview entries and its
    /// hostfs directory. `port_no` is not checked here (the callers do).
    pub fn new_node(&mut self, kind: Kind, name: &str, port_no: Option<i64>) -> Result<usize, Exn> {
        self.id_counter += 1;
        let id = self.id_counter;
        if !ocaml::identifierp(name, false) {
            return failwith(format!("Setting component {name}: invalid name"));
        }
        if self.name_exists(name) {
            return failwith(format!(
                "network#add_node: a component named {name} already exists"
            ));
        }
        let (_, _, default_ports) = kind.port_bounds();
        let port_no = if kind == Kind::Cloud {
            2
        } else {
            port_no.unwrap_or(default_ports)
        };
        let mut n = Node {
            id,
            kind,
            name: name.to_string(),
            ctor_name: name.to_string(),
            label: String::new(),
            port_no,
            state: DevState::NoDevice,
            ever_started: false,
            epithet: String::new(),
            variant: None,
            kernel: String::new(),
            terminal: TERMINAL_DEFAULT.into(),
            memory: if kind == Kind::Router { 128 } else { 48 },
            console_no: 1,
            rc: None,
            quagga: vec![],
            show_unix_terminal: false,
            auto_mdix: false,
            show_vde_terminal: false,
            activate_fstp: false,
            network_address: String::new(),
            dhcp_enabled: true,
            ipv6_enabled: false,
            ipv6_address: String::new(),
            radvd_enabled: true,
        };
        if kind.is_vm() {
            let inst = self.installations(kind);
            let Some(epithet) = inst.default_filesystem.clone() else {
                return failwith("no filesystem is installed");
            };
            n.kernel = inst.default_kernel_of(&epithet).unwrap_or_default();
            n.epithet = epithet;
        }
        match kind {
            Kind::Machine | Kind::Switch => {
                let file = self.fresh_rc_basename();
                n.rc = Some(RcScript {
                    active: false,
                    content: String::new(),
                    file,
                });
            }
            Kind::Router => {
                let file = self.fresh_rc_basename();
                n.rc = Some(RcScript {
                    active: false,
                    content: String::new(),
                    file,
                });
                for a in QUAGGA {
                    let file = self.fresh_rc_basename();
                    n.quagga.push(Quagga {
                        acronym: a,
                        selected: true,
                        terminal: false,
                        rc: RcScript {
                            active: false,
                            content: quagga_default_content(a).to_string(),
                            file,
                        },
                    });
                }
            }
            Kind::WorldGateway => {
                n.network_address = "10.0.2.0".into();
            }
            Kind::NatBridge => {
                n.network_address = self.first_free_nat_network_address();
                n.ipv6_address =
                    net::nat_ipv6_of_network_address(&n.network_address).unwrap_or_default();
            }
            _ => {}
        }
        self.nodes.push(n.clone());
        self.ensure_defects_entry(&n);
        if kind.is_vm() {
            self.add_my_ifconfig(&n);
            self.add_my_history(&n);
            let _ = std::fs::create_dir(self.hostfs_of(name));
        }
        Ok(self.nodes.len() - 1)
    }

    fn first_free_nat_network_address(&self) -> String {
        let taken: Vec<&str> = self
            .nodes
            .iter()
            .filter(|n| n.kind == Kind::NatBridge)
            .map(|n| n.network_address.as_str())
            .collect();
        for b3 in 101..=110 {
            let c = format!("192.168.{b3}.0");
            if !taken.contains(&c.as_str()) {
                return c;
            }
        }
        "192.168.101.0".into()
    }

    pub fn new_cable(
        &mut self,
        name: &str,
        crossover: bool,
        left: (&str, &str),
        right: (&str, &str),
    ) -> Result<usize, Exn> {
        for (node, port) in [left, right] {
            let Some(i) = self.node_index(node) else {
                return failwith(format!("get_node_by_name {node}"));
            };
            if !self
                .user_port_names(&self.nodes[i])
                .iter()
                .any(|p| p == port)
            {
                return failwith(format!("port_of_user_port_name: no port {port} on {node}"));
            }
        }
        self.id_counter += 1;
        let id = self.id_counter;
        if !ocaml::identifierp(name, false) {
            return failwith(format!("Setting component {name}: invalid name"));
        }
        let endpoints_with_device = [left.0, right.0]
            .iter()
            .filter(|n| {
                self.node_index(n)
                    .map(|i| self.nodes[i].state.has_device())
                    .unwrap_or(false)
            })
            .count() as u8;
        let c = Cable {
            id,
            state: DevState::NoDevice,
            connected: true,
            alive: 1 + endpoints_with_device,
            name: name.into(),
            ctor_name: name.into(),
            label: String::new(),
            crossover,
            left: (left.0.into(), left.1.into()),
            right: (right.0.into(), right.1.into()),
            reversed: false,
            reconnect_at: None,
        };
        self.cables.push(c.clone());
        self.ensure_cable_defects_entry(&c);
        Ok(self.cables.len() - 1)
    }

    // ---- destruction ------------------------------------------------------------------

    pub fn destroy_cable(&mut self, name: &str) {
        self.cables.retain(|c| c.name != name);
        self.defects.remove_root_by_name(name);
    }

    pub fn destroy_node(&mut self, name: &str) {
        for c in self.cables_of(name) {
            self.destroy_cable(&c);
        }
        let Some(i) = self.node_index(name) else {
            return;
        };
        let n = self.nodes.remove(i);
        self.defects.remove_root_by_name(name);
        if n.kind.is_vm() {
            self.ifconfig.remove_root_by_name(name);
            let dir = self.states_dir();
            for id in self.history_row_ids_of(name) {
                let _ = std::fs::remove_file(dir.join(self.history.field(&id, "File name")));
            }
            self.history.remove_root_by_name(name);
            let _ = std::fs::remove_dir_all(self.hostfs_of(name));
        }
        if let Some(l) = self.layout.as_mut() {
            l.remove(name);
        }
    }

    // ---- attributes -------------------------------------------------------------------

    pub fn node_tree(&self, n: &Node) -> Tree {
        let mut a: Vec<(String, String)> = vec![];
        let mut p = |k: &str, v: String| a.push((k.to_string(), v));
        p("name", n.name.clone());
        p("label", n.label.clone());
        match n.kind {
            Kind::Machine => {
                let rc = n.rc.clone().unwrap_or(RcScript {
                    active: false,
                    content: String::new(),
                    file: String::new(),
                });
                p("memory", n.memory.to_string());
                p("distrib", n.epithet.clone());
                p("variant", n.variant.clone().unwrap_or_default());
                p("kernel", n.kernel.clone());
                p("rc_config_active", string_of_bool(rc.active));
                p("rc_config_file", rc.file);
                p("console_no", n.console_no.to_string());
                p("terminal", n.terminal.clone());
                p("port_no", n.port_no.to_string());
            }
            Kind::Router => {
                let rc = n.rc.clone().unwrap_or(RcScript {
                    active: false,
                    content: String::new(),
                    file: String::new(),
                });
                p("distrib", n.epithet.clone());
                p("variant", n.variant.clone().unwrap_or_default());
                p("kernel", n.kernel.clone());
                p("show_unix_terminal", string_of_bool(n.show_unix_terminal));
                p("rc_config_unix_active", string_of_bool(rc.active));
                p("rc_config_unix_file", rc.file);
                p("terminal", n.terminal.clone());
                p("port_no", n.port_no.to_string());
                for qg in &n.quagga {
                    let a = qg.acronym;
                    p(&format!("quagga_{a}_selected"), string_of_bool(qg.selected));
                    p(&format!("quagga_{a}_terminal"), string_of_bool(qg.terminal));
                    p(&format!("quagga_{a}_active"), string_of_bool(qg.rc.active));
                    p(&format!("quagga_{a}_file"), qg.rc.file.clone());
                }
            }
            Kind::Switch => {
                let rc = n.rc.clone().unwrap_or(RcScript {
                    active: false,
                    content: String::new(),
                    file: String::new(),
                });
                p("port_no", n.port_no.to_string());
                p("auto_mdix", string_of_bool(n.auto_mdix));
                p("show_vde_terminal", string_of_bool(n.show_vde_terminal));
                p("activate_fstp", string_of_bool(n.activate_fstp));
                p("rc_config_active", string_of_bool(rc.active));
                p("rc_config_file", rc.file);
            }
            Kind::Hub | Kind::WorldBridge => p("port_no", n.port_no.to_string()),
            Kind::Cloud => {}
            Kind::WorldGateway => {
                p("network_address", n.network_address.clone());
                p("dhcp_enabled", string_of_bool(n.dhcp_enabled));
                p("port_no", n.port_no.to_string());
            }
            Kind::NatBridge => {
                p("network_address", n.network_address.clone());
                p("dhcp_enabled", string_of_bool(n.dhcp_enabled));
                p("ipv6_enabled", string_of_bool(n.ipv6_enabled));
                p("ipv6_address", n.ipv6_address.clone());
                p("radvd_enabled", string_of_bool(n.radvd_enabled));
                p("port_no", n.port_no.to_string());
            }
        }
        Tree {
            tag: Text::from(n.kind.name()),
            attrs: a.into_iter().map(|(k, v)| (t(&k), t(&v))).collect(),
            children: vec![],
        }
    }

    pub fn cable_tree(c: &Cable) -> Tree {
        let a = [
            ("name", c.name.clone()),
            ("label", c.label.clone()),
            ("crossover", string_of_bool(c.crossover)),
            ("leftnodename", c.left.0.clone()),
            ("leftreceptname", c.left.1.clone()),
            ("rightnodename", c.right.0.clone()),
            ("rightreceptname", c.right.1.clone()),
        ];
        Tree {
            tag: Text::from("cable"),
            attrs: a.iter().map(|(k, v)| (t(k), t(v))).collect(),
            children: vec![],
        }
    }

    /// The attributes of a component, as `get` shows them.
    pub fn fields_of(&self, name: &str) -> Option<(String, Vec<(String, String)>)> {
        let tree = match self.node_index(name) {
            Some(i) => self.node_tree(&self.nodes[i]),
            None => Network::cable_tree(&self.cables[self.cable_index(name)?]),
        };
        Some((
            s_of(&tree.tag),
            tree.attrs.iter().map(|(k, v)| (s_of(k), s_of(v))).collect(),
        ))
    }

    pub fn to_forest(&self) -> Vec<Tree> {
        let children: Vec<Tree> = self
            .nodes
            .iter()
            .map(|n| self.node_tree(n))
            .chain(self.cables.iter().map(Network::cable_tree))
            .collect();
        vec![Tree {
            tag: Text::from("network"),
            attrs: vec![],
            children,
        }]
    }

    fn vm_banner(&self, i: usize) -> String {
        format!(
            "User_level.virtual_machine: setting {}: ",
            self.nodes[i].name
        )
    }

    fn vm_fail<T>(&self, i: usize, msg: String) -> Result<T, Exn> {
        failwith(format!("{}{msg}", self.vm_banner(i)))
    }

    fn add_import_warning(&mut self, severity: Severity, summary: String, detail: String) {
        if self.import_in_progress {
            self.import_warnings.push(ImportWarning {
                summary,
                detail,
                severity,
            });
        }
    }

    fn remap_absent_distrib(&mut self, i: usize, x: &str, memory: Option<i64>) -> String {
        let kind = self.nodes[i].kind;
        let inst = self.installations(kind).clone();
        if inst.exists(x) {
            return x.to_string();
        }
        let family_of = |e: &str| -> Option<String> {
            let digits = e.trim_end_matches(|c: char| c.is_ascii_digit());
            (digits.len() < e.len() && digits.ends_with('-')).then(|| digits.to_string())
        };
        let containing = |sub: &str| inst.epithets().into_iter().find(|e| e.contains(sub));
        let trixie = || containing("trixie").or_else(|| inst.default_filesystem.clone());
        let wheezy = || containing("wheezy").or_else(trixie);
        let guignol = || containing("guignol").or_else(wheezy);
        let family_member = family_of(x).and_then(|f| {
            inst.epithets()
                .into_iter()
                .find(|e| family_of(e).as_deref() == Some(f.as_str()))
        });
        let candidate = match family_member {
            Some(e) => Some(e),
            None => {
                if x.contains("mandriva") || x.contains("lenny") {
                    wheezy()
                } else if x.contains("pinocchio") {
                    guignol()
                } else if x == "default" {
                    if kind == Kind::Router {
                        guignol()
                    } else {
                        match memory {
                            Some(m) if m >= 96 => trixie(),
                            Some(_) => wheezy(),
                            None => trixie(),
                        }
                    }
                } else {
                    inst.default_filesystem.clone()
                }
            }
        };
        let name = self.nodes[i].name.clone();
        let dev = kind.name();
        // from a PC to an ARM computer, or back: the component stays, without its disks (the
        // original, which has one kind of machine, drops a component whose disks it cannot use)
        let mut left_out = false;
        if let Some(e) = &candidate {
            left_out = self.has_disks_of_the_other_kind(&name, inst.is_container(e));
            if left_out {
                self.forget_disks(&name);
                self.incomplete = true;
                self.add_import_warning(
                    Severity::Warning,
                    format!("{dev} \"{name}\": the saved disks are left out"),
                    format!("The filesystem \"{x}\" is not installed; switched to \"{e}\", which cannot read them: they were written by the other kind of machine (a User-Mode Linux guest, or a container). The component starts from a clean disk. To keep them in the project, save it under another name."),
                );
            }
        }
        match candidate {
            Some(e) if left_out || self.without_cow_states(&name) => {
                if !left_out {
                    self.add_import_warning(
                        Severity::Info,
                        format!("{dev} \"{name}\": filesystem \"{x}\" \u{2192} \"{e}\""),
                        format!("The filesystem \"{x}\" is not installed; switched to \"{e}\". This is safe because the project carries no saved disk state for this component."),
                    );
                }
                let prefixed = format!("{}{}", inst.prefix, e);
                self.redirect_history(&name, &prefixed);
                e
            }
            Some(e) => {
                self.add_import_warning(
                    Severity::Warning,
                    format!("{dev} \"{name}\": filesystem \"{x}\" not installed \u{2014} component dropped"),
                    format!("Cannot switch to \"{e}\" because the project carries saved disk states bound to \"{x}\". The component is dropped from the loaded project. Do not save this project on this system, or the component will be lost permanently."),
                );
                x.to_string()
            }
            None => x.to_string(),
        }
    }

    fn remap_absent_variant(&mut self, i: usize, x: &str) -> Option<String> {
        let n = &self.nodes[i];
        let vs = self.installations(n.kind).variants_of(&n.epithet);
        if vs.iter().any(|v| v == x) {
            return Some(x.to_string());
        }
        let (dev, name, ep) = (n.kind.name(), n.name.clone(), n.epithet.clone());
        self.add_import_warning(
            Severity::Info,
            format!("{dev} \"{name}\": variant \"{x}\" removed"),
            format!("The variant \"{x}\" is not available for the filesystem \"{ep}\"; the component boots the pristine filesystem."),
        );
        None
    }

    fn remap_obsolete_kernel(&mut self, i: usize, k: &str) -> String {
        let n = &self.nodes[i];
        let inst = self.installations(n.kind);
        let broken_old = host_kernel_breaks_old_uml_stubs()
            && k.split('.')
                .next()
                .and_then(|s| s.parse::<i64>().ok())
                .map(|m| m < 4)
                .unwrap_or(false);
        if inst.kernel_exists(k) && !broken_old {
            return k.to_string();
        }
        let supported = inst.supported_kernels_of(&n.epithet);
        let candidate = supported
            .iter()
            .find(|e| e.ends_with("-i386"))
            .or_else(|| supported.first())
            .cloned();
        let (dev, name, ep) = (n.kind.name(), n.name.clone(), n.epithet.clone());
        match candidate {
            Some(e) if e != k => {
                let detail = if broken_old {
                    format!("The kernel \"{k}\" is unusable on this host; switched to \"{e}\".")
                } else {
                    format!("The kernel \"{k}\" is not installed; switched to \"{e}\".")
                };
                self.add_import_warning(
                    Severity::Info,
                    format!("{dev} \"{name}\": kernel \"{k}\" \u{2192} \"{e}\""),
                    detail,
                );
                e
            }
            _ => {
                self.add_import_warning(
                    Severity::Warning,
                    format!("{dev} \"{name}\": kernel \"{k}\" kept \u{2014} no replacement"),
                    format!("The kernel \"{k}\" is unusable on this host or not installed, and no replacement is available for the filesystem \"{ep}\". The component may fail to boot."),
                );
                k.to_string()
            }
        }
    }

    fn set_label(&mut self, i: Option<usize>, c: Option<usize>, x: &str) -> Result<(), Exn> {
        let ctor = match (i, c) {
            (Some(i), _) => self.nodes[i].ctor_name.clone(),
            (_, Some(c)) => self.cables[c].ctor_name.clone(),
            _ => String::new(),
        };
        if !well_formed_label(x) {
            return failwith(format!("Setting component {ctor}: invalid label"));
        }
        let v = ocaml::strip(x);
        match (i, c) {
            (Some(i), _) => self.nodes[i].label = v,
            (_, Some(c)) => self.cables[c].label = v,
            _ => {}
        }
        Ok(())
    }

    /// `set_name` as `eval_forest_attribute` does it (the defects row follows).
    fn set_node_name_plain(&mut self, i: usize, x: &str) -> Result<(), Exn> {
        let old = self.nodes[i].name.clone();
        if old == x {
            return Ok(());
        }
        if !ocaml::identifierp(x, false) {
            return failwith(format!("Renaming component {old}: invalid name {x}"));
        }
        if self.name_exists(x) {
            return failwith(format!(
                "Renaming component {old}: the name {x} is already used in the network"
            ));
        }
        self.defects.rename_root(&old, x);
        self.rename_in_cables(&old, x);
        self.nodes[i].name = x.to_string();
        Ok(())
    }

    fn rename_in_cables(&mut self, old: &str, new: &str) {
        for c in self.cables.iter_mut() {
            if c.left.0 == old {
                c.left.0 = new.to_string();
            }
            if c.right.0 == old {
                c.right.0 = new.to_string();
            }
        }
    }

    /// `set_port_no` as `eval_forest_attribute` does it (the defects rows follow).
    fn set_port_no_plain(&mut self, i: usize, p: i64) {
        if self.nodes[i].port_no != p {
            let n = self.nodes[i].clone();
            self.defects_update_port_no(&n, p);
            self.nodes[i].port_no = p;
        }
    }

    /// `update_structural_with ~name ~port_no` (the control channel's `set name|port_no`).
    pub fn update_structural(&mut self, i: usize, name: &str, port_no: i64) -> Result<(), Exn> {
        let old = self.nodes[i].name.clone();
        if name != old {
            if !ocaml::identifierp(name, false) {
                return failwith(format!("Renaming component {old}: invalid name {name}"));
            }
            if self.name_exists(name) {
                return failwith(format!(
                    "Renaming component {old}: the name {name} is already used in the network"
                ));
            }
        }
        let n = self.nodes[i].clone();
        if n.kind.is_vm() {
            self.ifconfig_update_port_no(&n, port_no);
            self.ifconfig.rename_root(&old, name);
            for id in self.history_row_ids_of(&old) {
                self.history.set_field(&id, NAME, Item::Str(name.into()));
            }
            if name != old {
                let _ = std::fs::rename(self.hostfs_of(&old), self.hostfs_of(name));
            }
        }
        self.set_node_name_plain(i, name)?;
        self.set_port_no_plain(i, port_no);
        if name != old {
            if let Some(l) = self.layout.as_mut() {
                l.rename(&old, name);
            }
        }
        Ok(())
    }

    /// `eval_forest_attribute` of a node.
    pub fn eval_node_attr(&mut self, i: usize, k: &str, x: &str) -> Result<(), Exn> {
        let kind = self.nodes[i].kind;
        match (k, kind) {
            ("name", _) => return self.set_node_name_plain(i, x),
            ("label", _) => return self.set_label(Some(i), None, x),
            _ => {}
        }
        match kind {
            Kind::Machine | Kind::Router => self.eval_vm_attr(i, k, x),
            Kind::Switch => {
                match k {
                    "port_no" => self.set_port_no_plain(i, int_of_string(x)?),
                    "auto_mdix" => self.nodes[i].auto_mdix = bool_of_string(x)?,
                    "show_vde_terminal" => self.nodes[i].show_vde_terminal = bool_of_string(x)?,
                    "activate_fstp" => self.nodes[i].activate_fstp = bool_of_string(x)?,
                    "rc_config_active" => {
                        let b = bool_of_string(x)?;
                        if let Some(rc) = self.nodes[i].rc.as_mut() {
                            rc.active = b;
                        }
                    }
                    "rc_config_file" => self.read_rc_file(i, None, x),
                    // v0–v2: the pair, marshalled into the attribute
                    "rc_config" => self.set_marshalled_rc(i, x),
                    _ => {}
                }
                Ok(())
            }
            Kind::Hub | Kind::WorldBridge => {
                if k == "port_no" {
                    self.set_port_no_plain(i, int_of_string(x)?);
                }
                Ok(())
            }
            Kind::Cloud => Ok(()),
            Kind::WorldGateway => {
                match k {
                    "network_address" => self.nodes[i].network_address = x.to_string(),
                    "dhcp_enabled" => self.nodes[i].dhcp_enabled = bool_of_string(x)?,
                    "port_no" => self.set_port_no_plain(i, int_of_string(x)?),
                    _ => return Err(Exn::AssertFailure("bin/world_gateway.ml", 444, 13)),
                }
                Ok(())
            }
            Kind::NatBridge => {
                match k {
                    "network_address" => {
                        let n = &self.nodes[i];
                        let derived = net::nat_ipv6_of_network_address(&n.network_address);
                        if derived.as_deref() == Some(n.ipv6_address.as_str()) {
                            let new6 = net::nat_ipv6_of_network_address(x).ok_or_else(|| {
                                Exn::InvalidArgument(format!(
                                    "Ipv4.of_string: ill-formed ipv4 address {x}"
                                ))
                            })?;
                            self.nodes[i].ipv6_address = net::nat_canonical_ipv6_address(&new6);
                        }
                        self.nodes[i].network_address = x.to_string();
                    }
                    "dhcp_enabled" => self.nodes[i].dhcp_enabled = bool_of_string(x)?,
                    "ipv6_enabled" => self.nodes[i].ipv6_enabled = bool_of_string(x)?,
                    "ipv6_address" => {
                        if net::nat_is_valid_ipv6_address(x) {
                            self.nodes[i].ipv6_address = net::nat_canonical_ipv6_address(x);
                        } else {
                            return failwith(format!(
                                "{} is not of the shape <prefix>::1/64 (e.g. fd00:192:168:101::1/64)",
                                q(x)
                            ));
                        }
                    }
                    "radvd_enabled" => self.nodes[i].radvd_enabled = bool_of_string(x)?,
                    "port_no" => self.set_port_no_plain(i, int_of_string(x)?),
                    _ => {}
                }
                Ok(())
            }
        }
    }

    /// `rc_config`/`rc_config_unix` of a v0–v2 network: `(active, script)`, marshalled.
    fn set_marshalled_rc(&mut self, i: usize, x: &str) {
        if let Some((active, script)) = marshal::rc_attribute(&ocaml::bytes_of_str(x)) {
            if let Some(rc) = self.nodes[i].rc.as_mut() {
                rc.active = active;
                rc.content = ocaml::string_of_bytes(&script);
            }
        }
    }

    fn read_rc_file(&mut self, i: usize, quagga: Option<usize>, basename: &str) {
        // a name that leads out of the project is not read (and the project is refused:
        // `unsafe_file_names`)
        let content = if plain_file_name(basename) {
            std::fs::read(self.states_dir().join(basename))
                .map(|b| ocaml::string_of_bytes(&b))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let n = &mut self.nodes[i];
        let rc = match quagga {
            Some(qi) => Some(&mut n.quagga[qi].rc),
            None => n.rc.as_mut(),
        };
        if let Some(rc) = rc {
            rc.file = basename.to_string();
            rc.content = content;
        }
    }

    fn eval_vm_attr(&mut self, i: usize, k: &str, x: &str) -> Result<(), Exn> {
        let kind = self.nodes[i].kind;
        match k {
            "memory" if kind == Kind::Machine => {
                let m = int_of_string(x)?;
                if !MEMORY.contains(&m) {
                    return self.vm_fail(i, format!("value {m} not in the memory range [8,1024]"));
                }
                self.nodes[i].memory = m;
            }
            "distrib" => {
                let memory = (kind == Kind::Machine).then_some(self.nodes[i].memory);
                let e = self.remap_absent_distrib(i, x, memory);
                self.set_epithet(i, &e)?;
            }
            "variant" if x == "aucune" || x.is_empty() => self.nodes[i].variant = None,
            "variant" => {
                let v = self.remap_absent_variant(i, x);
                self.set_variant(i, v)?;
            }
            "kernel" => {
                let k2 = self.remap_obsolete_kernel(i, x);
                self.set_kernel(i, &k2)?;
            }
            "terminal" => {
                if !TERMINAL_CHOICES.contains(&x) {
                    return self.vm_fail(i, format!("invalid terminal choice \"{x}\""));
                }
                self.nodes[i].terminal = x.to_string();
            }
            "port_no" | "eth" if kind == Kind::Machine || k == "port_no" => {
                self.set_port_no_plain(i, int_of_string(x)?)
            }
            "console_no" if kind == Kind::Machine => {
                let c = int_of_string(x)?;
                if !(1..=8).contains(&c) {
                    return self
                        .vm_fail(i, format!("value {c} not in the console no. range [1,8]"));
                }
                self.nodes[i].console_no = c;
            }
            "rc_config_active" if kind == Kind::Machine => {
                let b = bool_of_string(x)?;
                if let Some(rc) = self.nodes[i].rc.as_mut() {
                    rc.active = b;
                }
            }
            "rc_config_unix_active" if kind == Kind::Router => {
                let b = bool_of_string(x)?;
                if let Some(rc) = self.nodes[i].rc.as_mut() {
                    rc.active = b;
                }
            }
            "rc_config_file" if kind == Kind::Machine => self.read_rc_file(i, None, x),
            // v0–v2: the pairs and lists, marshalled into the attributes (the oracle's
            // `Marshal.from_string x 0`)
            "rc_config" if kind == Kind::Machine => self.set_marshalled_rc(i, x),
            "rc_config_unix" if kind == Kind::Router => self.set_marshalled_rc(i, x),
            "rc_config_quagga" if kind == Kind::Router => {
                if let Some(l) = marshal::quagga_rc_attribute(&ocaml::bytes_of_str(x)) {
                    for (acronym, active, conf) in l {
                        let a = ocaml::string_of_bytes(&acronym);
                        if let Some(q) = self.nodes[i].quagga.iter_mut().find(|q| q.acronym == a) {
                            q.rc.active = active;
                            q.rc.content = ocaml::string_of_bytes(&conf);
                        }
                    }
                }
            }
            "quagga_selected_srvs" | "show_quagga_terminal" if kind == Kind::Router => {
                if let Some(l) = marshal::acronyms_attribute(&ocaml::bytes_of_str(x)) {
                    let names: Vec<String> = l.iter().map(|a| ocaml::string_of_bytes(a)).collect();
                    for q in self.nodes[i].quagga.iter_mut() {
                        let on = names.iter().any(|n| n == q.acronym);
                        if k == "quagga_selected_srvs" {
                            q.selected = on;
                        } else {
                            q.terminal = on;
                        }
                    }
                }
            }
            "rc_config_unix_file" if kind == Kind::Router => self.read_rc_file(i, None, x),
            "show_unix_terminal" if kind == Kind::Router => {
                self.nodes[i].show_unix_terminal = bool_of_string(x)?
            }
            _ if kind == Kind::Router => {
                if let Some((acronym, suffix)) = parse_quagga_key(k) {
                    let qi = self.nodes[i]
                        .quagga
                        .iter()
                        .position(|qg| qg.acronym == acronym)
                        .unwrap_or(0);
                    match suffix {
                        "selected" => self.nodes[i].quagga[qi].selected = bool_of_string(x)?,
                        "terminal" => self.nodes[i].quagga[qi].terminal = bool_of_string(x)?,
                        "active" => self.nodes[i].quagga[qi].rc.active = bool_of_string(x)?,
                        "file" => self.read_rc_file(i, Some(qi), x),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn set_epithet(&mut self, i: usize, x: &str) -> Result<(), Exn> {
        let kind = self.nodes[i].kind;
        if !self.installations(kind).exists(x) {
            return self.vm_fail(i, format!("unknown filesystem {x}"));
        }
        let changed = self.nodes[i].epithet != x;
        self.nodes[i].epithet = x.to_string();
        let name = self.nodes[i].name.clone();
        if changed && self.without_cow_states(&name) {
            let prefixed = format!("{}{x}", self.installations(kind).prefix);
            self.redirect_history(&name, &prefixed);
        }
        Ok(())
    }

    fn set_variant(&mut self, i: usize, v: Option<String>) -> Result<(), Exn> {
        if let Some(x) = &v {
            let n = &self.nodes[i];
            if !self
                .installations(n.kind)
                .variants_of(&n.epithet)
                .contains(x)
            {
                return self.vm_fail(i, format!("the variant \"{x}\" is not available"));
            }
        }
        self.nodes[i].variant = v;
        Ok(())
    }

    fn set_kernel(&mut self, i: usize, k: &str) -> Result<(), Exn> {
        if !self.installations(self.nodes[i].kind).kernel_exists(k) {
            return self.vm_fail(i, format!("unknown kernel \"{k}\""));
        }
        self.nodes[i].kernel = k.to_string();
        Ok(())
    }

    /// `eval_forest_attribute` of a cable.
    pub fn eval_cable_attr(&mut self, c: usize, k: &str, x: &str) -> Result<(), Exn> {
        match k {
            "name" => {
                if !ocaml::identifierp(x, false) {
                    return failwith(format!(
                        "Setting component {}: invalid name",
                        self.cables[c].ctor_name
                    ));
                }
                let old = self.cables[c].name.clone();
                self.defects.rename_root(&old, x);
                self.cables[c].name = x.to_string();
                Ok(())
            }
            "label" => self.set_label(None, Some(c), x),
            "crossover" | "leftnodename" | "leftreceptname" | "rightnodename"
            | "rightreceptname" => Ok(()),
            _ => failwith(format!(
                "cable#eval_forest_attribute: unknown attribute `{k}'"
            )),
        }
    }

    // ---- the control channel's adjustments --------------------------------------------

    pub fn adjust_kernel_after_distrib_change(
        &mut self,
        i: usize,
    ) -> Vec<(String, String, String)> {
        let n = &self.nodes[i];
        if !n.kind.is_vm() {
            return vec![];
        }
        let ks = self.installations(n.kind).supported_kernels_of(&n.epithet);
        if ks.is_empty() || ks.contains(&n.kernel) {
            return vec![];
        }
        let old = n.kernel.clone();
        if self.set_kernel(i, &ks[0]).is_err() {
            return vec![];
        }
        vec![("kernel".into(), old, self.nodes[i].kernel.clone())]
    }

    /// The memory that the image of a machine suggests: it may be more than a machine can have.
    fn memory_suggested(&self, i: usize) -> Option<i64> {
        let n = &self.nodes[i];
        let image = (n.kind == Kind::Machine).then(|| self.installations(n.kind))?;
        let suggested = image.memory_suggested_of(&n.epithet)?;
        Some(suggested.clamp(*MEMORY.start(), *MEMORY.end()))
    }

    pub fn adjust_memory_to_distrib(&mut self, i: usize) -> Vec<(String, String, String)> {
        match self.memory_suggested(i) {
            Some(s) if s != self.nodes[i].memory => {
                let old = self.nodes[i].memory.to_string();
                let _ = self.eval_vm_attr(i, "memory", &s.to_string());
                vec![("memory".into(), old, self.nodes[i].memory.to_string())]
            }
            _ => vec![],
        }
    }

    /// The same, for a machine that has less.
    pub fn raise_memory_to_distrib(&mut self, i: usize) -> Vec<(String, String, String)> {
        match self.memory_suggested(i) {
            Some(s) if s > self.nodes[i].memory => self.adjust_memory_to_distrib(i),
            _ => vec![],
        }
    }

    // ---- rc files ---------------------------------------------------------------------

    /// (basename, content) of every startup configuration of a component.
    pub fn rc_contents(n: &Node) -> Vec<(String, String)> {
        let mut out = vec![];
        if let Some(rc) = &n.rc {
            out.push((rc.file.clone(), rc.content.clone()));
        }
        for qg in &n.quagga {
            out.push((qg.rc.file.clone(), qg.rc.content.clone()));
        }
        out
    }

    /// The file names the project gives (startup scripts, disk states, documents) that are not
    /// plain names of files of its own folder: a project naming `/home/…/x` or `../x` would make
    /// opening, saving or deleting a component read, write or delete that file.
    pub fn unsafe_file_names(&self) -> Vec<String> {
        let mut names: Vec<String> = vec![];
        for n in &self.nodes {
            if let Some(rc) = &n.rc {
                names.push(rc.file.clone());
            }
            names.extend(n.quagga.iter().map(|q| q.rc.file.clone()));
        }
        names.extend(self.history_file_names());
        let documents = self.documents.all_rows();
        names.extend(documents.iter().map(|r| r.str("FileName")));
        names.retain(|f| !f.is_empty() && !plain_file_name(f));
        names.sort();
        names.dedup();
        names
    }

    /// The files of the startup configurations of all the components: name, content.
    pub fn rc_files(&self) -> impl Iterator<Item = (&str, &str)> {
        let nodes = self.nodes.iter();
        nodes
            .flat_map(|n| n.rc.iter().chain(n.quagga.iter().map(|q| &q.rc)))
            .filter(|rc| !rc.file.is_empty())
            .map(|rc| (rc.file.as_str(), rc.content.as_str()))
    }

    /// Remove the `rc_config.*` files that no component has any more.
    pub fn remove_rc_files_of_nobody(&self) {
        let alive: HashSet<&str> = self.rc_files().map(|(file, _)| file).collect();
        for e in std::fs::read_dir(self.states_dir()).into_iter().flatten() {
            let Ok(e) = e else { continue };
            let file = e.file_name().to_string_lossy().into_owned();
            if file.starts_with("rc_config.") && !alive.contains(file.as_str()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    // ---- loading ----------------------------------------------------------------------

    /// `eval_forest_child` of the network: rebuild one component from its tree. A component
    /// whose attributes are refused stays in the network as far as it was built (the oracle's
    /// `try_to_add_*` procedures catch the exception after the constructor ran).
    pub fn import_child(&mut self, tree: &Tree) {
        self.incomplete |= !self.import_whole(tree);
    }

    /// `false`: the component is not here, or not as the tree has it.
    fn import_whole(&mut self, tree: &Tree) -> bool {
        let tag = s_of(&tree.tag);
        let attrs: Vec<(String, String)> =
            tree.attrs.iter().map(|(k, v)| (s_of(k), s_of(v))).collect();
        let get = |k: &str| {
            attrs
                .iter()
                .rev()
                .find(|(a, _)| a == k)
                .map(|(_, v)| v.clone())
        };
        if tag == "cable" {
            let (Some(name), Some(ln), Some(lr), Some(rn), Some(rr)) = (
                get("name"),
                get("leftnodename"),
                get("leftreceptname"),
                get("rightnodename"),
                get("rightreceptname"),
            ) else {
                return false;
            };
            let crossover = match get("kind") {
                Some(k) => k == "crossover",
                None => match get("crossover").map(|x| bool_of_string(&x)) {
                    Some(Ok(b)) => b,
                    _ => return false,
                },
            };
            let Ok(c) = self.new_cable(&name, crossover, (&ln, &lr), (&rn, &rr)) else {
                return false;
            };
            return attrs
                .iter()
                .all(|(k, v)| self.eval_cable_attr(c, k, v).is_ok());
        }
        let Some(kind) = Kind::of_name(&tag) else {
            return false;
        };
        let Some(name) = get("name") else {
            return false;
        };
        let port_no = match kind {
            Kind::Machine => match get("port_no").or_else(|| get("eth")) {
                Some(p) => match int_of_string(&p) {
                    Ok(p) => Some(p),
                    Err(_) => return false,
                },
                None => return false,
            },
            Kind::Cloud => None,
            _ => match get("port_no") {
                Some(p) => match int_of_string(&p) {
                    Ok(p) => Some(p),
                    Err(_) => return false,
                },
                None => None,
            },
        };
        let Ok(i) = self.new_node(kind, &name, port_no) else {
            // (the original loses it without a word)
            if kind.is_vm() && self.installations(kind).default_filesystem.is_none() {
                self.add_import_warning(
                    Severity::Warning,
                    format!("{tag} \"{name}\": no image is installed \u{2014} component dropped"),
                    format!("This computer has no image for a {tag}. Install the guest images (`marionnet images fetch`) and open the project again. Do not save it before, or the component will be lost permanently."),
                );
            }
            return false;
        };
        for (k, v) in &attrs {
            if self.eval_node_attr(i, k, v).is_err() {
                return false;
            }
        }
        // a LAN bridge saved before its integrated switch had one port, "eth0": its rows in
        // the defects are renamed the new way, port1... (lan_bridge.ml; its cables are
        // caught where a port name becomes an index)
        if kind == Kind::WorldBridge && get("port_no").is_none() {
            if let Some(root) = self.defects.root_mut(&name) {
                for (n, port) in root.children.iter_mut().enumerate() {
                    port.set(NAME, Item::Str(format!("port{}", n + 1)));
                }
            }
        }
        true
    }

    // ---- dotoptions -------------------------------------------------------------------

    pub fn dot_tree(&self) -> Vec<Tree> {
        let d = &self.dot;
        let reversed: Vec<&str> = self
            .cables
            .iter()
            .filter(|c| c.reversed)
            .map(|c| c.name.as_str())
            .collect();
        let a: Vec<(&str, String)> = vec![
            ("iconsize", d.iconsize.clone()),
            (
                "shuffler_indexes",
                d.shuffler
                    .iter()
                    .map(|x| x.to_string())
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            ("rankdir", d.rankdir.clone()),
            ("curved_lines", string_of_bool(d.curved_lines)),
            ("nodesep", string_of_float(d.nodesep)),
            ("labeldistance", string_of_float(d.labeldistance)),
            ("extrasize", string_of_float(d.extrasize)),
            (
                "gui_callbacks_disable",
                string_of_bool(d.gui_callbacks_disable),
            ),
            ("inverted_cable_names", reversed.join(" ")),
        ];
        vec![Tree {
            tag: Text::from("dotoptions"),
            attrs: a.iter().map(|(k, v)| (t(k), t(v))).collect(),
            children: vec![],
        }]
    }

    /// Load the drawing options; any error resets them to their defaults.
    pub fn load_dot(&mut self, forest: &[Tree]) {
        let saved_rev: Vec<bool> = self.cables.iter().map(|c| c.reversed).collect();
        let r: Result<(), Exn> = (|| {
            let Some(tr) = forest.first() else {
                return Err(Exn::AssertFailure("bin/sketch.ml", 275, 11));
            };
            if s_of(&tr.tag) != "dotoptions" {
                return Err(Exn::AssertFailure("bin/sketch.ml", 275, 11));
            }
            for (k, v) in &tr.attrs {
                let (k, x) = (s_of(k), s_of(v));
                let d = &mut self.dot;
                match k.as_str() {
                    "iconsize" => d.iconsize = x,
                    "shuffler_indexes" => {
                        d.shuffler = x.split(' ').filter_map(ocaml::int_of_string_opt).collect()
                    }
                    "rankdir" => d.rankdir = x,
                    "curved_lines" => d.curved_lines = bool_of_string(&x)?,
                    "nodesep" => d.nodesep = ocaml::float_of_string(&x)?,
                    "labeldistance" => d.labeldistance = ocaml::float_of_string(&x)?,
                    "extrasize" => d.extrasize = ocaml::float_of_string(&x)?,
                    "gui_callbacks_disable" => d.gui_callbacks_disable = bool_of_string(&x)?,
                    "inverted_cable_names" => {
                        let names: Vec<&str> = x.split(' ').filter(|s| !s.is_empty()).collect();
                        for c in self.cables.iter_mut() {
                            c.reversed = names.contains(&c.name.as_str());
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        })();
        if r.is_err() {
            self.dot = DotOptions::default();
            for (c, b) in self.cables.iter_mut().zip(saved_rev) {
                c.reversed = b;
            }
        }
    }
}

fn non_defective_defaults() -> Vec<(&'static str, Item)> {
    [
        "Loss %",
        "Duplication %",
        "Flipped bits %",
        "Minimum delay (ms)",
        "Maximum delay (ms)",
    ]
    .iter()
    .map(|h| (*h, Item::Str("0".into())))
    .collect()
}

fn router_completions(kind: Kind) -> Vec<(&'static str, Vec<(&'static str, Item)>)> {
    if kind != Kind::Router {
        return vec![];
    }
    // `Initialization.router_port0_default_ipv4_config` and its IPv6 sister
    let setting = |version: u8| {
        let name = format!("MARIONNET_ROUTER_PORT0_DEFAULT_IPV{version}_CONFIG");
        crate::config::variable(&name)
    };
    let ipv4 = setting(4)
        .and_then(|v| net::ipv4_canonical_config(&v))
        .unwrap_or_else(|| "192.168.1.254/24".into());
    let ipv6 = setting(6)
        .and_then(|v| net::ipv6_canonical_config(&v))
        .unwrap_or_default();
    let port0 = vec![
        ("IPv4 address", Item::Str(ipv4)),
        ("IPv6 address", Item::Str(ipv6)),
    ];
    vec![("port0", port0)]
}

fn parse_quagga_key(k: &str) -> Option<(&'static str, &'static str)> {
    let rest = k.strip_prefix("quagga_")?;
    for a in QUAGGA {
        if let Some(s) = rest.strip_prefix(a).and_then(|s| s.strip_prefix('_')) {
            for suffix in ["selected", "terminal", "active", "file"] {
                if s == suffix {
                    return Some((a, suffix));
                }
            }
        }
    }
    None
}

fn ocaml_quote_plain(v: &str) -> String {
    format!("\"{v}\"")
}

/// `Initialization.host_kernel_breaks_old_uml_stubs`: the host kernel is recent enough to
/// break the stubs of the 2.6/3.x UML kernels.
pub fn host_kernel_breaks_old_uml_stubs() -> bool {
    let rel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let mut it = rel.trim().split(|c: char| !c.is_ascii_digit());
    let major: i64 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor: i64 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (major, minor) >= (5, 15)
}

/// The longest folder in which a project can be unpacked, in bytes: the address of a Unix socket
/// has 107, and to it are added `marionnet-123456789.dir/`, `hublet-12-socket-123456789` (cut
/// when that is not enough: `sim::reserve_socket_name`) and what VDE adds, as `/012.345`.
const LONGEST_TEMPORARY_DIRECTORY: usize = 48;

/// The first character of this path that the programs of the networks do not take in it. The path
/// of a file ends, for a kernel, where there is a space (and one is the second byte of an `à`), a
/// comma or a double quote; for VDE the others mean something else.
pub fn not_for_the_networks(path: &Path) -> Option<char> {
    let refused = |b: u8| b.is_ascii_control() || b == 0xa0 || b" ,:\"'\\[".contains(&b);
    let of_it = |c: &char| c.encode_utf8(&mut [0; 4]).bytes().any(refused);
    match path.to_str() {
        Some(path) => path.chars().find(of_it),
        None => Some(char::REPLACEMENT_CHARACTER),
    }
}

/// Why a project cannot be unpacked in this folder, when it cannot.
pub fn why_not_temporary(dir: &Path) -> Option<String> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = dir.as_os_str().as_bytes();
    let writable = || {
        let c = std::ffi::CString::new(bytes).unwrap_or_default();
        unsafe { libc::access(c.as_ptr(), libc::R_OK | libc::W_OK | libc::X_OK) == 0 }
    };
    if !dir.is_dir() {
        Some("there is no such folder".into())
    } else if !dir.is_absolute() {
        Some("its path does not begin with /".into())
    } else if !writable() {
        Some("it is not writable".into())
    } else if let Some(c) = not_for_the_networks(dir) {
        let what = match c {
            ' ' => "a space".into(),
            char::REPLACEMENT_CHARACTER => "something other than text".into(),
            c if c.is_control() => "a control character".into(),
            c => format!("\"{c}\""),
        };
        Some(format!(
            "there is {what} in its path, which the virtual networks do not take"
        ))
    } else if bytes.len() > LONGEST_TEMPORARY_DIRECTORY {
        Some(format!(
            "its path has {} characters, and the sockets of the virtual networks leave room for \
             {LONGEST_TEMPORARY_DIRECTORY}",
            bytes.len()
        ))
    } else {
        let refused = holds_a_socket(dir).err()?;
        Some(format!(
            "the sockets of the virtual networks cannot be made there ({refused})"
        ))
    }
}

/// A USB stick (FAT, exFAT) holds none, nor do some folders shared with another computer.
fn holds_a_socket(dir: &Path) -> std::io::Result<()> {
    static TRIED: AtomicU64 = AtomicU64::new(0);
    let n = TRIED.fetch_add(1, Ordering::Relaxed);
    let socket = dir.join(format!(".marionnet-{}-{n}", std::process::id()));
    match std::os::unix::net::UnixDatagram::bind(&socket) {
        // (that of another Marionnet, in a container with the same folder)
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => Ok(()),
        made => {
            let _ = std::fs::remove_file(&socket);
            made.map(drop)
        }
    }
}

/// Where a project may be unpacked, in order: the folder of the preferences, those of the
/// environment, then `/tmp` and `/var/tmp`, as the oracle. Each once, however many name it.
pub fn temporary_directories() -> Vec<PathBuf> {
    let of_environment = |v| std::env::var_os(v).filter(|d| !d.is_empty());
    let chosen = crate::config::temporary_directory_override();
    let mut dirs: Vec<PathBuf> = chosen.into_iter().collect();
    dirs.extend(crate::config::variable("MARIONNET_TMPDIR").map(PathBuf::from));
    dirs.extend(of_environment("TMPDIR").map(PathBuf::from));
    dirs.extend(["/tmp", "/var/tmp"].map(PathBuf::from));
    let mut seen = HashSet::new();
    dirs.retain(|d| seen.insert(d.clone()));
    dirs
}

/// Where the next project's working directory is created: the first of those folders that will
/// do.
pub fn temporary_directory() -> PathBuf {
    let usable = |d: &PathBuf| why_not_temporary(d).is_none();
    let found = temporary_directories().into_iter().find(usable);
    found.unwrap_or_else(|| PathBuf::from("/tmp"))
}

/// A plain name of a file in a directory: not empty, no `/`, not `.` or `..`, no control
/// character.
pub fn plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.chars().any(char::is_control)
}

#[cfg(test)]
mod temporary_folders {
    use super::why_not_temporary;
    use std::path::Path;

    #[test]
    fn a_project_is_unpacked_where_there_can_be_sockets() {
        let d = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
        assert_eq!(why_not_temporary(d.path()), None);
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
        // everybody can write in this one, which most computers have, but queues of messages only
        let queues = Path::new("/dev/mqueue");
        if queues.is_dir() {
            let why = why_not_temporary(queues).unwrap_or_default();
            assert!(why.contains("sockets"), "{why}");
        }
    }

    #[test]
    fn nor_where_a_name_stops_a_kernel_or_a_switch() {
        let d = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
        let why = |name: &str| {
            let folder = d.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            why_not_temporary(&folder)
        };
        for (name, what) in [
            ("New folder", "a space"),
            ("Universit\u{e0}", "\"\u{e0}\""),
            ("a\u{a0}b", "\"\u{a0}\""),
            ("a\tb", "a control character"),
            ("a,b", "\",\""),
            ("a:b", "\":\""),
            ("a\"b", "\"\"\""),
            ("a'b", "\"'\""),
            ("a\\b", "\"\\\""),
            ("a[b]", "\"[\""),
        ] {
            let said = why(name).unwrap_or_default();
            let expected = format!("there is {what} in its path, ");
            assert!(said.starts_with(&expected), "{name:?}: {said:?}");
        }
        // (each of these was tried with a network that runs)
        for name in [
            "perch\u{e9}",
            "a$b`c",
            "a&b;c",
            "(1)",
            "a]b{c}",
            "<>|?*!#%=~@+^-_",
            "\u{20ac}",
        ] {
            assert_eq!(why(name), None, "{name:?}");
        }
    }
}

#[cfg(test)]
mod plain_names {
    use super::plain_file_name;

    #[test]
    fn only_plain_names_of_files_are_plain() {
        for ok in ["rc_config.266080001", "machine-m1.cow", "a b", "x..y"] {
            assert!(plain_file_name(ok), "{ok}");
        }
        for bad in [
            "",
            ".",
            "..",
            "../x",
            "/etc/passwd",
            "a/b",
            "x\ny",
            "x';touch PWNED;'/",
        ] {
            assert!(!plain_file_name(bad), "{bad:?}");
        }
    }
}

#[cfg(test)]
mod saved_disks {
    use crate::inventory::{Filesystem, Inventory};
    use crate::model::Kind;
    use crate::project::State;
    use std::sync::Arc;

    /// Which disks make a component start from a clean one, on a computer where its machines
    /// are containers and on one where they are User-Mode Linux guests.
    #[test]
    fn an_empty_disk_says_nothing_of_the_others() {
        let mut inv = Inventory::default();
        inv.machine.kernels = vec!["6.12.95".into()];
        inv.machine.default_filesystem = Some("trixie-1".into());
        inv.machine.filesystems = vec![Filesystem {
            epithet: "trixie-1".into(),
            supported_kernels: vec!["6.12.95".into()],
            ..Default::default()
        }];
        let d = tempfile::tempdir().unwrap();
        let mut tar = vec![b'x'; 512];
        tar[257..262].copy_from_slice(b"ustar");
        let (uml, tar, empty): (&[u8], &[u8], &[u8]) = (b"OOOM and so on", &tar, b"");
        for (i, (disks, on_containers, on_uml)) in [
            (vec![], false, false),
            (vec![uml], true, false),
            (vec![tar], false, true),
            (vec![empty], false, true),
            (vec![uml, empty], true, false),
            (vec![empty, tar], false, true),
        ]
        .into_iter()
        .enumerate()
        {
            let mut st = State::new(Arc::new(inv.clone()));
            st.new_project(&d.path().join(format!("{i}.mar"))).unwrap();
            st.net.new_node(Kind::Machine, "m1", None).unwrap();
            for content in &disks {
                let cow = st.net.history_add_state("m1").unwrap();
                std::fs::write(st.net.states_dir().join(cow), content).unwrap();
            }
            let other = |container| st.net.has_disks_of_the_other_kind("m1", container);
            assert_eq!((other(true), other(false)), (on_containers, on_uml), "{i}");
            st.close();
        }
    }
}
