// The network cards of a container machine: from Marionnet's words to `ip`'s.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! What `uml/guest/marionnet-relay` does with `ifconfig` and `route` inside a User-Mode Linux
//! guest, as one batch for the `ip` of this computer, run in the network of the container: the
//! image needs no tool of its own, and the network is ready before its scripts run. The
//! same choices as the relay's: an interface without an address stays down, an address
//! without a netmask takes its class's, a second default gateway is preferred to the first.

use std::collections::BTreeMap;

/// The assignments of a `boot_parameters` file (`key='value'`, one per line).
pub fn parameters(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| {
            let v = v
                .strip_prefix('\'')
                .and_then(|v| v.strip_suffix('\''))
                .unwrap_or(v);
            (k.trim().to_string(), v.to_string())
        })
        .collect()
}

/// The prefix length of a dotted netmask; `None` when it is not one.
fn prefix_of_netmask(mask: &str) -> Option<u32> {
    let m = u32::from(mask.parse::<std::net::Ipv4Addr>().ok()?);
    (m.leading_ones() + m.trailing_zeros() == 32 || m == 0).then(|| m.leading_ones())
}

/// The prefix length `ifconfig` gives an address that comes without a netmask: its class's.
fn prefix_of_class(address: &str) -> u32 {
    match address
        .split('.')
        .next()
        .and_then(|b| b.parse::<u32>().ok())
    {
        Some(0..=127) => 8,
        Some(128..=191) => 16,
        Some(192..=223) => 24,
        _ => 32,
    }
}

/// The lines of the batch, for cards whose MAC addresses are `macs` (`eth0`, `eth1`…) and the
/// parameters of the guest.
pub fn batch(macs: &[String], p: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    let mut line = |l: String| {
        out.push_str(&l);
        out.push('\n');
    };
    // a value that is one word: anything else is no address, and could be a second command
    let get = |key: &str, i: usize| {
        p.get(&format!("{key}_eth{i}"))
            .map(|v| v.trim())
            .filter(|v| !v.is_empty() && !v.contains(char::is_whitespace))
    };
    for (i, mac) in macs.iter().enumerate() {
        let dev = format!("dev eth{i}");
        line(format!("link set {dev} address {mac}"));
        if let Some(mtu) = get("mtu", i) {
            line(format!("link set {dev} mtu {mtu}"));
        }
        if let Some(a) = get("ipv4_address", i) {
            let n = get("ipv4_netmask", i)
                .and_then(prefix_of_netmask)
                .unwrap_or_else(|| prefix_of_class(a));
            line(format!("address add {a}/{n} broadcast + {dev}"));
            line(format!("link set {dev} up"));
        }
        if let Some(g) = get("ipv4_gateway", i) {
            line(format!("route prepend default via {g} {dev}"));
        }
        if let Some(a) = get("ipv6_address", i) {
            line(format!("link set {dev} up"));
            line(format!("address add {a} {dev}"));
        }
        if let Some(g) = get("ipv6_gateway", i) {
            line(format!("route append default via {g} {dev}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn netmasks_and_classes() {
        assert_eq!(prefix_of_netmask("255.255.255.0"), Some(24));
        assert_eq!(prefix_of_netmask("255.255.255.252"), Some(30));
        assert_eq!(prefix_of_netmask("255.255.255.255"), Some(32));
        assert_eq!(prefix_of_netmask("0.0.0.0"), Some(0));
        assert_eq!(prefix_of_netmask("255.0.255.0"), None);
        assert_eq!(prefix_of_netmask("24"), None);
        assert_eq!(prefix_of_class("10.0.0.1"), 8);
        assert_eq!(prefix_of_class("172.16.0.1"), 16);
        assert_eq!(prefix_of_class("192.168.1.5"), 24);
    }

    #[test]
    fn a_guest_s_parameters_as_ip_commands() {
        let p = parameters(
            "ethernet_interfaces_no='3'\nipv4_address_eth0='10.0.0.1'\nipv4_netmask_eth0='255.255.0.0'\n\
             mac_address_eth0='02:04:06:00:00:01'\nmtu_eth0='1400'\nipv4_gateway_eth0='10.0.0.254'\n\
             ipv6_address_eth0=''\nipv6_gateway_eth0=''\n\
             ipv4_address_eth1='192.168.1.5'\nmtu_eth1=''\nipv6_address_eth1='2001:db8::1/64'\n\
             ipv6_gateway_eth1='2001:db8::ff'\nmtu_eth2='1500'\n",
        );
        let macs: Vec<String> = (0..3).map(|i| format!("02:04:06:00:00:0{i}")).collect();
        assert_eq!(
            batch(&macs, &p),
            "link set dev eth0 address 02:04:06:00:00:00\n\
             link set dev eth0 mtu 1400\n\
             address add 10.0.0.1/16 broadcast + dev eth0\n\
             link set dev eth0 up\n\
             route prepend default via 10.0.0.254 dev eth0\n\
             link set dev eth1 address 02:04:06:00:00:01\n\
             address add 192.168.1.5/24 broadcast + dev eth1\n\
             link set dev eth1 up\n\
             link set dev eth1 up\n\
             address add 2001:db8::1/64 dev eth1\n\
             route append default via 2001:db8::ff dev eth1\n\
             link set dev eth2 address 02:04:06:00:00:02\n\
             link set dev eth2 mtu 1500\n"
        );
    }

    #[test]
    fn a_value_with_blanks_is_no_command() {
        let p = parameters("ipv4_address_eth0='10.0.0.1 up; link del lo'\nmtu_eth0='14 00'\n");
        assert_eq!(
            batch(&["02:00:00:00:00:01".into()], &p),
            "link set dev eth0 address 02:00:00:00:00:01\n"
        );
    }
}
