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
//! The tap is made when the device is created and again at every start after a stop (a
//! bridge is stateless: `stop_processes` is `terminate_processes`); it is destroyed, and the
//! host bridge given back, at every stop.

use crate::host::{self, Block, NatRequest};
use crate::life::NodeDevice;
use crate::model::Kind;
use crate::project::State;
use crate::sim::{self, Process};
use crate::uml;

/// The bridge part of a device (the closure state of the oracle's `resolve_bridge_name` and
/// `after_terminate`, plus `the_tap_name`).
#[derive(Debug, Default)]
pub struct BridgeState {
    pub tap: Option<String>,
    /// The NAT bridge instance this component holds, while it holds it.
    instance: Option<i64>,
    /// The NAT bridge warning was shown for this start-up.
    warned: bool,
    /// This LAN bridge component is the reason the automatic bridge was built.
    asked_lan: bool,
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

/// `nat_bridge.ml`, `resolve_bridge_name`.
fn resolve_nat(st: &mut State, name: &str, b: &mut BridgeState) -> String {
    let Some(i) = st.net.node_index(name) else {
        return NO_BRIDGE_AT_ALL.into();
    };
    let n = &st.net.nodes[i];
    let subnet = {
        let a = &n.network_address;
        a.rsplit_once('.')
            .map(|(p, _)| p.to_string())
            .unwrap_or_else(|| a.clone())
    };
    let request = NatRequest {
        subnet,
        dhcp: n.dhcp_enabled,
        ipv6: n.ipv6_enabled.then(|| n.ipv6_address.clone()),
        radvd: n.radvd_enabled,
    };
    // the rights are only logged when refused: `ensure_block` told the user already
    let _ = host::ensure_block(st, Block::Nat);
    let n6 = request.ipv6.is_some();
    let (instance, outcome) = host::nat_ensure(b.instance, &request);
    match outcome {
        Ok(info) => {
            b.instance = instance;
            if n6 && !info.ipv6 && !b.warned {
                b.warned = true;
                let title = format!("NAT bridge \"{name}\": no IPv6");
                let body = format!(
                    "This computer has no IPv6 address and no IPv6 route of its own, and a bridge cannot give what the computer does not have: the virtual machines connected to \"{}\" have IPv4 only.",
                    host::markup_escape(name)
                );
                st.notes.push("warning", &title, &body, vec![]);
            }
            info.bridge
        }
        Err(e) => {
            if !b.warned {
                b.warned = true;
                let title = format!("NAT bridge \"{name}\": no private network");
                let mut body = format!(
                    "Marionnet could not build the private bridge of \"{name}\", which therefore has no network at all: the virtual machines connected to it will reach nothing.\n\n<tt><small>{}</small></tt>",
                    host::markup_escape(&e.to_string())
                );
                if let Some(advice) = host::nat_advice_of_error(&e) {
                    body.push_str("\n\n");
                    body.push_str(&advice);
                }
                st.notes.push("warning", &title, &body, vec![]);
            }
            NO_BRIDGE_AT_ALL.into()
        }
    }
}

/// `lan_bridge.ml`, `resolve_bridge_name`.
fn resolve_lan(st: &mut State, b: &mut BridgeState) -> String {
    if let Some(configured) = host::explicit_world_bridge_name() {
        return configured;
    }
    let _ = host::ensure_block(st, Block::Lan);
    match host::lan_ensure() {
        Ok(bridge) => {
            b.asked_lan = true;
            bridge
        }
        // the component behaves as before the LAN gate existed: it will not find its bridge
        Err(_) => host::ethernet_world_bridge_name(),
    }
}

/// `make_the_tap`: resolve the host bridge, then `Tap_provider.make_bridge_tap`.
fn make_the_tap(st: &mut State, name: &str, kind: Kind, b: &mut BridgeState) {
    if b.tap.is_some() {
        return;
    }
    let bridge = if kind == Kind::NatBridge {
        resolve_nat(st, name, b)
    } else {
        resolve_lan(st, b)
    };
    let tap = uml::fresh_tap_name();
    if tap.len() > MAX_TAP_NAME_LENGTH {
        return;
    }
    match uml::tap_command(&format!("create-bridged {tap} {}", uml::quote(&bridge))) {
        Ok(_) => b.tap = Some(tap),
        Err(_) => {
            // leave nothing half-built behind
            let _ = uml::tap_command(&format!("delete {tap}"));
        }
    }
}

/// `after_terminate`: the host bridge is given back (the NAT one releases its instance).
fn after_terminate(kind: Kind, b: &mut BridgeState) {
    if kind == Kind::NatBridge {
        b.warned = false;
        if let Some(n) = b.instance.take() {
            let _ = host::nat_release(n);
        }
    } else if b.asked_lan {
        b.asked_lan = false;
        let _ = host::lan_release();
    }
}

/// The device being created (its hublets are up): the tap is made at once (the oracle's
/// `bridge_device` initializer).
pub fn prepare(st: &mut State, name: &str, kind: Kind, dev: &mut NodeDevice) {
    let mut b = BridgeState::default();
    make_the_tap(st, name, kind, &mut b);
    dev.bridge = Some(b);
}

fn take_state(st: &mut State, name: &str) -> BridgeState {
    st.sim
        .as_mut()
        .and_then(|s| s.nodes.get_mut(name))
        .and_then(|d| d.bridge.take())
        .unwrap_or_default()
}

fn put_state(st: &mut State, name: &str, b: BridgeState) {
    if let Some(d) = st.sim.as_mut().and_then(|s| s.nodes.get_mut(name)) {
        d.bridge = Some(b);
    }
}

/// `spawn_processes`: the switch with the tap (if a tap could be made), then the internal
/// cables, one after the other in the order of the ports.
pub fn spawn(st: &mut State, name: &str) {
    let Some(i) = st.net.node_index(name) else {
        return;
    };
    let kind = st.net.nodes[i].kind;
    let mut b = take_state(st, name);
    make_the_tap(st, name, kind, &mut b);
    let tap = b.tap.clone();
    put_state(st, name, b);
    let Some(tap) = tap else { return };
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

/// `terminate_processes`: the switch and the internal cables (in parallel), then the tap,
/// then what the component holds on the host.
pub fn terminate(st: &mut State, name: &str) {
    let Some(i) = st.net.node_index(name) else {
        return;
    };
    let kind = st.net.nodes[i].kind;
    let Some(d) = st.sim.as_mut().and_then(|s| s.nodes.get_mut(name)) else {
        return;
    };
    let mut ps: Vec<Process> = d.main.take().into_iter().collect();
    ps.extend(std::mem::take(&mut d.internals));
    d.main_socket = None;
    let mut b = d.bridge.take().unwrap_or_default();
    let hs: Vec<_> = ps
        .into_iter()
        .map(|p| std::thread::spawn(move || p.terminate()))
        .collect();
    for h in hs {
        let _ = h.join();
    }
    if let Some(tap) = b.tap.take() {
        uml::destroy_tap(&tap);
    }
    after_terminate(kind, &mut b);
    put_state(st, name, b);
}
