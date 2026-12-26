// The canvas as data: positions, selection, view, hit testing, snapping, placement.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! No GTK here: everything the canvas decides is computed by these functions, and tested
//! without a display. World coordinates are points, y downwards (as `dot::layout` gives them);
//! the screen is `world × zoom + pan`.

use crate::scene::{Scene, SceneCable};
use marionnet_core::layout::{Labels, View};
use marionnet_core::model::{DevState, Kind};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Half the side of a component's icon box, in world units.
pub const HALF: f64 = 30.0;
/// How round its corners are.
pub const CORNER: f64 = 9.0;
/// The height under the box taken by the name (and the label).
pub const TEXT_BELOW: f64 = 30.0;
/// The distance between two components placed by Graphviz, at least.
pub const SPACING: f64 = 150.0;
pub const GRID: f64 = 10.0;
/// Snapping to another component's axis, in screen pixels.
pub const SNAP_PX: f64 = 8.0;
/// Between two cables that join the same two components, at most.
pub const BESIDE: f64 = 22.0;
pub const MIN_ZOOM: f64 = 0.1;
pub const MAX_ZOOM: f64 = 4.0;

#[derive(Debug, Clone, PartialEq)]
pub struct VNode {
    pub name: String,
    pub kind: Kind,
    pub state: DevState,
    pub ever_started: bool,
    pub label: String,
    pub ports: Vec<String>,
    pub pos: (f64, f64),
    /// Has a position (saved, placed by Graphviz, or moved); others wait for placement.
    pub placed: bool,
    /// Its position is the project's: the user put it there. The others are Graphviz's.
    pub chosen: bool,
}

/// An alignment guide shown while moving: a vertical (`x`) or horizontal (`y`) line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Guide {
    X(f64),
    Y(f64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub nodes: Vec<VNode>,
    pub cables: Vec<SceneCable>,
    pub selection: BTreeSet<String>,
    /// A selected cable (then no component is selected).
    pub selected_cable: Option<String>,
    pub zoom: f64,
    pub pan: (f64, f64),
    pub labels: Labels,
    pub addresses: BTreeMap<(String, String), Vec<String>>,
    pub defective: BTreeSet<(String, String)>,
    /// Cables that carried traffic a moment ago (their LEDs flash).
    pub flashing: BTreeSet<String>,
    /// Names expected in the next scenes (new name → old one; a new component: its own
    /// name): they stay selected meanwhile, and a renamed component keeps its place.
    pub renamed: BTreeMap<String, String>,
    pub active: bool,
    /// The network is no longer the one that Graphviz drew.
    pub outdated: bool,
}

/// The LED at one end of a cable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Led {
    /// The component never ran, or the cable is incorrect (it never runs).
    Dark,
    /// The link works.
    Green,
    /// The link works, with defects on the cable or on this port.
    Amber,
    /// Down: the component is stopped (after having run) or suspended, or the cable is
    /// unplugged or not up.
    Red,
}

/// The LED of the end of cable `c` at `node`/`port`.
pub fn led(
    node_state: DevState,
    ever_started: bool,
    c: &SceneCable,
    defective_port: bool,
    defective_cable: bool,
) -> Led {
    if !c.correct {
        return Led::Dark;
    }
    match node_state {
        DevState::NoDevice | DevState::Off if !ever_started => Led::Dark,
        DevState::NoDevice | DevState::Off | DevState::Sleeping => Led::Red,
        DevState::On if c.state == DevState::On && c.connected => {
            if defective_port || defective_cable {
                Led::Amber
            } else {
                Led::Green
            }
        }
        DevState::On => Led::Red,
    }
}

impl Default for Model {
    fn default() -> Model {
        Model {
            nodes: vec![],
            cables: vec![],
            selection: BTreeSet::new(),
            selected_cable: None,
            zoom: 1.0,
            pan: (0.0, 0.0),
            labels: Labels::default(),
            addresses: BTreeMap::new(),
            defective: BTreeSet::new(),
            flashing: BTreeSet::new(),
            renamed: BTreeMap::new(),
            active: false,
            outdated: false,
        }
    }
}

/// Left, top, right, bottom.
pub type Rect = (f64, f64, f64, f64);

/// The area that two rectangles share.
pub fn shared_area(a: Rect, b: Rect) -> f64 {
    let (w, h) = (a.2.min(b.2) - a.0.max(b.0), a.3.min(b.3) - a.1.max(b.1));
    w.max(0.0) * h.max(0.0)
}

/// The places for the addresses of a port, `w` × `h`, near its label (or the point where the
/// label would be), each with what it costs: the nearest first, better if it touches the label.
/// The order counts where two are worth the same: under the port, then over it.
pub fn places_near(port: Rect, (w, h): (f64, f64)) -> Vec<((f64, f64), f64)> {
    let c = ((port.0 + port.2) / 2.0, (port.1 + port.3) / 2.0);
    // at this distance the two labels touch: one beside the other, or one under the other
    let (dx, dy) = ((port.2 - port.0 + w) / 2.0, (port.3 - port.1 + h) / 2.0);
    let ys = [
        1.0, -1.0, 0.0, 0.5, -0.5, 1.5, -1.5, 2.0, -2.0, 3.0, -3.0, 4.0, -4.0,
    ];
    let xs = [
        0.0, 0.25, -0.25, 0.5, -0.5, 0.75, -0.75, 1.0, -1.0, 1.5, -1.5, 2.0, -2.0,
    ];
    let each = ys.iter().flat_map(|y| xs.iter().map(move |x| (x, y)));
    each.map(|(x, y)| {
        let (x, y): (f64, f64) = (x * dx, y * dy);
        let gap = (x.abs() - dx).max(0.0).hypot((y.abs() - dy).max(0.0));
        ((c.0 + x, c.1 + y), 3.0 * gap + x.hypot(y))
    })
    .collect()
}

fn dist2(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)
}

/// Distance from `p` to the segment `a`–`b`.
pub fn segment_distance(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
    };
    dist2(p, (a.0 + t * dx, a.1 + t * dy)).sqrt()
}

/// How far the border of a box is from a point in it (`from`, seen from its middle), going in a
/// direction `(dx, dy)` of length 1.
fn to_the_border(from: (f64, f64), (dx, dy): (f64, f64)) -> f64 {
    let side = |p: f64, d: f64| {
        if d == 0.0 {
            f64::INFINITY
        } else {
            (HALF * d.signum() - p) / d
        }
    };
    let far = side(from.0, dx).min(side(from.1, dy));
    let (x, y) = (from.0 + far * dx, from.1 + far * dy);
    let straight = HALF - CORNER;
    if x.abs() <= straight || y.abs() <= straight {
        return far;
    }
    // out through a corner: where the line meets its circle
    let (cx, cy) = (
        from.0 - straight * x.signum(),
        from.1 - straight * y.signum(),
    );
    let along = cx * dx + cy * dy;
    let within = CORNER * CORNER - cx * cx - cy * cy;
    (along * along + within).max(0.0).sqrt() - along
}

/// The line a cable is drawn along, from its left end to its right one.
#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    pub points: Vec<(f64, f64)>,
    /// How much of it the components cover, at the left end and at the right one.
    covered: (f64, f64),
}

impl Path {
    /// A loop from the top of a component back to it, wider than the `under` ones under it.
    fn over((x, y): (f64, f64), under: f64) -> Path {
        let foot = (10.0 + 9.0 * under).min(HALF - 2.0);
        let (wide, high) = (48.0 + 18.0 * under, 60.0 + 26.0 * under);
        let point = |i: u32| {
            let t = f64::from(i) / 24.0;
            let (near, far) = ((1.0 - t).powi(3), t.powi(3));
            let (up, down) = (3.0 * (1.0 - t).powi(2) * t, 3.0 * (1.0 - t) * t.powi(2));
            (
                x + (far - near) * foot + (down - up) * wide,
                y - HALF - (up + down) * high,
            )
        };
        Path {
            points: (0..=24).map(point).collect(),
            covered: (0.0, 0.0),
        }
    }

    fn steps(&self) -> impl Iterator<Item = ((f64, f64), (f64, f64))> + '_ {
        self.points.windows(2).map(|w| (w[0], w[1]))
    }

    pub fn length(&self) -> f64 {
        self.steps().map(|(a, b)| dist2(a, b).sqrt()).sum()
    }

    /// The point at a distance from the beginning, along the line (and past its end).
    fn at(&self, mut far: f64) -> (f64, f64) {
        let mut to = self.points[0];
        let mut steps = self.steps().peekable();
        while let Some((a, b)) = steps.next() {
            let l = dist2(a, b).sqrt().max(1e-9);
            if far <= l || steps.peek().is_none() {
                to = (a.0 + (b.0 - a.0) * far / l, a.1 + (b.1 - a.1) * far / l);
                break;
            }
            far -= l;
        }
        to
    }

    fn covered(&self, left: bool) -> f64 {
        if left {
            self.covered.0
        } else {
            self.covered.1
        }
    }

    /// The point at a distance from the border of the component at one end.
    pub fn near(&self, left: bool, far: f64) -> (f64, f64) {
        let far = self.covered(left) + far;
        self.at(if left { far } else { self.length() - far })
    }

    /// From the border of the component at one end to the middle.
    pub fn half(&self, left: bool) -> f64 {
        self.length() / 2.0 - self.covered(left)
    }

    /// The direction of the line at a distance from the border of the component at one end, going
    /// away from it, of length 1.
    pub fn direction(&self, left: bool, far: f64) -> (f64, f64) {
        let (a, b) = (self.near(left, far), self.near(left, far + 1.0));
        let far = dist2(a, b).sqrt().max(1e-9);
        ((b.0 - a.0) / far, (b.1 - a.1) / far)
    }

    /// The point in the middle, or `aside` of it along the line.
    pub fn middle(&self, aside: f64) -> (f64, f64) {
        self.at(self.length() / 2.0 + aside)
    }

    pub fn distance(&self, p: (f64, f64)) -> f64 {
        let each = self.steps().map(|(a, b)| segment_distance(p, a, b));
        each.fold(f64::INFINITY, f64::min)
    }
}

/// The two components a cable joins, whichever way it was connected.
fn joined(c: &SceneCable) -> (&str, &str) {
    let (l, r) = (c.left.0.as_str(), c.right.0.as_str());
    (l.min(r), l.max(r))
}

impl Model {
    /// The renamings that this scene shows: the old names, with the new ones. (Not one that is
    /// going to be refused, where the new name is of another.)
    pub fn renamings(&self, scene: &Scene) -> BTreeMap<String, String> {
        let nodes = scene.nodes.iter().map(|n| &n.name);
        let there: BTreeSet<&String> = nodes.chain(scene.cables.iter().map(|c| &c.name)).collect();
        let done = |(new, old): &(&String, &String)| there.contains(new) && !there.contains(old);
        let all = self.renamed.iter().filter(done);
        all.map(|(new, old)| (old.clone(), new.clone())).collect()
    }

    /// Take a new scene: states, labels, cables and addresses are replaced. A component takes
    /// its saved position (every move is saved in the core's layout at once), else keeps the
    /// one it has on the canvas (placed by Graphviz, which is not saved until the user changes
    /// something), else waits for placement. Gone components leave the selection. Another
    /// project (`fresh`) forgets what the canvas had.
    pub fn apply(&mut self, scene: &Scene, fresh: bool) {
        let drawn = self.shape();
        let saved = scene.layout.as_ref().map(|l| &l.nodes);
        let old: HashMap<String, (f64, f64)> = if fresh {
            HashMap::new()
        } else {
            self.nodes
                .iter()
                .filter(|n| n.placed)
                .map(|n| (n.name.clone(), n.pos))
                .collect()
        };
        self.nodes = scene
            .nodes
            .iter()
            .map(|n| {
                let pos = saved
                    .and_then(|s| s.get(&n.name).copied())
                    .or_else(|| old.get(&n.name).copied())
                    .or_else(|| self.renamed.get(&n.name).and_then(|o| old.get(o).copied()));
                VNode {
                    name: n.name.clone(),
                    kind: n.kind,
                    state: n.state,
                    ever_started: n.ever_started,
                    label: n.label.clone(),
                    ports: n.ports.clone(),
                    pos: pos.unwrap_or((0.0, 0.0)),
                    placed: pos.is_some(),
                    chosen: saved.is_some_and(|s| s.contains_key(&n.name)),
                }
            })
            .collect();
        self.cables = scene.cables.clone();
        self.outdated = !fresh && (self.outdated || drawn != self.shape());
        self.addresses = scene.addresses.clone();
        self.defective = scene.defective.clone();
        self.active = scene.active;
        if let Some(l) = &scene.layout {
            if fresh {
                self.labels = l.labels;
            }
        } else if fresh {
            self.labels = Labels::default();
        }
        // what is selected has the names of this scene
        let names = self.renamings(scene);
        let now = |name: String| names.get(&name).cloned().unwrap_or(name);
        let selection = std::mem::take(&mut self.selection);
        self.selection = selection.into_iter().map(now).collect();
        self.selected_cable = self.selected_cable.take().map(now);
        let names: BTreeSet<&str> = self.nodes.iter().map(|n| n.name.as_str()).collect();
        let cables: BTreeSet<&str> = self.cables.iter().map(|c| c.name.as_str()).collect();
        // a renaming the scene shows is done
        self.renamed
            .retain(|new, _| !names.contains(new.as_str()) && !cables.contains(new.as_str()));
        // the new name of a renaming under way stays selected: a scene read before the
        // renaming does not know it yet
        let renamed = &self.renamed;
        self.selection
            .retain(|s| names.contains(s.as_str()) || renamed.contains_key(s));
        if let Some(c) = &self.selected_cable {
            if !cables.contains(c.as_str()) && !self.renamed.contains_key(c) {
                self.selected_cable = None;
            }
        }
    }

    pub fn node(&self, name: &str) -> Option<&VNode> {
        self.nodes.iter().find(|n| n.name == name)
    }

    /// Is this component drawn, perhaps still with the name it is losing?
    pub fn shows(&self, name: &str) -> bool {
        let old = self.renamed.get(name).map_or(name, String::as_str);
        self.node(name).or_else(|| self.node(old)).is_some()
    }

    /// Is there a component of this name, or will a scene show it in a moment (just added, or
    /// being renamed)?
    pub fn expects(&self, name: &str) -> bool {
        self.node(name).is_some() || self.renamed.contains_key(name)
    }

    /// The ports of a component that no cable uses (`wiring::free_ports`).
    pub fn free_ports(&self, name: &str) -> Vec<String> {
        let Some(n) = self.node(name) else {
            return vec![];
        };
        n.ports
            .iter()
            .filter(|p| {
                !self.cables.iter().any(|c| {
                    (c.left.0 == name && &c.left.1 == *p) || (c.right.0 == name && &c.right.1 == *p)
                })
            })
            .cloned()
            .collect()
    }

    /// The oracle's `suggestedName`: the prefix and the first number no component (node or
    /// cable) uses.
    pub fn suggest_name(&self, prefix: &str) -> String {
        (1..)
            .map(|k| format!("{prefix}{k}"))
            .find(|n| {
                !self.nodes.iter().any(|x| &x.name == n)
                    && !self.cables.iter().any(|x| &x.name == n)
            })
            .unwrap_or_default()
    }

    /// What Graphviz draws of the network: its components, and which cables join them.
    fn shape(&self) -> (BTreeSet<String>, Vec<(String, String)>) {
        let nodes = self.nodes.iter().map(|n| n.name.clone()).collect();
        let ends = |c: &SceneCable| (c.left.0.clone(), c.right.0.clone());
        let mut cables: Vec<_> = self.cables.iter().map(ends).collect();
        cables.sort();
        (nodes, cables)
    }

    /// Is Graphviz needed? Some component has no position, or those which have Graphviz's
    /// would have another one now (a script adds a component, then another, then the cables:
    /// placed each in its turn, they would be all in a row).
    pub fn to_place(&self) -> bool {
        let wants = |n: &VNode| !n.placed || (self.outdated && !n.chosen);
        self.nodes.iter().any(wants)
    }

    /// Place components from Graphviz's positions (`dot::layout`): every component when
    /// `all` (auto-arrange), else only those that nobody put in their place, the drawing then
    /// put to the right of the others. Graphviz's spacing is scaled up to [`SPACING`].
    /// Components Graphviz says nothing about are put in a row.
    pub fn place(&mut self, dot: &HashMap<String, (f64, f64)>, all: bool) {
        self.outdated = false;
        let targets: Vec<usize> = (0..self.nodes.len())
            .filter(|i| all || !self.nodes[*i].chosen)
            .collect();
        if !all {
            // (the bounds below are those of the others)
            for i in &targets {
                self.nodes[*i].placed = false;
            }
        }
        if targets.is_empty() {
            return;
        }
        let pts: Vec<(f64, f64)> = targets
            .iter()
            .filter_map(|i| dot.get(&self.nodes[*i].name).copied())
            .collect();
        let mut min = f64::INFINITY;
        for (i, a) in pts.iter().enumerate() {
            for b in &pts[i + 1..] {
                min = min.min(dist2(*a, *b).sqrt());
            }
        }
        let scale = if min.is_finite() && min > 0.0 {
            (SPACING / min).clamp(1.0, 6.0)
        } else {
            1.0
        };
        let (x0, y0) = pts
            .iter()
            .fold((f64::INFINITY, f64::INFINITY), |(x, y), p| {
                (x.min(p.0), y.min(p.1))
            });
        let (x0, y0) = if x0.is_finite() { (x0, y0) } else { (0.0, 0.0) };
        // where the new drawing starts
        let origin = if all {
            (0.0, 0.0)
        } else {
            match self.placed_bounds() {
                Some((_, top, right, _)) => (right + SPACING, top),
                None => (0.0, 0.0),
            }
        };
        let mut row = 0.0;
        let bottom = pts.iter().map(|p| (p.1 - y0) * scale).fold(0.0, f64::max);
        for i in targets {
            let n = &mut self.nodes[i];
            n.pos = match dot.get(&n.name) {
                Some(p) => (
                    snap_grid(origin.0 + (p.0 - x0) * scale),
                    snap_grid(origin.1 + (p.1 - y0) * scale),
                ),
                None => {
                    row += 1.0;
                    (
                        origin.0 + (row - 1.0) * SPACING,
                        origin.1 + bottom + SPACING,
                    )
                }
            };
            n.placed = true;
        }
    }

    /// The positions of every component (what is written to `layout.json`).
    pub fn positions(&self) -> Vec<(String, f64, f64)> {
        self.nodes
            .iter()
            .filter(|n| n.placed)
            .map(|n| (n.name.clone(), n.pos.0, n.pos.1))
            .collect()
    }

    // ---- geometry ------------------------------------------------------------------------

    pub fn to_screen(&self, p: (f64, f64)) -> (f64, f64) {
        (p.0 * self.zoom + self.pan.0, p.1 * self.zoom + self.pan.1)
    }

    pub fn to_world(&self, s: (f64, f64)) -> (f64, f64) {
        (
            (s.0 - self.pan.0) / self.zoom,
            (s.1 - self.pan.1) / self.zoom,
        )
    }

    /// The box of a component (icon and name), in world units.
    pub fn node_box(n: &VNode) -> (f64, f64, f64, f64) {
        (
            n.pos.0 - HALF - 6.0,
            n.pos.1 - HALF,
            n.pos.0 + HALF + 6.0,
            n.pos.1 + HALF + TEXT_BELOW,
        )
    }

    fn bounds_of<'a>(it: impl Iterator<Item = &'a VNode>) -> Option<(f64, f64, f64, f64)> {
        it.map(Model::node_box)
            .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
    }

    /// Left, top, right, bottom of everything placed.
    pub fn placed_bounds(&self) -> Option<(f64, f64, f64, f64)> {
        let nodes = Model::bounds_of(self.nodes.iter().filter(|n| n.placed))?;
        // a loop goes out of its component
        let loops = self.cables.iter().filter(|c| c.left.0 == c.right.0);
        let points = loops.filter_map(|c| self.cable_path(c));
        let points = points.flat_map(|p| p.points);
        Some(points.fold(nodes, |b, p| {
            (b.0.min(p.0), b.1.min(p.1), b.2.max(p.0), b.3.max(p.1))
        }))
    }

    /// The box of what is selected: components, or the middle of a cable.
    pub fn selected_box(&self) -> Option<(f64, f64, f64, f64)> {
        let selected = self.selected_cable.as_ref();
        let cable = self.cables.iter().find(|c| Some(&c.name) == selected);
        let middle = cable
            .and_then(|c| self.cable_path(c))
            .map(|p| p.middle(0.0));
        let around = |(x, y): (f64, f64)| (x - GRID, y - GRID, x + GRID, y + GRID);
        let nodes = self.nodes.iter().filter(|n| n.placed);
        let nodes = nodes.filter(|n| self.selection.contains(&n.name));
        middle.map(around).or_else(|| Model::bounds_of(nodes))
    }

    /// Is all of this component in an area of this size?
    pub fn in_sight(&self, n: &VNode, (width, height): (f64, f64)) -> bool {
        let b = Model::node_box(n);
        let ((l, t), (r, b)) = (self.to_screen((b.0, b.1)), self.to_screen((b.2, b.3)));
        l >= 0.0 && t >= 0.0 && r <= width && b <= height
    }

    /// The topmost component under a world point.
    pub fn node_at(&self, p: (f64, f64)) -> Option<&str> {
        self.nodes
            .iter()
            .rev()
            .filter(|n| n.placed)
            .find(|n| {
                let b = Model::node_box(n);
                p.0 >= b.0 && p.0 <= b.2 && p.1 >= b.1 && p.1 <= b.3
            })
            .map(|n| n.name.as_str())
    }

    /// The line along which a cable is drawn, when both components are placed: straight between
    /// them, beside the other cables of the same two; a loop when it joins two ports of one.
    pub fn cable_path(&self, c: &SceneCable) -> Option<Path> {
        let a = self.node(&c.left.0).filter(|n| n.placed)?.pos;
        let b = self.node(&c.right.0).filter(|n| n.placed)?.pos;
        let ends = joined(c);
        let group = self.cables.iter().filter(|x| joined(x) == ends);
        let (mut many, mut place) = (0.0, 0.0);
        for x in group {
            if x.name == c.name {
                place = many;
            }
            many += 1.0;
        }
        if ends.0 == ends.1 {
            return Some(Path::over(a, place));
        }
        let far = dist2(a, b).sqrt();
        if far < 1.0 {
            return None;
        }
        // side by side, all in front of the components
        let gap = BESIDE.min(2.0 * (HALF - 8.0) / f64::max(many - 1.0, 1.0));
        let aside = (place - (f64::max(many, 1.0) - 1.0) / 2.0) * gap;
        // on the same side, whichever way each was connected
        let k = if c.left.0 == ends.0 { aside } else { -aside } / far;
        let (dx, dy) = ((a.1 - b.1) * k, (b.0 - a.0) * k);
        let to = ((b.0 - a.0) / far, (b.1 - a.1) / far);
        Some(Path {
            points: vec![(a.0 + dx, a.1 + dy), (b.0 + dx, b.1 + dy)],
            covered: (
                to_the_border((dx, dy), to),
                to_the_border((dx, dy), (-to.0, -to.1)),
            ),
        })
    }

    /// The LEDs of a cable: at its left end, at its right end.
    pub fn leds(&self, c: &SceneCable) -> (Led, Led) {
        let cable_bad = self.defective.contains(&(c.name.clone(), String::new()));
        let end = |(n, p): &(String, String)| {
            let (state, ran) = self
                .node(n)
                .map(|x| (x.state, x.ever_started))
                .unwrap_or((DevState::NoDevice, false));
            led(
                state,
                ran,
                c,
                self.defective.contains(&(n.clone(), p.clone())),
                cable_bad,
            )
        };
        (end(&c.left), end(&c.right))
    }

    /// The cable nearest to a world point, within `pixels` on the screen (the last drawn, at
    /// the same distance).
    pub fn cable_at(&self, p: (f64, f64), pixels: f64) -> Option<&str> {
        let tol = pixels / self.zoom;
        self.cables
            .iter()
            .rev()
            .filter_map(|c| {
                let d = self.cable_path(c)?.distance(p);
                (d <= tol).then_some((d, c.name.as_str()))
            })
            .min_by(|x, y| x.0.total_cmp(&y.0))
            .map(|(_, n)| n)
    }

    /// The components whose centre is inside the rectangle of two world corners.
    pub fn in_rect(&self, a: (f64, f64), b: (f64, f64)) -> BTreeSet<String> {
        let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
        let (y0, y1) = (a.1.min(b.1), a.1.max(b.1));
        self.nodes
            .iter()
            .filter(|n| n.placed && (x0..=x1).contains(&n.pos.0) && (y0..=y1).contains(&n.pos.1))
            .map(|n| n.name.clone())
            .collect()
    }

    // ---- view ------------------------------------------------------------------------------

    /// Zoom by `factor`, the world point under `screen` staying there.
    pub fn zoom_at(&mut self, factor: f64, screen: (f64, f64)) {
        let w = self.to_world(screen);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.pan = (screen.0 - w.0 * self.zoom, screen.1 - w.1 * self.zoom);
    }

    /// Show everything in a `width`×`height` area (at most at 100 %).
    pub fn fit(&mut self, width: f64, height: f64) {
        let Some((l, t, r, b)) = self.placed_bounds() else {
            self.zoom = 1.0;
            self.pan = (width / 2.0, height / 2.0);
            return;
        };
        let margin = 40.0;
        let (w, h) = ((r - l).max(1.0), (b - t).max(1.0));
        self.zoom = ((width - 2.0 * margin) / w)
            .min((height - 2.0 * margin) / h)
            .clamp(MIN_ZOOM, 1.0);
        self.center_on(((l + r) / 2.0, (t + b) / 2.0), width, height);
    }

    pub fn center_on(&mut self, world: (f64, f64), width: f64, height: f64) {
        self.pan = (
            width / 2.0 - world.0 * self.zoom,
            height / 2.0 - world.1 * self.zoom,
        );
    }

    /// The view as `layout.json` keeps it: zoom and the world point at the centre.
    pub fn view(&self, width: f64, height: f64) -> View {
        let c = self.to_world((width / 2.0, height / 2.0));
        View {
            zoom: self.zoom,
            cx: c.0,
            cy: c.1,
        }
    }

    pub fn set_view(&mut self, v: View, width: f64, height: f64) {
        self.zoom = v.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        self.center_on((v.cx, v.cy), width, height);
    }

    // ---- moving ---------------------------------------------------------------------------

    /// Where the selection goes when the grabbed component, which was at `start`, is dragged
    /// to `wanted`: aligned on another component's axis when it comes close (with the guides
    /// to show), else on the grid; `snap` off keeps `wanted`. Returns the new position of the
    /// grabbed component.
    pub fn snap(
        &self,
        moving: &BTreeSet<String>,
        wanted: (f64, f64),
        snap: bool,
    ) -> ((f64, f64), Vec<Guide>) {
        if !snap {
            return (wanted, vec![]);
        }
        let tol = SNAP_PX / self.zoom;
        let others = self
            .nodes
            .iter()
            .filter(|n| n.placed && !moving.contains(&n.name));
        let (mut bx, mut by): (Option<f64>, Option<f64>) = (None, None);
        for n in others {
            if (n.pos.0 - wanted.0).abs() <= tol
                && bx.is_none_or(|x| (n.pos.0 - wanted.0).abs() < (x - wanted.0).abs())
            {
                bx = Some(n.pos.0);
            }
            if (n.pos.1 - wanted.1).abs() <= tol
                && by.is_none_or(|y| (n.pos.1 - wanted.1).abs() < (y - wanted.1).abs())
            {
                by = Some(n.pos.1);
            }
        }
        let mut guides = vec![];
        let x = match bx {
            Some(x) => {
                guides.push(Guide::X(x));
                x
            }
            None => snap_grid(wanted.0),
        };
        let y = match by {
            Some(y) => {
                guides.push(Guide::Y(y));
                y
            }
            None => snap_grid(wanted.1),
        };
        ((x, y), guides)
    }

    /// Move the components of `starts` (name → position before the drag) by `delta`.
    pub fn move_from(&mut self, starts: &BTreeMap<String, (f64, f64)>, delta: (f64, f64)) {
        for n in &mut self.nodes {
            if let Some(s) = starts.get(&n.name) {
                n.pos = (s.0 + delta.0, s.1 + delta.1);
                n.placed = true;
            }
        }
    }

    pub fn starts(&self, names: &BTreeSet<String>) -> BTreeMap<String, (f64, f64)> {
        self.nodes
            .iter()
            .filter(|n| names.contains(&n.name))
            .map(|n| (n.name.clone(), n.pos))
            .collect()
    }
}

pub fn snap_grid(v: f64) -> f64 {
    (v / GRID).round() * GRID
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::SceneNode;
    use marionnet_core::layout::Layout;

    fn scene(names: &[&str]) -> Scene {
        Scene {
            active: true,
            nodes: names
                .iter()
                .map(|n| SceneNode {
                    name: n.to_string(),
                    kind: Kind::Switch,
                    state: DevState::Off,
                    ever_started: false,
                    label: String::new(),
                    ports: (1..=4).map(|i| format!("port{i}")).collect(),
                })
                .collect(),
            ..Scene::default()
        }
    }

    fn cable(name: &str, a: &str, b: &str) -> SceneCable {
        SceneCable {
            name: name.into(),
            crossover: false,
            left: (a.into(), "port1".into()),
            right: (b.into(), "port1".into()),
            state: DevState::Off,
            connected: true,
            alive: 1,
            correct: true,
            label: String::new(),
        }
    }

    /// The components without a place.
    fn waiting(m: &Model) -> Vec<&str> {
        let nodes = m.nodes.iter().filter(|n| !n.placed);
        nodes.map(|n| n.name.as_str()).collect()
    }

    #[test]
    fn saved_positions_are_taken_and_the_rest_waits_for_placement() {
        let mut s = scene(&["a", "b"]);
        let mut l = Layout::default();
        l.set_position("a", 100.0, 50.0);
        l.set_position("ghost", 1.0, 1.0);
        s.layout = Some(l);
        let mut m = Model::default();
        m.apply(&s, true);
        assert_eq!(m.node("a").unwrap().pos, (100.0, 50.0));
        assert_eq!(waiting(&m), ["b"]);
    }

    #[test]
    fn a_new_scene_keeps_the_positions_on_the_canvas() {
        let mut m = Model::default();
        m.apply(&scene(&["a"]), true);
        m.place(&HashMap::from([("a".into(), (5.0, 5.0))]), false);
        m.nodes[0].pos = (300.0, 200.0);
        m.selection.insert("a".into());
        m.apply(&scene(&["a", "b"]), false);
        assert_eq!(m.node("a").unwrap().pos, (300.0, 200.0));
        assert!(m.selection.contains("a"));
        m.apply(&scene(&["b"]), false);
        assert!(m.selection.is_empty());
        // another project: everything is placed again
        m.apply(&scene(&["b"]), true);
        assert_eq!(waiting(&m), ["b"]);
    }

    #[test]
    fn graphviz_positions_are_spread_and_new_ones_go_beside() {
        let mut m = Model::default();
        m.apply(&scene(&["a", "b", "c"]), true);
        let dot = HashMap::from([
            ("a".to_string(), (10.0, 10.0)),
            ("b".to_string(), (40.0, 10.0)),
            ("c".to_string(), (10.0, 60.0)),
        ]);
        m.place(&dot, true);
        let (a, b) = (m.node("a").unwrap().pos, m.node("b").unwrap().pos);
        assert!(dist2(a, b).sqrt() >= SPACING - GRID);
        assert!(waiting(&m).is_empty() && !m.to_place());
        let right = m.placed_bounds().unwrap().2;
        // (an arrangement is saved)
        let mut l = Layout::default();
        for (n, x, y) in m.positions() {
            l.set_position(&n, x, y);
        }
        let mut s = scene(&["a", "b", "c", "d"]);
        s.layout = Some(l);
        m.apply(&s, false);
        m.place(&HashMap::from([("d".to_string(), (0.0, 0.0))]), false);
        assert!(m.node("d").unwrap().pos.0 > right);
        assert_eq!((m.node("a").unwrap().pos, m.node("b").unwrap().pos), (a, b));
        // auto-arrange moves everything back to Graphviz's drawing
        m.place(&dot, true);
        assert_eq!(m.node("a").unwrap().pos, (0.0, 0.0));
    }

    /// A script adds one component after the other, then the cables, while the window looks:
    /// the drawing is Graphviz's of the whole network, not a row in the order of the commands.
    #[test]
    fn what_nobody_put_in_its_place_is_drawn_again_with_the_network() {
        let dot = |at: &[(&str, f64, f64)]| -> HashMap<String, (f64, f64)> {
            let place = |p: &(&str, f64, f64)| (p.0.to_string(), (p.1, p.2));
            at.iter().map(place).collect()
        };
        let at = |m: &Model, n: &str| m.node(n).unwrap().pos;
        let mut m = Model::default();
        m.apply(&scene(&["a"]), true);
        m.place(&dot(&[("a", 0.0, 0.0)]), false);
        let mut s = scene(&["a", "b"]);
        m.apply(&s, false);
        assert!(m.to_place());
        m.place(&dot(&[("a", 0.0, 0.0), ("b", 200.0, 0.0)]), false);
        assert!(at(&m, "b").0 > 0.0 && at(&m, "b").1 == 0.0);
        // the same network, in another state: nothing to do
        s.nodes[0].state = DevState::On;
        m.apply(&s, false);
        assert!(!m.to_place());
        // a cable between them: one over the other
        s.cables.push(cable("c1", "a", "b"));
        m.apply(&s, false);
        assert!(m.to_place());
        m.place(&dot(&[("a", 0.0, 0.0), ("b", 0.0, 200.0)]), false);
        assert!(at(&m, "b").0 == 0.0 && at(&m, "b").1 > 0.0);
        assert!(!m.to_place());

        // the user puts them somewhere: they stay there, and what comes is drawn beside
        let mut l = Layout::default();
        l.set_position("a", 40.0, 80.0);
        l.set_position("b", 90.0, 300.0);
        let mut s = scene(&["a", "b", "c", "d"]);
        s.layout = Some(l);
        m.apply(&s, false);
        assert_eq!(waiting(&m), ["c", "d"]);
        let four = [("a", 0.0, 0.0), ("b", 0.0, 200.0), ("c", 200.0, 0.0)];
        let mut four = four.to_vec();
        four.push(("d", 400.0, 0.0));
        m.place(&dot(&four), false);
        assert_eq!((at(&m, "a"), at(&m, "b")), ((40.0, 80.0), (90.0, 300.0)));
        assert!(at(&m, "c").0 > 90.0 && at(&m, "c").1 == at(&m, "d").1);
        s.cables.push(cable("c1", "c", "d"));
        m.apply(&s, false);
        assert!(m.to_place());
        four[3] = ("d", 200.0, 200.0);
        m.place(&dot(&four), false);
        assert_eq!((at(&m, "a"), at(&m, "b")), ((40.0, 80.0), (90.0, 300.0)));
        assert!(at(&m, "c").0 == at(&m, "d").0 && at(&m, "c").1 < at(&m, "d").1);
    }

    #[test]
    fn unknown_to_graphviz_still_gets_a_place() {
        let mut m = Model::default();
        m.apply(&scene(&["a", "b"]), true);
        m.place(&HashMap::new(), false);
        assert!(waiting(&m).is_empty() && !m.to_place());
        assert_ne!(m.node("a").unwrap().pos, m.node("b").unwrap().pos);
    }

    #[test]
    fn hit_testing_nodes_cables_and_rectangles() {
        let mut m = Model::default();
        let mut s = scene(&["a", "b"]);
        s.cables.push(cable("c1", "a", "b"));
        m.apply(&s, true);
        m.nodes[0].pos = (0.0, 0.0);
        m.nodes[1].pos = (200.0, 0.0);
        m.nodes.iter_mut().for_each(|n| n.placed = true);
        assert_eq!(m.node_at((5.0, 5.0)), Some("a"));
        assert_eq!(m.node_at((5.0, HALF + 20.0)), Some("a")); // the name
        assert_eq!(m.node_at((100.0, 0.0)), None);
        assert_eq!(m.cable_at((100.0, 3.0), 5.0), Some("c1"));
        assert_eq!(m.cable_at((100.0, 30.0), 5.0), None);
        m.zoom = 0.1; // 5 px are 50 world units
        assert_eq!(m.cable_at((100.0, 30.0), 5.0), Some("c1"));
        let r = m.in_rect((-10.0, -10.0), (50.0, 50.0));
        assert_eq!(r.into_iter().collect::<Vec<_>>(), vec!["a".to_string()]);
    }

    #[test]
    fn cables_of_the_same_components_are_apart() {
        for (many, at) in [(2, (160.0, 0.0)), (3, (0.0, -160.0)), (8, (120.0, 120.0))] {
            let mut s = scene(&["a", "b"]);
            for i in 1..=many {
                // connected from one end or from the other
                let (l, r) = if i % 2 == 0 { ("a", "b") } else { ("b", "a") };
                s.cables.push(cable(&format!("c{i}"), l, r));
            }
            let mut m = Model::default();
            m.apply(&s, true);
            m.nodes[1].pos = at;
            m.nodes.iter_mut().for_each(|n| n.placed = true);
            let paths: Vec<Path> = m.cables.iter().filter_map(|c| m.cable_path(c)).collect();
            assert_eq!(paths.len(), many);
            for (i, p) in paths.iter().enumerate() {
                // each is found where it is drawn, and its ends are in front of the components
                let name = m.cables[i].name.as_str();
                assert_eq!(m.cable_at(p.middle(0.0), 5.0), Some(name));
                for (j, q) in paths.iter().enumerate().filter(|(j, _)| *j != i) {
                    assert!(q.distance(p.middle(0.0)) > 6.0, "{i} and {j} of {many}");
                }
                for (n, end) in [(&m.cables[i].left.0, 0), (&m.cables[i].right.0, 1)] {
                    let far = dist2(m.node(n).unwrap().pos, p.points[end]).sqrt();
                    assert!(far < HALF, "{far}");
                }
            }
        }
    }

    #[test]
    fn a_cable_is_measured_from_the_border_of_its_components_in_every_direction() {
        // how far out of a box with round corners a point is
        let out = |(x, y): (f64, f64)| {
            let (x, y) = (x.abs() - HALF + CORNER, y.abs() - HALF + CORNER);
            x.max(0.0).hypot(y.max(0.0)) + x.max(y).min(0.0) - CORNER
        };
        for (many, turn) in [1, 2, 8]
            .into_iter()
            .flat_map(|n| (0..72).map(move |t| (n, t)))
        {
            let mut s = scene(&["a", "b"]);
            for i in 1..=many {
                s.cables.push(cable(&format!("c{i}"), "a", "b"));
            }
            let mut m = Model::default();
            m.apply(&s, true);
            let angle = f64::from(turn) * std::f64::consts::PI / 36.0;
            let b = (200.0 * angle.cos(), 200.0 * angle.sin());
            m.nodes[1].pos = b;
            m.nodes.iter_mut().for_each(|n| n.placed = true);
            for path in m.cables.iter().filter_map(|c| m.cable_path(c)) {
                for (left, at) in [(true, (0.0, 0.0)), (false, b)] {
                    let far = |d: f64| {
                        let p = path.near(left, d);
                        out((p.0 - at.0, p.1 - at.1))
                    };
                    assert!(far(0.0).abs() < 1e-6, "{many}, {turn}: {}", far(0.0));
                    assert!(far(-1.0) < 0.0 && far(9.0) > 0.0, "{many}, {turn}");
                }
            }
        }
    }

    #[test]
    fn a_cable_between_two_ports_of_a_component_is_a_loop_over_it() {
        let mut s = scene(&["a", "b"]);
        s.cables.push(cable("x1", "a", "a"));
        s.cables.push(cable("x2", "a", "a"));
        let mut m = Model::default();
        m.apply(&s, true);
        m.nodes[1].pos = (200.0, 0.0);
        m.nodes.iter_mut().for_each(|n| n.placed = true);
        for c in &m.cables {
            let top = m.cable_path(c).unwrap().middle(0.0);
            assert!(top.1 < -HALF - 30.0 && m.node_at(top).is_none(), "{top:?}");
            assert_eq!(m.cable_at(top, 5.0), Some(c.name.as_str()));
            assert!(m.placed_bounds().unwrap().1 <= top.1);
        }
    }

    #[test]
    fn the_nearest_places_for_the_addresses_touch_the_name_of_the_port() {
        let port = (85.0, 90.0, 115.0, 100.0);
        let places = places_near(port, (60.0, 20.0));
        let touches = |(x, y): (f64, f64)| {
            let r = (x - 31.0, y - 11.0, x + 31.0, y + 11.0);
            shared_area(r, port) > 0.0
        };
        // under it, then over it
        let cost = |at: (f64, f64)| places.iter().find(|p| p.0 == at).unwrap().1;
        assert_eq!(cost((100.0, 110.0)), 15.0);
        assert_eq!(cost((100.0, 80.0)), 15.0);
        // the ones that touch it cost less than the ones as far that do not
        for ((x, y), cost) in &places {
            let far = (x - 100.0).hypot(y - 95.0);
            assert_eq!(*cost == far, touches((*x, *y)), "{x}, {y}: {cost}");
        }
    }

    #[test]
    fn leds_follow_states_plugging_and_defects() {
        let mut c = cable("c", "a", "b");
        assert_eq!(led(DevState::NoDevice, false, &c, false, false), Led::Dark);
        assert_eq!(led(DevState::Off, false, &c, false, false), Led::Dark);
        // stopped after a run: a guest has no device again, a switch keeps it
        assert_eq!(led(DevState::NoDevice, true, &c, false, false), Led::Red);
        assert_eq!(led(DevState::Off, true, &c, false, false), Led::Red);
        assert_eq!(led(DevState::On, true, &c, false, false), Led::Red); // the cable is not up
        c.state = DevState::On;
        assert_eq!(led(DevState::On, true, &c, false, false), Led::Green);
        assert_eq!(led(DevState::On, true, &c, true, false), Led::Amber);
        assert_eq!(led(DevState::On, true, &c, false, true), Led::Amber);
        assert_eq!(led(DevState::Sleeping, true, &c, false, false), Led::Red);
        c.connected = false;
        assert_eq!(led(DevState::On, true, &c, false, false), Led::Red);
        c.connected = true;
        c.correct = false;
        assert_eq!(led(DevState::On, true, &c, false, false), Led::Dark);
        // through the model: each end its own port
        let mut s = scene(&["a", "b"]);
        let mut k = cable("k", "a", "b");
        k.state = DevState::On;
        s.cables.push(k.clone());
        s.nodes[0].state = DevState::On;
        s.defective.insert(("b".into(), "port1".into()));
        s.nodes[1].state = DevState::On;
        let mut m = Model::default();
        m.apply(&s, true);
        assert_eq!(m.leds(&k), (Led::Green, Led::Amber));
    }

    #[test]
    fn a_renamed_component_keeps_its_place() {
        let mut m = Model::default();
        m.apply(&scene(&["a", "b"]), true);
        m.place(
            &HashMap::from([("a".into(), (0.0, 0.0)), ("b".into(), (40.0, 0.0))]),
            false,
        );
        let at = m.node("a").unwrap().pos;
        m.renamed.insert("z".into(), "a".into());
        // a scene read before the renaming: the new name stays selected
        m.selection = BTreeSet::from(["z".to_string()]);
        m.apply(&scene(&["a", "b"]), false);
        assert!(m.selection.contains("z"));
        m.apply(&scene(&["z", "b"]), false);
        assert_eq!(m.node("z").map(|n| (n.pos, n.placed)), Some((at, true)));
        assert!(m.renamed.is_empty() && m.selection.contains("z"));
        // one that is still selected with its old name is selected with the new one…
        m.renamed.insert("y".into(), "z".into());
        m.apply(&scene(&["y", "b"]), false);
        assert!(m.selection.iter().eq(["y"]));
        // …but not with that of another, which it is not going to have
        m.renamed.insert("b".into(), "y".into());
        m.apply(&scene(&["y", "b"]), false);
        assert!(m.selection.iter().eq(["y"]) && m.renamed.is_empty());
    }

    #[test]
    fn free_ports_and_suggested_names() {
        let mut s = scene(&["S1", "S2"]);
        s.cables.push(cable("d1", "S1", "S2"));
        let mut m = Model::default();
        m.apply(&s, true);
        assert_eq!(m.free_ports("S1"), vec!["port2", "port3", "port4"]);
        assert!(m.free_ports("ghost").is_empty());
        assert_eq!(m.suggest_name("S"), "S3");
        assert_eq!(m.suggest_name("d"), "d2");
        assert_eq!(m.suggest_name("m"), "m1");
    }

    #[test]
    fn zoom_keeps_the_point_under_the_pointer() {
        let mut m = Model {
            pan: (30.0, -20.0),
            ..Model::default()
        };
        let w = m.to_world((400.0, 300.0));
        m.zoom_at(1.7, (400.0, 300.0));
        let after = m.to_world((400.0, 300.0));
        assert!((w.0 - after.0).abs() < 1e-9 && (w.1 - after.1).abs() < 1e-9);
        m.zoom_at(1000.0, (0.0, 0.0));
        assert_eq!(m.zoom, MAX_ZOOM);
    }

    #[test]
    fn the_view_round_trips_and_fit_shows_everything() {
        let mut m = Model::default();
        m.apply(&scene(&["a", "b"]), true);
        m.nodes[0].pos = (-500.0, 0.0);
        m.nodes[1].pos = (1500.0, 900.0);
        m.nodes.iter_mut().for_each(|n| n.placed = true);
        m.fit(800.0, 600.0);
        for n in &m.nodes {
            let s = m.to_screen(n.pos);
            assert!(s.0 > 0.0 && s.0 < 800.0 && s.1 > 0.0 && s.1 < 600.0);
        }
        let v = m.view(800.0, 600.0);
        let mut m2 = m.clone();
        m2.zoom = 3.0;
        m2.pan = (0.0, 0.0);
        m2.set_view(v, 800.0, 600.0);
        assert!((m2.zoom - m.zoom).abs() < 1e-9);
        assert!((m2.pan.0 - m.pan.0).abs() < 1e-6 && (m2.pan.1 - m.pan.1).abs() < 1e-6);
    }

    #[test]
    fn snapping_prefers_alignment_then_the_grid() {
        let mut m = Model::default();
        m.apply(&scene(&["a", "b"]), true);
        m.nodes[0].pos = (0.0, 0.0);
        m.nodes[1].pos = (203.0, 117.0);
        m.nodes.iter_mut().for_each(|n| n.placed = true);
        let moving = BTreeSet::from(["a".to_string()]);
        let (p, g) = m.snap(&moving, (206.0, 54.0), true);
        assert_eq!(p, (203.0, 50.0));
        assert_eq!(g, vec![Guide::X(203.0)]);
        let (p, g) = m.snap(&moving, (206.0, 54.0), false);
        assert_eq!(p, (206.0, 54.0));
        assert!(g.is_empty());
        let starts = m.starts(&moving);
        m.move_from(&starts, (10.0, 20.0));
        assert_eq!(m.node("a").unwrap().pos, (10.0, 20.0));
    }
}
