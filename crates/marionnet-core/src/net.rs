// IPv4 and IPv6 text forms, with the oracle's (ocamlbricks) acceptance rules.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The validators of the ifconfig treeview and of the NAT bridge decide what the control
//! channel accepts; they are ported from `ocamlbricks` (`Ipv4`, `Ipv6`) with their `Scanf`
//! leniencies (a trailing word after a blank is ignored, base prefixes are accepted).

use crate::ocaml::Scan;

pub type Ipv4 = (i64, i64, i64, i64);

/// `Ipv4.of_string`.
pub fn ipv4_of_string(s: &str) -> Option<Ipv4> {
    let mut sc = Scan::new(s);
    let b1 = sc.int_i()?;
    sc.lit(b'.')?;
    let b2 = sc.int_i()?;
    sc.lit(b'.')?;
    let b3 = sc.int_i()?;
    sc.lit(b'.')?;
    let b4 = sc.int_i()?;
    if !sc.word().is_empty() {
        return None;
    }
    let ok = [b1, b2, b3, b4].iter().all(|x| (0..=255).contains(x));
    ok.then_some((b1, b2, b3, b4))
}

/// `Ipv4.config_of_string`: `<address>/<cidr>`.
pub fn ipv4_config_of_string(s: &str) -> Option<(Ipv4, i64)> {
    let mut sc = Scan::new(s);
    let a = sc.word_until(b'/')?;
    let cidr = sc.int_i()?;
    if !sc.word().is_empty() || !(0..=32).contains(&cidr) {
        return None;
    }
    Some((ipv4_of_string(a)?, cidr))
}

pub fn is_valid_ipv4(s: &str) -> bool {
    ipv4_of_string(s).is_some()
}

pub fn is_valid_ipv4_config(s: &str) -> bool {
    ipv4_config_of_string(s).is_some()
}

/// `Ipv4.import` answers a configuration (`Right`): an explicit one, or a classful default.
pub fn ipv4_import_is_config(s: &str) -> bool {
    if ipv4_config_of_string(s).is_some() {
        return true;
    }
    match ipv4_of_string(s) {
        Some((b1, _, _, _)) => b1 < 224,
        None => false,
    }
}

pub type Ipv6 = [i64; 8];

/// `Ipv6.of_string`.
pub fn ipv6_of_string(s: &str) -> Option<Ipv6> {
    if s == ":::" {
        return Some([0; 8]);
    }
    let scan_group = |g: &str| -> Option<i64> {
        let mut sc = Scan::new(g);
        let v = sc.hex(4)?;
        if !sc.word().is_empty() {
            return None;
        }
        Some(v)
    };
    // Str.split_delim: an empty string gives no element at all.
    let split = |s: &str, d: &str| -> Vec<String> {
        if s.is_empty() {
            vec![]
        } else {
            s.split(d).map(String::from).collect()
        }
    };
    let xs = split(s, "::");
    let (ys, zs) = match xs.len() {
        1 => (split(&xs[0], ":"), vec![]),
        2 => (split(&xs[0], ":"), split(&xs[1], ":")),
        _ => return None,
    };
    let ys: Vec<i64> = ys.iter().map(|g| scan_group(g)).collect::<Option<_>>()?;
    let zs: Vec<i64> = zs.iter().map(|g| scan_group(g)).collect::<Option<_>>()?;
    if ys.len() + zs.len() > 8 {
        return None;
    }
    let mut out = [0i64; 8];
    for (i, v) in ys.iter().enumerate() {
        out[i] = *v;
    }
    for (i, v) in zs.iter().enumerate() {
        out[8 - zs.len() + i] = *v;
    }
    Some(out)
}

/// `Ipv6.to_string` (compressed: the rightmost longest run of zero groups becomes `::`).
pub fn ipv6_to_string(t: &Ipv6) -> String {
    if t.iter().all(|&x| x == 0) {
        return ":::".into();
    }
    // runs of zeros: (length, start); the rightmost among the longest wins
    let mut best: Option<(usize, usize)> = None;
    let mut i = 0;
    while i < 8 {
        if t[i] == 0 {
            let j = i;
            while i < 8 && t[i] == 0 {
                i += 1;
            }
            let n = i - j;
            if best.map(|(bn, _)| n >= bn).unwrap_or(true) {
                best = Some((n, j));
            }
        } else {
            i += 1;
        }
    }
    let hex = |xs: &[i64]| -> Vec<String> {
        if xs.is_empty() {
            vec![String::new()]
        } else {
            xs.iter().map(|x| format!("{x:x}")).collect()
        }
    };
    match best {
        Some((n, j)) if n > 1 => {
            let mut parts = hex(&t[..j]);
            parts.push(String::new());
            parts.extend(hex(&t[j + n..]));
            parts.join(":")
        }
        _ => hex(t).join(":"),
    }
}

/// `Ipv6.config_of_string`.
pub fn ipv6_config_of_string(s: &str) -> Option<(Ipv6, i64)> {
    let mut sc = Scan::new(s);
    let a = sc.word_until(b'/')?;
    let cidr = sc.int_i()?;
    if !sc.word().is_empty() || !(0..=128).contains(&cidr) {
        return None;
    }
    Some((ipv6_of_string(a)?, cidr))
}

pub fn is_valid_ipv6(s: &str) -> bool {
    ipv6_of_string(s).is_some()
}

pub fn is_valid_ipv6_config(s: &str) -> bool {
    ipv6_config_of_string(s).is_some()
}

/// The NAT bridge's own rule: `<prefix>::1/64`, a global or ULA prefix.
pub fn nat_is_valid_ipv6_address(s: &str) -> bool {
    match ipv6_config_of_string(s) {
        Some((a, 64)) => {
            a[4] == 0
                && a[5] == 0
                && a[6] == 0
                && a[7] == 1
                && a[0] < 0xfe80
                && (a[0], a[1], a[2], a[3]) != (0, 0, 0, 0)
        }
        _ => false,
    }
}

/// The NAT bridge's canonical spelling (lowercase, zeros compressed); total.
pub fn nat_canonical_ipv6_address(s: &str) -> String {
    ipv6_canonical_config(s).unwrap_or_else(|| s.to_string())
}

/// `Ipv6.string_of_config` of an `<address>/<cidr>`.
pub fn ipv6_canonical_config(s: &str) -> Option<String> {
    let (a, cidr) = ipv6_config_of_string(s)?;
    Some(format!("{}/{cidr}", ipv6_to_string(&a)))
}

/// `Ipv4.string_of_config` of an `<address>/<cidr>`.
pub fn ipv4_canonical_config(s: &str) -> Option<String> {
    let ((a, b, c, d), cidr) = ipv4_config_of_string(s)?;
    Some(format!("{a}.{b}.{c}.{d}/{cidr}"))
}

/// `192.168.101.0` → `fd00:192:168:101::1/64` (`None` when the address does not parse).
pub fn nat_ipv6_of_network_address(network_address: &str) -> Option<String> {
    let (a, b, c, _) = ipv4_of_string(network_address)?;
    Some(format!("fd00:{a}:{b}:{c}::1/64"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv4_rules() {
        assert!(is_valid_ipv4("10.0.0.254"));
        assert!(is_valid_ipv4_config("10.0.0.1/24"));
        assert!(!is_valid_ipv4_config("300.1.1.1/24"));
        assert!(!is_valid_ipv4("bogus"));
        assert!(is_valid_ipv4("1.2.3.4 trailing"));
        assert!(ipv4_import_is_config("192.168.1.254/24"));
    }

    #[test]
    fn ipv6_rules() {
        assert!(is_valid_ipv6_config("fc00::1/64"));
        assert!(is_valid_ipv6("fc00::ff"));
        assert!(!is_valid_ipv6("fc00:::1"));
        assert_eq!(
            nat_canonical_ipv6_address("FD00:0:0:0:0:0:0:1/64"),
            "fd00::1/64"
        );
        assert!(nat_is_valid_ipv6_address("fd00:1::1/64"));
        assert!(!nat_is_valid_ipv6_address("nonsense"));
        assert_eq!(
            nat_ipv6_of_network_address("192.168.150.0").unwrap(),
            "fd00:192:168:150::1/64"
        );
    }
}
