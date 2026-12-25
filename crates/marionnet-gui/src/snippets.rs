// The snippet library of the startup-script editors.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Each snippet is a file of `resources/snippets/`: two header lines (`# title: …`,
//! `# for: …`, the targets it fits) and the text to insert. A target is a kind (`machine`,
//! `router`, `switch`: their startup script) or a Quagga configuration field
//! (`quagga_rip`…). Adding a snippet = adding a file and a line below.

const FILES: [(&str, &str); 20] = [
    (
        "ipv4-forwarding",
        include_str!("../resources/snippets/ipv4-forwarding.sh"),
    ),
    (
        "ipv6-forwarding",
        include_str!("../resources/snippets/ipv6-forwarding.sh"),
    ),
    (
        "default-gateway",
        include_str!("../resources/snippets/default-gateway.sh"),
    ),
    (
        "static-route",
        include_str!("../resources/snippets/static-route.sh"),
    ),
    (
        "ipv6-route",
        include_str!("../resources/snippets/ipv6-route.sh"),
    ),
    (
        "interface-address",
        include_str!("../resources/snippets/interface-address.sh"),
    ),
    (
        "ipv6-address",
        include_str!("../resources/snippets/ipv6-address.sh"),
    ),
    (
        "masquerade",
        include_str!("../resources/snippets/masquerade.sh"),
    ),
    (
        "hostname",
        include_str!("../resources/snippets/hostname.sh"),
    ),
    (
        "start-ssh",
        include_str!("../resources/snippets/start-ssh.sh"),
    ),
    (
        "start-apache",
        include_str!("../resources/snippets/start-apache.sh"),
    ),
    (
        "start-dnsmasq",
        include_str!("../resources/snippets/start-dnsmasq.sh"),
    ),
    (
        "switch-vlan",
        include_str!("../resources/snippets/switch-vlan.sh"),
    ),
    (
        "zebra-static-route",
        include_str!("../resources/snippets/zebra-static-route.sh"),
    ),
    (
        "zebra-ipv6-route",
        include_str!("../resources/snippets/zebra-ipv6-route.sh"),
    ),
    (
        "rip-network",
        include_str!("../resources/snippets/rip-network.sh"),
    ),
    (
        "ripng-interface",
        include_str!("../resources/snippets/ripng-interface.sh"),
    ),
    (
        "ospf-area0",
        include_str!("../resources/snippets/ospf-area0.sh"),
    ),
    (
        "ospf6-area0",
        include_str!("../resources/snippets/ospf6-area0.sh"),
    ),
    (
        "ready-marker",
        include_str!("../resources/snippets/ready-marker.sh"),
    ),
];

#[derive(Debug, Clone, PartialEq)]
pub struct Snippet {
    pub id: &'static str,
    pub title: String,
    pub targets: Vec<String>,
    pub text: String,
}

fn parse(id: &'static str, file: &str) -> Snippet {
    let mut title = id.to_string();
    let mut targets = vec![];
    let mut body = vec![];
    for l in file.lines() {
        if let Some(t) = l.strip_prefix("# title:") {
            title = t.trim().to_string();
        } else if let Some(f) = l.strip_prefix("# for:") {
            targets = f.split_whitespace().map(String::from).collect();
        } else {
            body.push(l);
        }
    }
    let mut text = body.join("\n");
    text.push('\n');
    Snippet {
        id,
        title,
        targets,
        text,
    }
}

pub fn all() -> Vec<Snippet> {
    FILES.iter().map(|(id, f)| parse(id, f)).collect()
}

/// The snippets for a field of a kind: its startup script (`rc_config`, a router's
/// `rc_config_unix`) or a Quagga configuration.
pub fn for_field(kind: &str, key: &str) -> Vec<Snippet> {
    let target = if key.starts_with("rc_config") {
        kind
    } else {
        key
    };
    all()
        .into_iter()
        .filter(|s| s.targets.iter().any(|t| t == target))
        .collect()
}

pub fn by_id(id: &str) -> Option<Snippet> {
    all().into_iter().find(|s| s.id == id)
}

/// The text after inserting a snippet at the end (on a line of its own).
pub fn insert(content: &str, s: &Snippet) -> String {
    format!("{content}{}", addition(content, s))
}

/// What is added at the end of a script to insert a snippet.
pub fn addition(content: &str, s: &Snippet) -> String {
    let on_its_line = content.is_empty() || content.ends_with('\n');
    format!("{}{}", if on_its_line { "" } else { "\n" }, s.text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_snippet_has_a_title_targets_and_text() {
        let all = all();
        assert_eq!(all.len(), FILES.len());
        for s in &all {
            assert!(!s.title.is_empty() && s.title != s.id, "{}", s.id);
            assert!(!s.targets.is_empty(), "{}", s.id);
            assert!(
                !s.text.trim().is_empty() && !s.text.contains("# title"),
                "{}",
                s.id
            );
        }
    }

    #[test]
    fn snippets_are_offered_where_they_fit() {
        let ids = |k, f| {
            for_field(k, f)
                .into_iter()
                .map(|s| s.id)
                .collect::<Vec<_>>()
        };
        assert!(ids("machine", "rc_config").contains(&"start-ssh"));
        assert!(ids("router", "rc_config_unix").contains(&"ipv4-forwarding"));
        assert!(!ids("router", "rc_config_unix").contains(&"start-ssh"));
        assert_eq!(ids("switch", "rc_config"), vec!["switch-vlan"]);
        assert_eq!(ids("router", "quagga_rip"), vec!["rip-network"]);
        assert_eq!(ids("router", "quagga_ripng"), vec!["ripng-interface"]);
        assert_eq!(ids("router", "quagga_ospf6"), vec!["ospf6-area0"]);
    }

    #[test]
    fn insertion_appends_on_its_own_line() {
        let s = by_id("ipv4-forwarding").unwrap();
        assert_eq!(insert("", &s), "sysctl -w net.ipv4.ip_forward=1\n");
        assert_eq!(
            insert("echo a", &s),
            "echo a\nsysctl -w net.ipv4.ip_forward=1\n"
        );
    }
}
