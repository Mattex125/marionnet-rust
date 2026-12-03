// Wiring rules: which ports are free, which cable fits.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! What a front-end needs to plug a cable without asking the user what the oracle asked:
//! the free ports of a node, and the cable (straight or crossover) that the polarities of the
//! two ends require — the rule of [`Network::cable_is_correct`], read the other way round.
//! The user may still override it: an incorrect cable is accepted and never started (Q-06).

use crate::model::{Network, Polarity};

/// Does a cable between nodes `a` and `b` need to be a crossover one? Two ends of the same
/// fixed polarity (MDI–MDI, MDI-X–MDI-X) do; MDI–MDI-X, or any end in auto, take a straight
/// cable.
pub fn recommended_crossover(net: &Network, a: &str, b: &str) -> bool {
    matches!(
        (net.polarity(a), net.polarity(b)),
        (Polarity::Mdi, Polarity::Mdi) | (Polarity::MdiX, Polarity::MdiX)
    )
}

/// The user names of the ports of `node` that no cable uses, in port order.
pub fn free_ports(net: &Network, node: &str) -> Vec<String> {
    let Some(i) = net.node_index(node) else {
        return vec![];
    };
    let used: Vec<&str> = net
        .cables
        .iter()
        .flat_map(|c| [&c.left, &c.right])
        .filter(|(n, _)| n == node)
        .map(|(_, p)| p.as_str())
        .collect();
    net.user_port_names(&net.nodes[i])
        .into_iter()
        .filter(|p| !used.contains(&p.as_str()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::Inventory;
    use crate::model::Kind;
    use std::sync::Arc;

    #[test]
    fn the_recommended_cable_is_always_a_correct_one() {
        let mut net = Network::new(Arc::new(Inventory::default()));
        let kinds = [
            Kind::Switch,
            Kind::Hub,
            Kind::Cloud,
            Kind::WorldGateway,
            Kind::NatBridge,
            Kind::WorldBridge,
        ];
        for (i, k) in kinds.iter().enumerate() {
            net.new_node(*k, &format!("a{i}"), None).unwrap();
            net.new_node(*k, &format!("b{i}"), None).unwrap();
        }
        let mut n = 0;
        for i in 0..kinds.len() {
            for j in 0..kinds.len() {
                let (a, b) = (format!("a{i}"), format!("b{j}"));
                let crossover = recommended_crossover(&net, &a, &b);
                let pa = free_ports(&net, &a).remove(0);
                let pb = free_ports(&net, &b).remove(0);
                let c = format!("c{n}");
                n += 1;
                net.new_cable(&c, crossover, (&a, &pa), (&b, &pb)).unwrap();
                let k = net.cable_index(&c).unwrap();
                assert!(net.cable_is_correct(&net.cables[k]), "{a} {b}");
                net.destroy_cable(&c);
            }
        }
    }

    #[test]
    fn used_ports_are_not_free() {
        let mut net = Network::new(Arc::new(Inventory::default()));
        net.new_node(Kind::Switch, "s1", None).unwrap();
        net.new_node(Kind::Hub, "h1", None).unwrap();
        net.new_cable("c1", true, ("s1", "port1"), ("h1", "port2"))
            .unwrap();
        assert_eq!(free_ports(&net, "s1"), vec!["port2", "port3", "port4"]);
        assert_eq!(free_ports(&net, "h1"), vec!["port1", "port3", "port4"]);
        assert!(free_ports(&net, "nobody").is_empty());
    }
}
