// Where the components are drawn: `netmodel/layout.json`.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The oracle draws the network with Graphviz and keeps no positions. The GUI of the port
//! places components freely, and keeps their positions in a file of its own inside the
//! project, `<root>/netmodel/layout.json` — never at the root level (both implementations
//! refuse to open a project whose root holds an unexpected entry), never named `tmp` (the
//! save excludes it at any depth). The oracle keeps unknown files of `netmodel/` across an
//! open and a save (it tars the whole root): the positions travel with the project.
//!
//! The file is only written when the user changed something by hand (moved, added, connected,
//! renamed or deleted it: the places of all the others are then kept too): a project opened and
//! saved again keeps it byte for byte, and a project which never had one does not get one. The
//! oracle, or a script, may rename, delete or add components without touching it: unknown names
//! are ignored, and components without a position are placed by the caller.

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const FORMAT: &str = "marionnet-rs/layout";
pub const VERSION: i64 = 1;

/// The visible part of the drawing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub zoom: f64,
    pub cx: f64,
    pub cy: f64,
}

impl View {
    /// A zoom above zero and a finite centre: anything else would make nothing visible.
    pub fn is_valid(&self) -> bool {
        self.zoom.is_finite() && self.zoom > 0.0 && self.cx.is_finite() && self.cy.is_finite()
    }
}

/// What is written next to the cables: by default the ports (which card, which port of the
/// switch), not the addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Labels {
    pub ports: bool,
    pub ip: bool,
}

impl Default for Labels {
    fn default() -> Labels {
        Labels {
            ports: true,
            ip: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Layout {
    /// Centre of each component, in canvas units.
    pub nodes: BTreeMap<String, (f64, f64)>,
    pub view: Option<View>,
    pub labels: Labels,
    /// Changed since it was read: the next save writes it.
    pub modified: bool,
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().filter(|x| x.is_finite())
}

impl Layout {
    /// Read the file; `None` when it is not a layout of a version this code knows.
    pub fn parse(bytes: &[u8]) -> Option<Layout> {
        let v: Value = serde_json::from_slice(bytes).ok()?;
        if v.get("format")?.as_str()? != FORMAT || v.get("version")?.as_i64()? > VERSION {
            return None;
        }
        let mut l = Layout::default();
        if let Some(Value::Object(ns)) = v.get("nodes") {
            for (name, p) in ns {
                if let (Some(x), Some(y)) = (p.get("x").and_then(num), p.get("y").and_then(num)) {
                    l.nodes.insert(name.clone(), (x, y));
                }
            }
        }
        if let Some(view) = v.get("view") {
            if let (Some(zoom), Some(cx), Some(cy)) = (
                view.get("zoom").and_then(num),
                view.get("cx").and_then(num),
                view.get("cy").and_then(num),
            ) {
                l.view = Some(View { zoom, cx, cy }).filter(View::is_valid);
            }
        }
        if let Some(lb) = v.get("labels") {
            l.labels.ports = lb.get("ports").and_then(Value::as_bool).unwrap_or(true);
            l.labels.ip = lb.get("ip").and_then(Value::as_bool).unwrap_or(false);
        }
        Some(l)
    }

    pub fn to_json(&self) -> String {
        let mut nodes = Map::new();
        for (name, (x, y)) in &self.nodes {
            nodes.insert(name.clone(), json!({"x": x, "y": y}));
        }
        let mut v = json!({
            "format": FORMAT,
            "version": VERSION,
            "nodes": Value::Object(nodes),
            "labels": {"ports": self.labels.ports, "ip": self.labels.ip},
        });
        if let (Some(view), Value::Object(m)) = (self.view, &mut v) {
            m.insert(
                "view".into(),
                json!({"zoom": view.zoom, "cx": view.cx, "cy": view.cy}),
            );
        }
        serde_json::to_string_pretty(&v).unwrap_or_default() + "\n"
    }

    /// A finite position; anything else is ignored (it could not be drawn, and JSON has no
    /// way to write it).
    pub fn set_position(&mut self, name: &str, x: f64, y: f64) {
        if !(x.is_finite() && y.is_finite()) {
            return;
        }
        self.nodes.insert(name.to_string(), (x, y));
        self.modified = true;
    }

    pub fn rename(&mut self, old: &str, new: &str) {
        if let Some(p) = self.nodes.remove(old) {
            self.nodes.insert(new.to_string(), p);
            self.modified = true;
        }
    }

    pub fn remove(&mut self, name: &str) {
        if self.nodes.remove(name).is_some() {
            self.modified = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layout_round_trips() {
        let mut l = Layout::default();
        l.set_position("m1", 10.5, -3.0);
        l.set_position("s1", 0.0, 120.25);
        l.view = Some(View {
            zoom: 1.5,
            cx: 3.0,
            cy: 4.0,
        });
        l.labels.ip = true;
        let back = Layout::parse(l.to_json().as_bytes()).unwrap();
        assert_eq!(back.nodes, l.nodes);
        assert_eq!(back.view, l.view);
        assert_eq!(back.labels, l.labels);
        assert!(!back.modified);
    }

    #[test]
    fn renames_and_deletions_follow_the_components() {
        let mut l = Layout::default();
        l.set_position("m1", 1.0, 2.0);
        l.modified = false;
        l.rename("m1", "web");
        assert_eq!(l.nodes.get("web"), Some(&(1.0, 2.0)));
        assert!(l.modified);
        l.modified = false;
        l.remove("nobody");
        assert!(!l.modified);
        l.remove("web");
        assert!(l.nodes.is_empty() && l.modified);
    }

    #[test]
    fn foreign_or_future_files_are_not_layouts() {
        assert!(Layout::parse(b"{}").is_none());
        assert!(Layout::parse(b"not json").is_none());
        assert!(Layout::parse(br#"{"format":"marionnet-rs/layout","version":99}"#).is_none());
        let l = Layout::parse(
            br#"{"format":"marionnet-rs/layout","version":1,"nodes":{"a":{"x":1,"y":2},"b":{"x":"bad"}}}"#,
        )
        .unwrap();
        assert_eq!(l.nodes.len(), 1);
    }
}
