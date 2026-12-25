// Drawing the canvas with cairo (the widget, and the PNG/SVG export).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Vector drawings only: every kind of component has its own glyph, drawn here, so the
//! canvas needs no image file and follows the light and dark styles.

use super::model::{places_near, shared_area, Guide, Led, Model, Path, Rect, VNode, CORNER, HALF};
use crate::scene::SceneCable;
use gtk::cairo;
use marionnet_core::model::{DevState, Kind};
use pangocairo::pango::{self, prelude::FontMapExt};
use std::collections::HashMap;

type Rgb = (f64, f64, f64);

fn hex(v: u32) -> Rgb {
    (
        f64::from((v >> 16) & 0xff) / 255.0,
        f64::from((v >> 8) & 0xff) / 255.0,
        f64::from(v & 0xff) / 255.0,
    )
}

/// The colours of a style.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub background: Rgb,
    pub grid: Rgb,
    pub card: Rgb,
    pub border: Rgb,
    pub text: Rgb,
    pub dim: Rgb,
    pub accent: Rgb,
    pub direct: Rgb,
    pub crossover: Rgb,
    pub incorrect: Rgb,
    pub on: Rgb,
    pub sleeping: Rgb,
    pub off: Rgb,
}

impl Palette {
    pub fn light() -> Palette {
        Palette {
            background: hex(0xfafafb),
            grid: hex(0xdcdce0),
            card: hex(0xffffff),
            border: hex(0xc0bfbc),
            text: hex(0x241f31),
            dim: hex(0x77767b),
            accent: hex(0x3584e4),
            direct: hex(0x3d3846),
            crossover: hex(0x1c71d8),
            incorrect: hex(0x9a9996),
            on: hex(0x2ec27e),
            sleeping: hex(0xe5a50a),
            off: hex(0xc01c28),
        }
    }

    pub fn dark() -> Palette {
        Palette {
            background: hex(0x1e1e1e),
            grid: hex(0x3a3a3d),
            card: hex(0x303030),
            border: hex(0x5e5c64),
            text: hex(0xf6f5f4),
            dim: hex(0x9a9996),
            accent: hex(0x78aeed),
            direct: hex(0xdeddda),
            crossover: hex(0x62a0ea),
            incorrect: hex(0x77767b),
            on: hex(0x57e389),
            sleeping: hex(0xf8e45c),
            off: hex(0xff7b63),
        }
    }
}

/// What the gestures add on top of the drawing.
#[derive(Debug, Clone, Default)]
pub struct Overlay {
    /// The rubber band, in world coordinates.
    pub rubber: Option<((f64, f64), (f64, f64))>,
    pub guides: Vec<Guide>,
    /// A cable being drawn (cable tool), in world coordinates.
    pub wire: Option<((f64, f64), (f64, f64))>,
    /// Draw the grid and the selection (not in an export).
    pub interactive: bool,
}

fn set(cr: &cairo::Context, c: Rgb) {
    cr.set_source_rgb(c.0, c.1, c.2);
}

fn set_a(cr: &cairo::Context, c: Rgb, a: f64) {
    cr.set_source_rgba(c.0, c.1, c.2, a);
}

fn rounded(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    use std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

/// The colour of a kind of component.
pub fn kind_color(k: Kind) -> Rgb {
    match k {
        Kind::Machine => hex(0x3584e4),
        Kind::Router => hex(0x9141ac),
        Kind::Switch => hex(0x26a269),
        Kind::Hub => hex(0x2190a4),
        Kind::Cloud => hex(0x77767b),
        Kind::WorldGateway => hex(0xe66100),
        Kind::WorldBridge => hex(0xc64600),
        Kind::NatBridge => hex(0xa51d2d),
    }
}

/// The colour of a component that runs, or is suspended. (One that is off may be `Off` or
/// `NoDevice`: it is all the same to the user, who has just stopped them all.)
fn state_color(p: &Palette, s: DevState) -> Option<Rgb> {
    match s {
        DevState::On => Some(p.on),
        DevState::Sleeping => Some(p.sleeping),
        DevState::Off | DevState::NoDevice => None,
    }
}

/// A line from `from` to `to` with an arrow head of size `h` at `to`.
fn arrow_h(cr: &cairo::Context, from: (f64, f64), to: (f64, f64), h: f64) {
    cr.move_to(from.0, from.1);
    cr.line_to(to.0, to.1);
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let l = (dx * dx + dy * dy).sqrt().max(1e-6);
    let (ux, uy) = (dx / l, dy / l);
    cr.move_to(to.0 - ux * h - uy * h, to.1 - uy * h + ux * h);
    cr.line_to(to.0, to.1);
    cr.line_to(to.0 - ux * h + uy * h, to.1 - uy * h - ux * h);
}

/// A globe of radius `r` centred on `(0, cy)`: outline, equator, one meridian.
fn globe(cr: &cairo::Context, r: f64, cy: f64) {
    use std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(0.0, cy, r, 0.0, 2.0 * PI);
    cr.move_to(-r, cy);
    cr.line_to(r, cy);
    cr.save().ok();
    cr.translate(0.0, cy);
    cr.scale(0.42, 1.0);
    cr.new_sub_path();
    cr.arc(0.0, 0.0, r, 0.0, 2.0 * PI);
    cr.restore().ok();
}

/// A rounded box with the four ports of a switch or a hub along its bottom.
fn box_with_ports(cr: &cairo::Context) {
    rounded(cr, -15.0, -11.0, 30.0, 21.0, 3.5);
    cr.stroke().ok();
    for x in [-9.0, -3.0, 3.0, 9.0] {
        cr.rectangle(x - 1.6, 4.6, 3.2, 2.6);
    }
    cr.fill().ok();
}

/// The small round sign at the bottom right of a globe (the world gateway, the NAT): the
/// disc is cleared to `bg` (transparent with `None`), then `sign` is stroked in it.
fn badge(cr: &cairo::Context, bg: Option<Rgb>, sign: impl Fn(&cairo::Context)) {
    use std::f64::consts::PI;
    let ink = cr.source();
    cr.save().ok();
    cr.translate(10.5, 10.5);
    cr.arc(0.0, 0.0, 6.2, 0.0, 2.0 * PI);
    match bg {
        Some(c) => set(cr, c),
        None => cr.set_operator(cairo::Operator::Clear),
    }
    cr.fill_preserve().ok();
    cr.set_operator(cairo::Operator::Over);
    cr.set_source(&ink).ok();
    cr.set_line_width(1.8);
    cr.stroke().ok();
    cr.set_line_width(1.6);
    sign(cr);
    cr.stroke().ok();
    cr.restore().ok();
}

/// The glyph of a kind, in a box of about 32 units centred on the origin, in the current
/// source colour; `bg` is the colour under it (`None`: transparent).
pub fn glyph(cr: &cairo::Context, k: Kind, bg: Option<Rgb>) {
    use std::f64::consts::PI;
    cr.set_line_width(2.0);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    let head = |cr: &cairo::Context, a: (f64, f64), b: (f64, f64)| {
        arrow_h(cr, a, b, 3.6);
    };
    match k {
        Kind::Machine => {
            // a screen with a prompt, on its stand
            rounded(cr, -14.0, -13.0, 28.0, 19.0, 3.0);
            cr.move_to(-8.0, -8.5);
            cr.line_to(-4.5, -5.5);
            cr.line_to(-8.0, -2.5);
            cr.move_to(-2.0, -2.5);
            cr.line_to(3.0, -2.5);
            cr.move_to(0.0, 6.0);
            cr.line_to(0.0, 10.0);
            cr.move_to(-7.0, 11.5);
            cr.line_to(7.0, 11.5);
        }
        Kind::Router => {
            // two arrows in, two out
            cr.arc(0.0, 0.0, 14.0, 0.0, 2.0 * PI);
            head(cr, (-12.0, 0.0), (-4.0, 0.0));
            head(cr, (12.0, 0.0), (4.0, 0.0));
            head(cr, (0.0, -4.0), (0.0, -12.0));
            head(cr, (0.0, 4.0), (0.0, 12.0));
        }
        Kind::Switch => {
            // frames go one way or the other, from port to port
            box_with_ports(cr);
            arrow_h(cr, (-9.0, -5.5), (9.0, -5.5), 3.4);
            arrow_h(cr, (9.0, 0.0), (-9.0, 0.0), 3.4);
        }
        Kind::Hub => {
            // one point repeats everything to every port
            box_with_ports(cr);
            for x in [-9.0, -3.0, 3.0, 9.0] {
                cr.move_to(x, 4.0);
                cr.line_to(0.0, -6.0);
            }
            cr.stroke().ok();
            cr.arc(0.0, -6.0, 1.8, 0.0, 2.0 * PI);
            cr.fill().ok();
        }
        Kind::Cloud => {
            cr.move_to(-10.0, 9.0);
            cr.arc(-10.0, 2.5, 6.5, 0.5 * PI, 1.45 * PI);
            cr.arc(-0.5, -3.0, 9.0, 1.05 * PI, 1.95 * PI);
            cr.arc(10.0, 2.5, 6.5, 1.55 * PI, 0.5 * PI);
            cr.close_path();
        }
        Kind::WorldGateway => {
            // the world, and a way out to it
            globe(cr, 12.5, -1.5);
            cr.stroke().ok();
            badge(cr, bg, |cr| {
                cr.move_to(-2.6, 2.6);
                cr.line_to(2.6, -2.6);
                cr.move_to(-1.0, -2.6);
                cr.line_to(2.6, -2.6);
                cr.line_to(2.6, 1.0);
            });
        }
        Kind::WorldBridge => {
            // the world on a bridge
            globe(cr, 10.0, -5.0);
            cr.move_to(-16.0, 9.0);
            cr.line_to(16.0, 9.0);
            cr.move_to(-11.0, 9.0);
            cr.line_to(-11.0, 15.0);
            cr.move_to(11.0, 9.0);
            cr.line_to(11.0, 15.0);
            cr.save().ok();
            cr.translate(0.0, 15.0);
            cr.scale(11.0, 6.0);
            cr.new_sub_path();
            cr.arc(0.0, 0.0, 1.0, PI, 2.0 * PI);
            cr.restore().ok();
        }
        Kind::NatBridge => {
            // the world, through a translation (two opposite arrows)
            globe(cr, 12.5, -1.5);
            cr.stroke().ok();
            badge(cr, bg, |cr| {
                cr.move_to(-3.0, -1.2);
                cr.line_to(2.6, -1.2);
                cr.move_to(1.0, -2.8);
                cr.line_to(2.8, -1.2);
                cr.line_to(1.0, 0.4);
                cr.move_to(3.0, 1.6);
                cr.line_to(-2.6, 1.6);
                cr.move_to(-1.0, 0.0);
                cr.line_to(-2.8, 1.6);
                cr.line_to(-1.0, 3.2);
            });
        }
    }
    cr.stroke().ok();
}

/// What the drawing is written with. The measures do not depend on the zoom, nor are they rounded
/// to the points of the screen: a label keeps its place, and is where the pointer looks for it.
struct Pen(pango::Context);

impl Pen {
    fn new() -> Pen {
        let context = pangocairo::FontMap::default().create_context();
        context.set_round_glyph_positions(false);
        if let Ok(mut exact) = cairo::FontOptions::new() {
            exact.set_hint_metrics(cairo::HintMetrics::Off);
            pangocairo::functions::context_set_font_options(&context, Some(&exact));
        }
        Pen(context)
    }

    /// (Font fallback: any script, any symbol.)
    fn write(&self, s: &str, size: f64, bold: bool) -> pango::Layout {
        let l = pango::Layout::new(&self.0);
        let mut fd = pango::FontDescription::from_string("Sans");
        fd.set_absolute_size(size * f64::from(pango::SCALE));
        if bold {
            fd.set_weight(pango::Weight::Bold);
        }
        l.set_font_description(Some(&fd));
        l.set_text(s);
        l
    }
}

/// Some text on a small rounded background, `rect`.
struct Written {
    text: pango::Layout,
    pub rect: Rect,
    /// What the ink of the letters takes, seen from the middle of `rect`: every font leaves more
    /// or less room around them.
    ink: Rect,
}

impl Written {
    /// With its middle at 0, 0.
    fn new(text: pango::Layout) -> Written {
        let (ink, all) = text.extents();
        let units = |n: i32| f64::from(n) / f64::from(pango::SCALE);
        let (w, h) = (units(all.width()) / 2.0, units(all.height()) / 2.0);
        let (l, t) = (units(ink.x()) - w, units(ink.y()) - h);
        Written {
            text,
            rect: (-w - 3.0, -h - 1.0, w + 3.0, h + 1.0),
            ink: (l, t, l + units(ink.width()), t + units(ink.height())),
        }
    }

    /// With its middle there.
    fn at(&mut self, (x, y): (f64, f64)) {
        let (w, h) = (
            (self.rect.2 - self.rect.0) / 2.0,
            (self.rect.3 - self.rect.1) / 2.0,
        );
        self.rect = (x - w, y - h, x + w, y + h);
    }

    /// What the letters take.
    fn letters(&self) -> Rect {
        let (l, t, r, b) = self.rect;
        let (x, y) = ((l + r) / 2.0, (t + b) / 2.0);
        let ink = self.ink;
        (x + ink.0, y + ink.1, x + ink.2, y + ink.3)
    }

    /// How far from a point its middle has to be, going in a direction of length 1, for its
    /// letters to be out of the square of that point, `by` on each side.
    fn clear_of(&self, by: f64, (dx, dy): (f64, f64)) -> f64 {
        let side = |d: f64, low: f64, high: f64| {
            if d > 0.0 {
                (by - low) / d
            } else if d < 0.0 {
                (by + high) / -d
            } else {
                f64::INFINITY
            }
        };
        side(dx, self.ink.0, self.ink.2).min(side(dy, self.ink.1, self.ink.3))
    }

    fn draw(&self, cr: &cairo::Context, background: Rgb, opacity: f64, letters: Rgb) {
        let (l, t, r, b) = self.rect;
        set_a(cr, background, opacity);
        rounded(cr, l, t, r - l, b - t, 3.0);
        cr.fill().ok();
        set(cr, letters);
        cr.move_to(l + 3.0, t + 1.0);
        pangocairo::functions::show_layout(cr, &self.text);
    }
}

/// What is written under a component, on a halo of the background (cables pass under names):
/// its name, its label.
fn lines_under(pen: &Pen, n: &VNode) -> Vec<Written> {
    let (x, below) = (n.pos.0, n.pos.1 + HALF);
    // (the size, whether it is bold, how far under the box the letters stand)
    [(&n.name, 11.0, true, 14.0), (&n.label, 9.5, false, 27.0)]
        .into_iter()
        .filter(|(s, ..)| !s.is_empty())
        .map(|(s, size, bold, far)| {
            let mut line = Written::new(pen.write(s, size, bold));
            let stand = f64::from(line.text.baseline()) / f64::from(pango::SCALE);
            line.at((x, below + far - stand - 1.0 + line.rect.3));
            line
        })
        .collect()
}

/// The square of a point, `by` on each side.
fn around((x, y): (f64, f64), by: f64) -> Rect {
    (x - by, y - by, x + by, y + by)
}

/// Where what is drawn around the cables goes: one light for each end, and what no label of
/// theirs should be under.
struct Places<'a> {
    /// What is written under each component.
    under: HashMap<&'a str, Vec<Written>>,
    paths: Vec<(&'a SceneCable, Path)>,
    /// The lights of each path, at its left end and at its right one.
    lights: Vec<[(f64, f64); 2]>,
    /// The lights, the components, their names and labels.
    taken: Vec<Rect>,
}

/// The size of the light of a port, from its middle; and when it flashes.
const LIGHT: f64 = 3.6;
const FLASH: f64 = 7.5;
/// How far ahead of its component it is.
const AHEAD: f64 = 9.0;

impl Places<'_> {
    fn of<'a>(m: &'a Model) -> Places<'a> {
        let pen = Pen::new();
        let mut taken: Vec<Rect> = vec![];
        let mut under: HashMap<&str, Vec<Written>> = HashMap::new();
        for n in m.nodes.iter().filter(|n| n.placed) {
            let (x, y) = n.pos;
            let lines = lines_under(&pen, n);
            taken.push(around((x, y), HALF + 2.0));
            taken.extend(lines.iter().map(|l| l.rect));
            under.insert(&n.name, lines);
        }
        let mut paths = vec![];
        let mut lights = vec![];
        for c in &m.cables {
            let Some(path) = m.cable_path(c) else {
                continue;
            };
            let light = |left: bool, component: &str| {
                let there = path.near(left, AHEAD);
                let written = under.get(component).into_iter().flatten();
                let mut written = written.map(|l| shared_area(l.letters(), around(there, LIGHT)));
                if written.any(|a| a > 0.0) {
                    // the name is there: on the border of the component, over it
                    path.near(left, 0.0)
                } else {
                    there
                }
            };
            let both = [light(true, &c.left.0), light(false, &c.right.0)];
            taken.extend(both.map(|l| around(l, FLASH)));
            lights.push(both);
            paths.push((c, path));
        }
        Places {
            under,
            paths,
            lights,
            taken,
        }
    }
}

/// What a label along a cable says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Says {
    Port,
    Name,
    Addresses,
}

/// Where the middle of a label could be, and what it costs.
type Place = ((f64, f64), f64);
/// How far along a cable the next place is.
const STEP: f64 = 8.5;

/// A label along a cable.
pub struct Tag {
    pub cable: String,
    pub says: Says,
    pub text: String,
    written: Written,
    color: Rgb,
}

impl Tag {
    fn new(pen: &Pen, cable: &str, says: Says, text: String, color: Rgb) -> Tag {
        let lines = pen.write(&text, 9.0, false);
        lines.set_alignment(pango::Alignment::Center);
        Tag {
            cable: cable.into(),
            says,
            text,
            written: Written::new(lines),
            color,
        }
    }

    /// The places near the one at a distance from an end of a line, each with what it costs: along
    /// the line, `steps` of them back and on; on it, or beside it.
    fn places(&self, path: &Path, left: bool, far: f64, steps: (i32, i32)) -> Vec<Place> {
        const BESIDE: f64 = 15.0;
        let (x, y) = path.near(left, far);
        let along = (steps.0..=steps.1).map(|k| far + STEP * f64::from(k));
        let each = along.flat_map(|far| {
            let (on, (dx, dy)) = (path.near(left, far), path.direction(left, far));
            let mut there = vec![(on, 0.0)];
            // just out of the line; out of a light or a label that is on it; out of what is
            // written under the component
            for by in [1.5, FLASH + 0.5, 24.0] {
                for out in [(-dy, dx), (dy, -dx)] {
                    let far = self.written.clear_of(by, out);
                    there.push(((on.0 + far * out.0, on.1 + far * out.1), BESIDE));
                }
            }
            there
        });
        each.map(|(to, more)| (to, (to.0 - x).hypot(to.1 - y) + more))
            .collect()
    }

    /// Put it in the cheapest of these places where it covers the letters of no other label and
    /// nothing is drawn over its own (`taken`), or where that happens least.
    fn put(&mut self, mut places: Vec<Place>, others: &[Tag], taken: &[Rect]) {
        let mut reach = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (place, _) in &places {
            self.written.at(*place);
            let (l, t, r, b) = self.rect();
            reach = (
                reach.0.min(l),
                reach.1.min(t),
                reach.2.max(r),
                reach.3.max(b),
            );
        }
        let near = |r: &Rect| shared_area(*r, reach) > 0.0;
        let taken: Vec<Rect> = taken.iter().copied().filter(near).collect();
        let others: Vec<Rect> = others.iter().map(Tag::letters).filter(near).collect();
        places.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut best = (f64::INFINITY, (0.0, 0.0));
        for (place, cost) in places {
            self.written.at(place);
            let (own, letters) = (self.rect(), self.letters());
            let over = others.iter().map(|o| shared_area(own, *o));
            let under = taken.iter().map(|r| shared_area(letters, *r));
            let covered: f64 = over.chain(under).sum();
            // (less than half a point is nothing that can be seen)
            if covered < 0.5 {
                return;
            }
            if 10.0 * covered + cost < best.0 {
                best = (10.0 * covered + cost, place);
            }
        }
        self.written.at(best.1);
    }

    pub fn has(&self, (x, y): (f64, f64)) -> bool {
        let (l, t, r, b) = self.rect();
        (l..=r).contains(&x) && (t..=b).contains(&y)
    }

    /// All of it.
    pub fn rect(&self) -> Rect {
        self.written.rect
    }

    /// What its letters take.
    pub fn letters(&self) -> Rect {
        self.written.letters()
    }
}

/// The labels of the cables: the port near each end and the name in the middle, on the cable
/// (farther along it where something else is); the addresses of a port near it, where they
/// cover nothing else.
pub fn cable_labels(m: &Model, p: &Palette) -> Vec<Tag> {
    labels_at(m, p, &Places::of(m))
}

fn labels_at(m: &Model, p: &Palette, places: &Places) -> Vec<Tag> {
    let pen = Pen::new();
    let mut tags: Vec<Tag> = vec![];
    let mut addressed = vec![];
    for (c, path) in &places.paths {
        for (left, end) in [(true, &c.left), (false, &c.right)] {
            let at = path.near(left, 26.0);
            let mut near = (at.0, at.1, at.0, at.1);
            if m.labels.ports {
                let mut t = Tag::new(&pen, &c.name, Says::Port, end.1.clone(), p.dim);
                // past the light of the port, also when it flashes, however long the name is; but
                // beyond the middle it would be read as the port of the other end
                let past = t.written.clear_of(FLASH + 0.5, path.direction(left, AHEAD));
                let half = path.half(left).max(0.0);
                let first = f64::max(26.0, AHEAD + past).min(half);
                let on = ((half - first) / STEP).min(6.0) as i32;
                let there = t.places(path, left, first, (-3, on));
                t.put(there, &tags, &places.taken);
                near = t.rect();
                tags.push(t);
            }
            if m.labels.ip {
                addressed.extend(m.addresses.get(end).map(|l| (c, near, l.join("\n"))));
            }
        }
    }
    if m.zoom >= 0.6 || !m.labels.ports {
        for (c, path) in &places.paths {
            let name = if c.label.is_empty() {
                c.name.clone()
            } else {
                format!("{} {}", c.name, c.label)
            };
            let color = if c.correct { p.dim } else { p.off };
            let mut t = Tag::new(&pen, &c.name, Says::Name, name, color);
            let there = t.places(path, true, path.half(true), (-6, 6));
            t.put(there, &tags, &places.taken);
            tags.push(t);
        }
    }
    for (c, near, addresses) in addressed {
        let mut t = Tag::new(&pen, &c.name, Says::Addresses, addresses, p.accent);
        let (l, top, r, b) = t.rect();
        t.put(places_near(near, (r - l, b - top)), &tags, &places.taken);
        tags.push(t);
    }
    tags
}

fn cable_color(p: &Palette, c: &SceneCable) -> Rgb {
    if !c.correct {
        p.incorrect
    } else if c.crossover {
        p.crossover
    } else {
        p.direct
    }
}

fn draw_cable(
    cr: &cairo::Context,
    m: &Model,
    p: &Palette,
    (c, path): &(&SceneCable, Path),
    interactive: bool,
) {
    let line = || path.points.iter().for_each(|q| cr.line_to(q.0, q.1));
    if interactive && m.selected_cable.as_deref() == Some(c.name.as_str()) {
        set_a(cr, p.accent, 0.35);
        cr.set_line_width(9.0);
        line();
        cr.stroke().ok();
    }
    let color = cable_color(p, c);
    let (la, lb) = m.leds(c);
    let defects = la == Led::Amber || lb == Led::Amber;
    set(cr, if defects { p.sleeping } else { color });
    cr.set_line_width(if c.crossover { 2.0 } else { 2.4 });
    if !c.correct || !c.connected {
        cr.set_dash(&[6.0, 4.0], 0.0);
    } else if defects {
        cr.set_dash(&[2.0, 3.0], 0.0);
    }
    line();
    cr.stroke().ok();
    cr.set_dash(&[], 0.0);
}

/// The ends of a cable: one LED each (state, defects), flashing with the traffic.
fn draw_lights(
    cr: &cairo::Context,
    m: &Model,
    p: &Palette,
    c: &SceneCable,
    lights: &[(f64, f64); 2],
) {
    let (la, lb) = m.leds(c);
    let flash = m.flashing.contains(&c.name);
    // (an arc is joined to where the last text was written, if a path is still open)
    cr.new_path();
    for (e, l) in lights.iter().zip([la, lb]) {
        let fill = match l {
            Led::Dark => None,
            Led::Green => Some(p.on),
            Led::Amber => Some(p.sleeping),
            Led::Red => Some(p.off),
        };
        if flash && fill.is_some() {
            set_a(cr, fill.unwrap_or(p.on), 0.35);
            cr.arc(e.0, e.1, FLASH, 0.0, 2.0 * std::f64::consts::PI);
            cr.fill().ok();
        }
        set(cr, fill.unwrap_or(p.background));
        cr.arc(e.0, e.1, LIGHT, 0.0, 2.0 * std::f64::consts::PI);
        cr.fill_preserve().ok();
        set(cr, fill.unwrap_or(cable_color(p, c)));
        cr.set_line_width(1.2);
        cr.stroke().ok();
    }
}

fn draw_node(cr: &cairo::Context, p: &Palette, n: &VNode, under: &[Written], selected: bool) {
    let (x, y) = n.pos;
    if selected {
        set_a(cr, p.accent, 0.18);
        rounded(
            cr,
            x - HALF - 6.0,
            y - HALF - 6.0,
            2.0 * HALF + 12.0,
            2.0 * HALF + 12.0,
            12.0,
        );
        cr.fill().ok();
    }
    set(cr, p.card);
    rounded(cr, x - HALF, y - HALF, 2.0 * HALF, 2.0 * HALF, CORNER);
    cr.fill_preserve().ok();
    set(cr, if selected { p.accent } else { p.border });
    cr.set_line_width(if selected { 2.4 } else { 1.2 });
    cr.stroke().ok();
    // the glyph, dimmed while it is off
    cr.save().ok();
    cr.translate(x, y);
    let k = kind_color(n.kind);
    let state = state_color(p, n.state);
    set_a(cr, k, if state.is_some() { 1.0 } else { 0.85 });
    glyph(cr, n.kind, Some(p.card));
    cr.restore().ok();
    // the state: a light, or the place of one
    let s = (x + HALF - 7.0, y - HALF + 7.0);
    set(cr, state.unwrap_or(p.dim));
    cr.arc(s.0, s.1, 4.2, 0.0, 2.0 * std::f64::consts::PI);
    if state.is_some() {
        cr.fill().ok();
    } else {
        cr.set_line_width(1.4);
        cr.stroke().ok();
    }
    for (line, c) in under.iter().zip([p.text, p.dim]) {
        line.draw(cr, p.background, 0.85, c);
    }
}

/// Around the canvas, when it is there that the keyboard acts.
pub fn focus_ring(cr: &cairo::Context, p: &Palette, width: f64, height: f64) {
    set_a(cr, p.accent, 0.6);
    cr.set_line_width(2.0);
    cr.rectangle(3.0, 3.0, width - 6.0, height - 6.0);
    cr.stroke().ok();
}

/// Draw the model in a `width`×`height` area (screen units).
pub fn draw(cr: &cairo::Context, m: &Model, p: &Palette, o: &Overlay, width: f64, height: f64) {
    set(cr, p.background);
    cr.paint().ok();
    cr.save().ok();
    cr.translate(m.pan.0, m.pan.1);
    cr.scale(m.zoom, m.zoom);
    if o.interactive && m.zoom >= 0.35 {
        // a dot grid on the visible part
        let tl = m.to_world((0.0, 0.0));
        let br = m.to_world((width, height));
        let step = 40.0;
        set(cr, p.grid);
        let mut gx = (tl.0 / step).floor() * step;
        while gx <= br.0 {
            let mut gy = (tl.1 / step).floor() * step;
            while gy <= br.1 {
                cr.rectangle(gx - 0.75, gy - 0.75, 1.5, 1.5);
                gy += step;
            }
            gx += step;
        }
        cr.fill().ok();
    }
    let places = Places::of(m);
    for c in &places.paths {
        draw_cable(cr, m, p, c, o.interactive);
    }
    for t in labels_at(m, p, &places) {
        t.written.draw(cr, p.background, 0.9, t.color);
    }
    for n in m.nodes.iter().filter(|n| n.placed) {
        let selected = o.interactive && m.selection.contains(&n.name);
        draw_node(cr, p, n, &places.under[n.name.as_str()], selected);
    }
    // over all the rest: they are what tells that a port works
    for ((c, _), lights) in places.paths.iter().zip(&places.lights) {
        draw_lights(cr, m, p, c, lights);
    }
    if o.interactive {
        set_a(cr, p.accent, 0.8);
        cr.set_line_width(1.0 / m.zoom);
        cr.set_dash(&[4.0 / m.zoom, 3.0 / m.zoom], 0.0);
        let tl = m.to_world((0.0, 0.0));
        let br = m.to_world((width, height));
        for g in &o.guides {
            match *g {
                Guide::X(x) => {
                    cr.move_to(x, tl.1);
                    cr.line_to(x, br.1);
                }
                Guide::Y(y) => {
                    cr.move_to(tl.0, y);
                    cr.line_to(br.0, y);
                }
            }
        }
        cr.stroke().ok();
        cr.set_dash(&[], 0.0);
        if let Some((a, b)) = o.wire {
            set(cr, p.accent);
            cr.set_line_width(2.4 / m.zoom.max(0.5));
            cr.set_dash(&[6.0, 4.0], 0.0);
            cr.move_to(a.0, a.1);
            cr.line_to(b.0, b.1);
            cr.stroke().ok();
            cr.set_dash(&[], 0.0);
        }
        if let Some((a, b)) = o.rubber {
            let (x, y) = (a.0.min(b.0), a.1.min(b.1));
            let (w, h) = ((a.0 - b.0).abs(), (a.1 - b.1).abs());
            set_a(cr, p.accent, 0.12);
            cr.rectangle(x, y, w, h);
            cr.fill_preserve().ok();
            set_a(cr, p.accent, 0.9);
            cr.stroke().ok();
        }
    }
    cr.restore().ok();
}

/// The drawing of everything, scaled by `scale`, for an export: the size of the picture and
/// the model positioned in it.
pub fn export_frame(m: &Model, p: &Palette, scale: f64) -> (Model, f64, f64) {
    let mut e = m.clone();
    e.zoom = scale;
    let margin = |r: Rect, by: f64| (r.0 - by, r.1 - by, r.2 + by, r.3 + by);
    let nodes = m.placed_bounds().unwrap_or((0.0, 0.0, 100.0, 100.0));
    let labels = cable_labels(&e, p);
    let (l, t, r, b) = labels
        .iter()
        .map(|t| margin(t.rect(), 10.0))
        .fold(margin(nodes, 40.0), |a, b| {
            (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
        });
    e.pan = (-l * scale, -t * scale);
    (e, (r - l) * scale, (b - t) * scale)
}

/// Write the drawing as a PNG (at twice the size) or an SVG.
pub fn export(m: &Model, p: &Palette, path: &std::path::Path, svg: bool) -> Result<(), String> {
    let (e, w, h) = export_frame(m, p, if svg { 1.0 } else { 2.0 });
    let o = Overlay::default();
    if svg {
        let surface = cairo::SvgSurface::new(w, h, Some(path)).map_err(|e| e.to_string())?;
        let cr = cairo::Context::new(&surface).map_err(|e| e.to_string())?;
        draw(&cr, &e, p, &o, w, h);
        drop(cr);
        surface.finish();
        Ok(())
    } else {
        let surface =
            cairo::ImageSurface::create(cairo::Format::ARgb32, w.ceil() as i32, h.ceil() as i32)
                .map_err(|e| e.to_string())?;
        let cr = cairo::Context::new(&surface).map_err(|e| e.to_string())?;
        draw(&cr, &e, p, &o, w, h);
        drop(cr);
        let mut f = std::fs::File::create(path).map_err(|e| e.to_string())?;
        surface.write_to_png(&mut f).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::model::SPACING;
    use crate::scene::{Scene, SceneNode};
    use marionnet_core::layout::Layout;

    /// After "Stop All" a switch is off as a machine is: whether its device was kept is not
    /// for the user to know.
    #[test]
    fn a_component_that_is_off_looks_the_same_whatever_it_did() {
        let d = tempfile::tempdir().unwrap();
        let look = |state, ever_started| {
            let mut m = Model::default();
            let s1 = SceneNode {
                name: "S1".into(),
                kind: Kind::Switch,
                state,
                ever_started,
                label: String::new(),
                ports: vec!["port1".into()],
            };
            let mut place = Layout::default();
            place.set_position("S1", 0.0, 0.0);
            let scene = Scene {
                active: true,
                nodes: vec![s1],
                layout: Some(place),
                ..Scene::default()
            };
            m.apply(&scene, true);
            let file = d.path().join("s1.png");
            export(&m, &Palette::light(), &file, false).unwrap();
            std::fs::read(file).unwrap()
        };
        let off = look(DevState::NoDevice, false);
        assert!(off == look(DevState::Off, true));
        let (on, sleeping) = (look(DevState::On, true), look(DevState::Sleeping, true));
        assert!(off != on && off != sleeping && on != sleeping);
    }

    /// Some switches that run, each with its place, and the cables between them, all with a name
    /// at both ends, two addresses there, and a label under each switch or none.
    fn network(nodes: &[(&str, (f64, f64))], cables: &[(&str, &str)], label: &str) -> Model {
        let mut place = Layout::default();
        for (name, (x, y)) in nodes {
            place.set_position(name, *x, *y);
        }
        let switch = |(name, _): &(&str, (f64, f64))| SceneNode {
            name: (*name).into(),
            kind: Kind::Switch,
            state: DevState::On,
            ever_started: true,
            label: label.into(),
            ports: vec!["port12".into()],
        };
        let cable = |(i, (a, b)): (usize, &(&str, &str))| SceneCable {
            name: format!("c{i}"),
            left: ((*a).into(), "port12".into()),
            right: ((*b).into(), "port12".into()),
            label: String::new(),
            crossover: false,
            correct: true,
            connected: true,
            alive: 3,
            state: DevState::On,
        };
        let scene = Scene {
            active: true,
            nodes: nodes.iter().map(switch).collect(),
            cables: cables.iter().enumerate().map(cable).collect(),
            layout: Some(place),
            ..Scene::default()
        };
        let mut m = Model::default();
        m.apply(&scene, true);
        for (name, _) in nodes {
            m.addresses.insert(
                ((*name).into(), "port12".into()),
                vec!["192.168.100.254/24".into(), "2001:db8:100::254/64".into()],
            );
        }
        m.labels.ports = true;
        m.labels.ip = true;
        m
    }

    /// The same network turned in every direction, as near as Graphviz puts the components, with
    /// a label under them and without: called with each, and with what says which it is.
    fn in_every_direction(
        nodes: &[(&str, (f64, f64))],
        cables: &[(&str, &str)],
        see: fn(Model, &str),
    ) {
        for (label, turn) in ["", "a label"]
            .into_iter()
            .flat_map(|l| (0..72).map(move |t| (l, t)))
        {
            let (sin, cos) = (f64::from(turn) * std::f64::consts::PI / 36.0).sin_cos();
            let at = |(x, y): (f64, f64)| {
                let (x, y) = (x * SPACING, y * SPACING);
                (x * cos - y * sin, x * sin + y * cos)
            };
            let turned: Vec<_> = nodes.iter().map(|(n, to)| (*n, at(*to))).collect();
            see(
                network(&turned, cables, label),
                &format!("{label:?}, {turn}"),
            );
        }
    }

    /// The light of each port is seen, whole, and is over no name; nothing else is drawn with
    /// them, wherever the pen was.
    #[test]
    fn the_lights_of_the_ports_are_in_sight_in_every_direction() {
        let two = [("S1", (0.0, 0.0)), ("a-long-name", (0.0, 1.0))];
        in_every_direction(&two, &[("S1", "a-long-name")], |m, which| {
            let p = Palette::light();
            let (m, w, h) = export_frame(&m, &p, 2.0);
            let surface = |format| {
                cairo::ImageSurface::create(format, w.ceil() as i32, h.ceil() as i32).unwrap()
            };
            let mut all = surface(cairo::Format::ARgb32);
            let cr = cairo::Context::new(&all).unwrap();
            draw(&cr, &m, &p, &Overlay::default(), w, h);
            let places = Places::of(&m);
            drop(cr);
            let stride = all.stride() as usize;
            let pixels = all.data().unwrap();
            let colour = |(x, y): (f64, f64)| {
                let at = y as usize * stride + x as usize * 4;
                let part = |i: usize| f64::from(pixels[at + i]) / 255.0;
                (part(2), part(1), part(0))
            };
            let green = |c: Rgb| {
                let d = [c.0 - p.on.0, c.1 - p.on.1, c.2 - p.on.2];
                d.iter().all(|x| x.abs() < 0.02)
            };
            for light in places.lights[0] {
                // all of it: its middle, and almost its border on each side
                for (x, y) in [(0.0, 0.0), (3.0, 0.0), (-3.0, 0.0), (0.0, 3.0), (0.0, -3.0)] {
                    let seen = colour(m.to_screen((light.0 + x, light.1 + y)));
                    assert!(green(seen), "{which}: {seen:?} at {light:?}");
                }
                for name in places.under.values().flatten().map(Written::letters) {
                    let covered = shared_area(name, around(light, LIGHT));
                    assert_eq!(covered, 0.0, "{which}: a light is over a name");
                }
            }
            let mut alone = surface(cairo::Format::A8);
            let cr = cairo::Context::new(&alone).unwrap();
            cr.move_to(0.0, 0.0);
            draw_lights(&cr, &m, &p, &m.cables[0], &places.lights[0]);
            drop(cr);
            let stride = alone.stride() as usize;
            for (i, _) in (alone.data().unwrap().iter().enumerate()).filter(|(_, a)| **a > 0) {
                let at = ((i % stride) as f64, (i / stride) as f64);
                let near = |l: &(f64, f64)| (at.0 - l.0).abs() < 9.0 && (at.1 - l.1).abs() < 9.0;
                assert!(places.lights[0].iter().any(near), "{which}: {at:?}");
            }
        });
    }

    /// However near the components are, the name of a port is read as the one of its end.
    #[test]
    fn the_name_of_a_port_is_on_its_side_of_the_cable() {
        let two = [("S1", (0.0, 0.0)), ("a-long-name", (0.0, 0.8))];
        in_every_direction(&two, &[("S1", "a-long-name")], |m, which| {
            let labels = cable_labels(&m, &Palette::light());
            let ports = labels.iter().filter(|t| t.says == Says::Port);
            for (end, t) in ports.enumerate() {
                let (l, top, r, b) = t.rect();
                let far = |(x, y): (f64, f64)| ((l + r) / 2.0 - x).hypot((top + b) / 2.0 - y);
                let its_own = far(m.nodes[end].pos);
                let the_other = far(m.nodes[1 - end].pos);
                assert!(
                    its_own < the_other + 0.01,
                    "{which}, {end}: {its_own}, {the_other}"
                );
            }
        });
    }

    /// Whatever the fonts of the computer are: every name and every address is read whole, and
    /// keeps its place at every zoom.
    #[test]
    fn nothing_that_is_written_is_covered_in_any_direction() {
        let see = |m: Model, which: &str| {
            let p = Palette::light();
            let places = Places::of(&m);
            let labels = labels_at(&m, &p, &places);
            assert_eq!(labels.len(), m.cables.len() * 5);
            for (i, t) in labels.iter().enumerate() {
                // by what is drawn after it: another label, a component, its name, a light that
                // flashes
                let after = labels[i + 1..].iter().map(Tag::rect);
                let boxes = m.nodes.iter().map(|n| around(n.pos, HALF));
                let names = places.under.values().flatten().map(|name| name.rect);
                let lights = places.lights.iter().flatten().map(|l| around(*l, FLASH));
                let over = after.chain(boxes).chain(names).chain(lights);
                let covered: f64 = over.map(|r| shared_area(t.letters(), r)).sum();
                assert!(covered < 1.0, "{which}: {:?} is covered: {covered}", t.text);
            }
            let closer = Model {
                zoom: 1.7,
                ..m.clone()
            };
            for (t, there) in cable_labels(&closer, &p).iter().zip(&labels) {
                assert_eq!(t.rect(), there.rect(), "{which}: {:?} moves", t.text);
            }
        };
        let two = [("S1", (0.0, 0.0)), ("a-long-name", (0.0, 1.0))];
        in_every_direction(&two, &[("S1", "a-long-name")], see);
        // as Graphviz places a small network
        let five = [
            ("pc1", (-0.53, 0.0)),
            ("pc2", (0.53, 0.0)),
            ("S1", (0.0, 1.0)),
            ("R1", (0.0, 2.0)),
            ("S2", (0.0, 3.0)),
        ];
        let cables = [("pc1", "S1"), ("pc2", "S1"), ("S1", "R1"), ("R1", "S2")];
        in_every_direction(&five, &cables, see);
    }
}
