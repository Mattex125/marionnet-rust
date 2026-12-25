// NAT bridges and LAN bridges: a switch with a host tap on its first port.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Ported from `bridge_common.ml` (`Simulation_level_bridge`), and the simulation levels of
//! `nat_bridge.ml` and `lan_bridge.ml`. The device of a bridge is a `vde_switch` whose first
//! port is a host tap (`-tap`), and whose other ports receive the component's hublets through
//! one wirefilter each. The tap joins a host bridge resolved at start-up time: the private
//! bridge the NAT gate builds for this component, or the LAN bridge (built on the host's card
//! by the LAN gate, or configured by an administrator with `MARIONNET_BRIDGE`).
//!
//! The tap is made at every start (a bridge is stateless: `stop_processes` is
//! `terminate_processes`); it is destroyed, and the host bridge given back, at every stop.
//! What the host is asked for is commands that take most of a second, or some seconds: `life`
//! has them done without holding the session.

use crate::host::{self, Block, NatRequest, Said};
use crate::model::Kind;
use crate::project::State;
use crate::sim::{self, Process};
use crate::uml;

/// What a bridge has from this computer (the closure state of the oracle's
/// `resolve_bridge_name` and `after_terminate`, plus `the_tap_name`).
#[derive(Debug, Default)]
pub struct BridgeState {
    tap: Option<String>,
    /// The NAT bridge instance this component holds, while it holds it.
    instance: Option<i64>,
    /// This LAN bridge component is the reason the automatic bridge was built.
    asked_lan: bool,
}

impl BridgeState {
    /// `after_terminate`: this computer has it back.
    pub fn give_back(self) {
        if let Some(tap) = self.tap {
            uml::destroy_tap(&tap);
        }
        if let Some(n) = self.instance {
            let _ = host::nat_release(n);
        }
        if self.asked_lan {
            let _ = host::lan_release();
        }
    }
}

/// Impossible as a device name (longer than 15 characters): a tap asked to join it fails.
const NO_BRIDGE_AT_ALL: &str = "marionnet-no-such-bridge";
const MAX_TAP_NAME_LENGTH: usize = 15;

pub fn is_bridge(kind: Kind) -> bool {
    matches!(kind, Kind::NatBridge | Kind::WorldBridge)
}

fn socket_prefix(kind: Kind) -> &'static str {
    if kind == Kind::NatBridge {
        "nat_bridge_hub-socket-"
    } else {
        "world_bridge_hub-socket-"
    }
}

/// What a bridge wants from this computer to start.
pub struct Wanted {
    name: String,
    /// A private network; or else the one of this computer.
    nat: Option<NatRequest>,
}

/// What the component `name` wants, if it is a bridge.
pub fn wanted(st: &State, name: &str) -> Option<Wanted> {
    let n = &st.net.nodes[st.net.node_index(name)?];
    let subnet = n.network_address.rsplit_once('.').map(|(p, _)| p);
    let nat = NatRequest {
        subnet: subnet.unwrap_or(&n.network_address).to_string(),
        dhcp: n.dhcp_enabled,
        ipv6: n.ipv6_enabled.then(|| n.ipv6_address.clone()),
        radvd: n.radvd_enabled,
    };
    is_bridge(n.kind).then(|| Wanted {
        name: name.to_string(),
        nat: (n.kind == Kind::NatBridge).then_some(nat),
    })
}

impl Wanted {
    /// `make_the_tap`: resolve the host bridge, then `Tap_provider.make_bridge_tap`.
    pub fn ask(&self, said: &mut Said) -> BridgeState {
        let mut b = BridgeState::default();
        let bridge = match &self.nat {
            Some(request) => resolve_nat(&self.name, request, &mut b, said),
            None => resolve_lan(&mut b, said),
        };
        let tap = uml::fresh_tap_name();
        if tap.len() > MAX_TAP_NAME_LENGTH {
            return b;
        }
        match uml::tap_command(&format!("create-bridged {tap} {}", uml::quote(&bridge))) {
            Ok(_) => b.tap = Some(tap),
            // leave nothing half-built behind
            Err(_) => uml::destroy_tap(&tap),
        }
        b
    }
}

/// `nat_bridge.ml`, `resolve_bridge_name`.
fn resolve_nat(name: &str, request: &NatRequest, b: &mut BridgeState, said: &mut Said) -> String {
    // the rights are only logged when refused: `ensure_block` told the user already
    let _ = host::ensure_block(said, Block::Nat);
    match host::nat_ensure(request) {
        Ok((instance, info)) => {
            b.instance = Some(instance);
            if request.ipv6.is_some() && !info.ipv6 {
                let title = format!("NAT bridge \"{name}\": no IPv6");
                let body = format!(
                    "This computer has no IPv6 address and no IPv6 route of its own, and a bridge cannot give what the computer does not have: the virtual machines connected to \"{}\" have IPv4 only.",
                    host::markup_escape(name)
                );
                said.push(("warning", title, body));
            }
            info.bridge
        }
        Err(e) => {
            let title = format!("NAT bridge \"{name}\": no private network");
            let mut body = format!(
                "Marionnet could not build the private bridge of \"{name}\", which therefore has no network at all: the virtual machines connected to it will reach nothing.\n\n<tt><small>{}</small></tt>",
                host::markup_escape(&e.to_string())
            );
            if let Some(advice) = host::nat_advice_of_error(&e) {
                body.push_str("\n\n");
                body.push_str(&advice);
            }
            said.push(("warning", title, body));
            NO_BRIDGE_AT_ALL.into()
        }
    }
}

/// `lan_bridge.ml`, `resolve_bridge_name`.
fn resolve_lan(b: &mut BridgeState, said: &mut Said) -> String {
    if let Some(configured) = host::explicit_world_bridge_name() {
        return configured;
    }
    let _ = host::ensure_block(said, Block::Lan);
    match host::lan_ensure() {
        Ok(bridge) => {
            b.asked_lan = true;
            bridge
        }
        // the component behaves as before the LAN gate existed: it will not find its bridge
        Err(_) => host::ethernet_world_bridge_name(),
    }
}

/// The bridge `name` has what it wanted.
pub fn give(st: &mut State, name: &str, what: BridgeState) {
    if let Some(d) = st.sim.as_mut().and_then(|s| s.nodes.get_mut(name)) {
        d.bridge = what;
    }
}

/// `spawn_processes`: the switch with the tap (if a tap could be made), then the internal
/// cables, one after the other in the order of the ports.
pub fn spawn(st: &mut State, name: &str) {
    let Some(i) = st.net.node_index(name) else {
        return;
    };
    let kind = st.net.nodes[i].kind;
    let device = st.sim.as_ref().and_then(|s| s.nodes.get(name));
    let Some(tap) = device.and_then(|d| d.bridge.tap.clone()) else {
        return;
    };
    let Some(sp) = st.sim.as_ref().map(|s| s.spawner.clone()) else {
        return;
    };
    let dir = st.net.working_dir.clone();
    let Some(hublets) = st
        .sim
        .as_ref()
        .and_then(|s| s.nodes.get(name))
        .map(|d| d.hublet_sockets.clone())
    else {
        return;
    };
    let socket = sim::reserve_socket_name(&dir, socket_prefix(kind), &mut st.net.rng);
    // one port for the tap, and one per hublet
    let args = sim::bridge_hub_args(&tap, hublets.len() + 1, &socket);
    let program = format!("{}vde_switch", sim::vde_prefix());
    let main = sim::spawn_with_sockets(&sp, &program, &args, std::slice::from_ref(&socket)).ok();
    let wirefilter = format!("{}wirefilter", sim::vde_prefix());
    let mut internals: Vec<Process> = vec![];
    if main.is_some() {
        for (k, h) in hublets.iter().enumerate() {
            let (inward, outward) = crate::life::port_defects(&st.net.defects, name, k);
            let a = sim::wirefilter_args(None, &outward, &inward, &socket, h);
            if let Ok(p) = sp.spawn(&wirefilter, &a) {
                internals.push(p);
            }
        }
    }
    if let Some(d) = st.sim.as_mut().and_then(|s| s.nodes.get_mut(name)) {
        d.main = main;
        d.main_socket = Some(socket);
        d.internals = internals;
    }
}

/// What a bridge runs, and has from this computer, taken from its device to be ended.
pub struct Running {
    processes: Vec<Process>,
    has: BridgeState,
}

pub fn take(st: &mut State, name: &str) -> Option<Running> {
    let d = st.sim.as_mut()?.nodes.get_mut(name)?;
    d.main_socket = None;
    let mut processes: Vec<Process> = d.main.take().into_iter().collect();
    processes.append(&mut d.internals);
    Some(Running {
        processes,
        has: std::mem::take(&mut d.bridge),
    })
}

impl Running {
    /// `terminate_processes`: the switch and the internal cables (in parallel), then the tap,
    /// then what the component holds on the host.
    pub fn end(self) {
        crate::life::terminate_all(self.processes);
        self.has.give_back();
    }
}
