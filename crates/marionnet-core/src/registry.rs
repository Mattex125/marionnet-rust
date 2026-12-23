// The declarative registry of the component kinds.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! What a front-end needs to know of a kind of component, in one place: its ports, its
//! polarity, the fields it has (the attributes `set`/`get` read and write, with their types and
//! bounds), and what it can do. A front-end builds its palette, its inspector and its wiring
//! rules from these descriptors, and a new kind of component (a Layer-3 switch, a firewall…)
//! is added by registering its descriptor and its simulation, without rewriting the GUI.
//!
//! The descriptors are built from the model's own metadata ([`Kind::port_bounds`],
//! [`Kind::port_prefix`], [`Kind::user_port_offset`], the polarity rule of
//! [`Network::polarity`]): they cannot disagree with what the control channel accepts. The
//! labels are those of the oracle's dialogs (`Dialog_add_or_update` of each component file).
//!
//! [`Network::polarity`]: crate::model::Network::polarity

use crate::inventory::TERMINAL_CHOICES;
use crate::model::{Kind, Polarity, QUAGGA};
use std::sync::OnceLock;

/// Where a kind appears in a palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    EndDevices,
    NetworkDevices,
    WanAndInternet,
}

/// The ports of a kind: user names are `prefix` + (index + `user_offset`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortSpec {
    pub prefix: &'static str,
    pub user_offset: i64,
    pub min: i64,
    pub max: i64,
    pub default: i64,
}

impl PortSpec {
    /// The user name of the port of index `i` (`eth0`, `port1`…).
    pub fn name(&self, i: i64) -> String {
        format!("{}{}", self.prefix, i + self.user_offset)
    }
}

/// How the polarity of a node is decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolaritySpec {
    Fixed(Polarity),
    /// `MdiX`, or `Auto` when the boolean field is true (a switch's `auto_mdix`).
    AutoWhen(&'static str),
}

/// Where the values of a choice come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceSource {
    /// The installed filesystems of the kind (machines or routers).
    Distributions,
    /// The kernels the chosen distribution supports.
    Kernels,
    /// The variants of the chosen distribution (empty = none).
    Variants,
    Static(&'static [&'static str]),
}

/// The type of a field, as an editor needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    Text,
    Int {
        min: i64,
        max: i64,
        /// What one click adds or takes away; the values in between can be written.
        step: i64,
    },
    Bool,
    Choice(ChoiceSource),
    /// `a.b.c.d/n`.
    Ipv4Cidr,
    /// `a.b.c.0` (a /24 network).
    Ipv4Network,
    /// `prefix::1/64`.
    Ipv6Cidr,
    /// A startup script, written with `rc-set` (not `set`).
    Script,
}

/// One field of a kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSpec {
    /// The attribute `set`/`get` use (`rc-set --field=` for a script).
    pub key: String,
    pub label: String,
    pub help: String,
    pub ty: FieldType,
    /// A page or section of an inspector.
    pub group: &'static str,
    /// Changing it rebuilds the component (`name`, `port_no`).
    pub structural: bool,
}

/// What a kind can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Caps {
    pub startable: bool,
    pub suspendable: bool,
    /// A guest system: console, `exec`, `report`, journals, history (snapshots).
    pub guest: bool,
    pub rc_config: bool,
    /// Quagga services (routers).
    pub routing_services: bool,
    /// The oracle shows an LED grid for it (its cables report traffic).
    pub ledgrid: bool,
    /// Starting it goes through a privileged gate (bridges).
    pub privileged: bool,
}

/// A kind of node.
#[derive(Debug, Clone, PartialEq)]
pub struct Descriptor {
    pub kind: Kind,
    /// The kind's name in the project file and on the control channel.
    pub key: &'static str,
    /// What a palette shows.
    pub title: &'static str,
    pub category: Category,
    /// The prefix of the names the oracle suggests (`m1`, `S1`…), lower-cased by the GUI as it likes.
    pub name_prefix: &'static str,
    pub ports: PortSpec,
    pub polarity: PolaritySpec,
    pub fields: Vec<FieldSpec>,
    pub caps: Caps,
}

impl Descriptor {
    pub fn field(&self, key: &str) -> Option<&FieldSpec> {
        self.fields.iter().find(|f| f.key == key)
    }
}

fn f(key: &str, label: &str, help: &str, ty: FieldType, group: &'static str) -> FieldSpec {
    FieldSpec {
        key: key.into(),
        label: label.into(),
        help: help.into(),
        ty,
        group,
        structural: false,
    }
}

fn structural(mut s: FieldSpec) -> FieldSpec {
    s.structural = true;
    s
}

fn common(kind: Kind, what: &str) -> Vec<FieldSpec> {
    let (min, max, _) = kind.port_bounds();
    // The original draws the lights of its ports in two rows, over 8 of them: one with 9, or 11,
    // 13, 15, is in the project that it opens, and does not start.
    let step = if crate::life::has_ledgrid(kind) { 2 } else { 1 };
    let mut v = vec![
        structural(f(
            "name",
            "Name",
            &format!("{what} name. This name must be unique in the virtual network."),
            FieldType::Text,
            "General",
        )),
        f(
            "label",
            "Label",
            "A free text shown under the name.",
            FieldType::Text,
            "General",
        ),
    ];
    if min != max {
        v.push(structural(f(
            "port_no",
            if kind == Kind::Machine {
                "Ethernet cards"
            } else {
                "Ports"
            },
            "The number of ports.",
            FieldType::Int { min, max, step },
            "General",
        )));
    }
    v
}

fn vm_fields(router: bool) -> Vec<FieldSpec> {
    let mut v = vec![
        f(
            "distrib",
            "Distribution",
            "GNU/Linux distribution installed on the system.",
            FieldType::Choice(ChoiceSource::Distributions),
            "System",
        ),
        f(
            "variant",
            "Variant",
            "Initial hard disk state: the system starts by default with this variant of the chosen distribution.",
            FieldType::Choice(ChoiceSource::Variants),
            "System",
        ),
        f(
            "kernel",
            "Kernel",
            "Linux kernel version used for this system.",
            FieldType::Choice(ChoiceSource::Kernels),
            "System",
        ),
        f(
            "terminal",
            "Terminal",
            "Type of terminal to use to control the system: X HOST (graphical applications on the host X server) or X NEST (an independent graphic server).",
            FieldType::Choice(ChoiceSource::Static(&TERMINAL_CHOICES)),
            "System",
        ),
    ];
    if router {
        v.push(f(
            "show_unix_terminal",
            "Show Unix terminal",
            "Do you want access the router also by a Unix terminal?",
            FieldType::Bool,
            "System",
        ));
        v.push(f(
            "rc_config_unix",
            "Startup configuration",
            "A script run by the router at the end of its boot.",
            FieldType::Script,
            "Startup",
        ));
        for q in QUAGGA {
            let up = q.to_uppercase();
            v.push(f(
                &format!("quagga_{q}_selected"),
                &format!("{up} service"),
                &format!("Run the Quagga {up} daemon."),
                FieldType::Bool,
                "Routing",
            ));
            v.push(f(
                &format!("quagga_{q}_terminal"),
                &format!("{up} terminal"),
                &format!("Open a Quagga terminal (CISCO-IOS-like commands) on {up}."),
                FieldType::Bool,
                "Routing",
            ));
            v.push(f(
                &format!("quagga_{q}"),
                &format!("{up} configuration"),
                &format!("The configuration file of the {up} daemon."),
                FieldType::Script,
                "Routing",
            ));
        }
    } else {
        v.insert(
            0,
            f(
                "memory",
                "Memory (MiB)",
                "Amount of RAM to be reserved for this machine.",
                FieldType::Int {
                    min: 8,
                    max: 1024,
                    step: 8,
                },
                "System",
            ),
        );
        v.push(f(
            "console_no",
            "Consoles",
            "Number of consoles (tty0, tty1 ...) of the virtual machine.",
            FieldType::Int {
                min: 1,
                max: 8,
                step: 1,
            },
            "System",
        ));
        v.push(f(
            "rc_config",
            "Startup configuration",
            "A script run by the machine at the end of its boot.",
            FieldType::Script,
            "Startup",
        ));
    }
    v
}

fn ports_of(kind: Kind) -> PortSpec {
    let (min, max, default) = kind.port_bounds();
    PortSpec {
        prefix: kind.port_prefix(),
        user_offset: kind.user_port_offset(),
        min,
        max,
        default,
    }
}

fn descriptor(kind: Kind) -> Descriptor {
    let caps = |guest: bool, ledgrid: bool, privileged: bool| Caps {
        startable: true,
        suspendable: true,
        guest,
        rc_config: matches!(kind, Kind::Machine | Kind::Router | Kind::Switch),
        routing_services: kind == Kind::Router,
        ledgrid,
        privileged,
    };
    let (title, category, prefix, polarity, extra, caps): (_, _, _, _, Vec<FieldSpec>, _) =
        match kind {
            Kind::Machine => (
                "Machine",
                Category::EndDevices,
                "m",
                PolaritySpec::Fixed(Polarity::Mdi),
                vm_fields(false),
                caps(true, false, false),
            ),
            Kind::Router => (
                "Router",
                Category::NetworkDevices,
                "R",
                PolaritySpec::Fixed(Polarity::Mdi),
                vm_fields(true),
                caps(true, true, false),
            ),
            Kind::Switch => (
                "Switch",
                Category::NetworkDevices,
                "S",
                PolaritySpec::AutoWhen("auto_mdix"),
                vec![
                    f("activate_fstp", "Activate FSTP", "Check to activate the FSTP (Fast Spanning Tree Protocol).", FieldType::Bool, "General"),
                    f("auto_mdix", "Auto-MDI/X", "Check to let the switch accept, on all its ports, any kind of cable, straight or crossover.", FieldType::Bool, "General"),
                    f("show_vde_terminal", "Show VDE terminal", "Check to access the switch through a terminal.", FieldType::Bool, "General"),
                    f("rc_config", "Startup configuration", "VDE commands run when the switch starts.", FieldType::Script, "Startup"),
                ],
                caps(false, true, false),
            ),
            Kind::Hub => (
                "Hub",
                Category::NetworkDevices,
                "H",
                PolaritySpec::Fixed(Polarity::MdiX),
                vec![],
                caps(false, true, false),
            ),
            Kind::Cloud => (
                "Cloud",
                Category::WanAndInternet,
                "N",
                PolaritySpec::Fixed(Polarity::Auto),
                vec![],
                caps(false, false, false),
            ),
            Kind::WorldGateway => (
                "World gateway",
                Category::WanAndInternet,
                "G",
                PolaritySpec::Fixed(Polarity::Auto),
                vec![
                    f("network_address", "IPv4 network", "The network of the integrated switch (the gateway is its .254).", FieldType::Ipv4Network, "Network"),
                    f("dhcp_enabled", "DHCP service", "Should the gateway provide a DHCP service?", FieldType::Bool, "Network"),
                ],
                caps(false, true, false),
            ),
            Kind::WorldBridge => (
                "LAN bridge",
                Category::WanAndInternet,
                "B",
                PolaritySpec::Fixed(Polarity::Auto),
                vec![],
                caps(false, false, true),
            ),
            Kind::NatBridge => (
                "NAT bridge",
                Category::WanAndInternet,
                "N",
                PolaritySpec::Fixed(Polarity::Auto),
                vec![
                    f("network_address", "IPv4 network", "The private /24 of the bridge, whose first address is the default gateway of the virtual machines connected to it.", FieldType::Ipv4Network, "Network"),
                    f("dhcp_enabled", "DHCP service", "Should the bridge provide a DHCP service to the virtual machines connected to it?", FieldType::Bool, "Network"),
                    f("ipv6_enabled", "IPv6", "Should the virtual machines connected to the bridge also get an IPv6 network?", FieldType::Bool, "Network"),
                    f("ipv6_address", "IPv6 address", "The address of the bridge, the first of its /64 (prefix::1/64).", FieldType::Ipv6Cidr, "Network"),
                    f("radvd_enabled", "RADVD service", "Should the bridge announce its IPv6 network (Router Advertisements)?", FieldType::Bool, "Network"),
                ],
                caps(false, false, true),
            ),
        };
    let mut fields = common(kind, title);
    fields.extend(extra);
    Descriptor {
        kind,
        key: kind.name(),
        title,
        category,
        name_prefix: prefix,
        ports: ports_of(kind),
        polarity,
        fields,
        caps,
    }
}

const ALL_KINDS: [Kind; 8] = [
    Kind::Machine,
    Kind::Router,
    Kind::Switch,
    Kind::Hub,
    Kind::Cloud,
    Kind::WorldGateway,
    Kind::NatBridge,
    Kind::WorldBridge,
];

/// Every kind of node, in palette order.
pub fn all() -> &'static [Descriptor] {
    static R: OnceLock<Vec<Descriptor>> = OnceLock::new();
    R.get_or_init(|| ALL_KINDS.iter().map(|k| descriptor(*k)).collect())
}

pub fn of(kind: Kind) -> &'static Descriptor {
    // every kind is in `all()`, built from the same list
    all()
        .iter()
        .find(|d| d.kind == kind)
        .unwrap_or_else(|| &all()[0])
}

pub fn by_key(key: &str) -> Option<&'static Descriptor> {
    all().iter().find(|d| d.key == key)
}

/// The fields of a cable.
pub fn cable_fields() -> Vec<FieldSpec> {
    vec![
        structural(f(
            "name",
            "Name",
            "Cable name. This name must be unique in the virtual network.",
            FieldType::Text,
            "General",
        )),
        f(
            "label",
            "Label",
            "A free text shown on the cable.",
            FieldType::Text,
            "General",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::Inventory;
    use crate::model::Network;
    use std::sync::Arc;

    #[test]
    fn every_kind_has_one_descriptor_matching_the_model() {
        assert_eq!(all().len(), crate::model::KNOWN_KINDS.len());
        for d in all() {
            assert_eq!(Kind::of_name(d.key), Some(d.kind));
            let (min, max, def) = d.kind.port_bounds();
            assert_eq!((d.ports.min, d.ports.max, d.ports.default), (min, max, def));
            assert_eq!(d.ports.prefix, d.kind.port_prefix());
            assert_eq!(d.ports.user_offset, d.kind.user_port_offset());
            assert!(d.field("name").map(|f| f.structural).unwrap_or(false));
        }
        assert_eq!(of(Kind::Machine).ports.name(0), "eth0");
        assert_eq!(of(Kind::Switch).ports.name(0), "port1");
    }

    #[test]
    fn a_click_on_the_ports_makes_no_component_that_the_original_does_not_start() {
        for d in all() {
            let Some(FieldType::Int { min, max, step }) = d.field("port_no").map(|f| f.ty) else {
                continue;
            };
            let reached = (min..=max).step_by(step as usize);
            // its window of lights: over 8 ports, two rows of the same length
            let lights = d.caps.ledgrid;
            assert!(!lights || reached.clone().all(|n| n <= 8 || n % 2 == 0));
            assert!(reached.clone().any(|n| n == d.ports.default) && max % step == 0);
        }
    }

    #[test]
    fn the_settable_fields_are_those_of_the_project_file() {
        // every non-script field of a descriptor is an attribute `get` returns
        let mut net = Network::new(Arc::new(Inventory::default()));
        for d in all() {
            if d.kind.is_vm() {
                continue; // a machine needs installed images
            }
            let name = format!("x{}", d.key);
            net.new_node(d.kind, &name, None).unwrap();
            let (_, attrs) = net.fields_of(&name).unwrap();
            for fs in d.fields.iter().filter(|f| f.ty != FieldType::Script) {
                assert!(
                    attrs.iter().any(|(k, _)| *k == fs.key),
                    "{}: no attribute {}",
                    d.key,
                    fs.key
                );
            }
        }
    }

    #[test]
    fn polarity_specs_agree_with_the_model() {
        let mut net = Network::new(Arc::new(Inventory::default()));
        for d in all().iter().filter(|d| !d.kind.is_vm()) {
            let name = format!("p{}", d.key);
            net.new_node(d.kind, &name, None).unwrap();
            let expected = match d.polarity {
                PolaritySpec::Fixed(p) => p,
                PolaritySpec::AutoWhen(_) => Polarity::MdiX, // auto_mdix is false by default
            };
            assert_eq!(net.polarity(&name), expected, "{}", d.key);
        }
    }
}
