// Drawing the canvas with cairo (the widget, and the PNG/SVG export).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Vector drawings only: every kind of component has its own glyph, drawn here, so the
//! canvas needs no image file and follows the light and dark styles.

use super::model::{place_near, shared_area, Guide, Led, Model, Path, Rect, VNode, HALF};
use crate::scene::SceneCable;
use gtk::cairo;
use marionnet_core::model::{DevState, Kind};
use pangocairo::pango;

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

/// A Pango layout of `s` (font fallback: any script, any symbol).
fn text_layout(cr: &cairo::Context, s: &str, size: f64, bold: bool) -> pango::Layout {
    let l = pangocairo::functions::create_layout(cr);
    let mut fd = pango::FontDescription::from_string("Sans");
    fd.set_absolute_size(size * f64::from(pango::SCALE));
    if bold {
        fd.set_weight(pango::Weight::Bold);
    }
    l.set_font_description(Some(&fd));
    l.set_text(s);
    l
}

/// Width, height and baseline of a layout, in user units.
fn metrics(l: &pango::Layout) -> (f64, f64, f64) {
    let (w, h) = l.size();
    let k = f64::from(pango::SCALE);
    (
        f64::from(w) / k,
        f64::from(h) / k,
        f64::from(l.baseline()) / k,
    )
}

/// A line of text centred on `x`, its baseline at `y`, on a halo of the background (cables
/// pass under names). `font`: size and boldness.
fn text_at(
    cr: &cairo::Context,
    p: &Palette,
    s: &str,
    (x, y): (f64, f64),
    font: (f64, bool),
    c: Rgb,
) {
    let l = text_layout(cr, s, font.0, font.1);
    let (w, h, base) = metrics(&l);
    let top = y - base;
    set_a(cr, p.background, 0.85);
    rounded(cr, x - w / 2.0 - 3.0, top - 1.0, w + 6.0, h + 2.0, 3.0);
    cr.fill().ok();
    set(cr, c);
    cr.move_to(x - w / 2.0, top);
    pangocairo::functions::show_layout(cr, &l);
}

/// What a label along a cable says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Says {
    Port,
    Name,
    Addresses,
}

/// A label along a cable: some lines on a small rounded background, `rect`.
pub struct Tag {
    pub cable: String,
    pub says: Says,
    pub text: String,
    pub rect: Rect,
    lines: pango::Layout,
    color: Rgb,
}

impl Tag {
    fn new(cr: &cairo::Context, cable: &str, says: Says, text: String, color: Rgb) -> Tag {
        let lines = text_layout(cr, &text, 9.0, false);
        lines.set_alignment(pango::Alignment::Center);
        let (w, h, _) = metrics(&lines);
        let (w, h) = (w / 2.0 + 3.0, h / 2.0 + 1.0);
        Tag {
            cable: cable.into(),
            says,
            text,
            rect: (-w, -h, w, h),
            lines,
            color,
        }
    }

    /// Centred at the first of these places where it covers no other label, or where it covers
    /// them least.
    fn put(&mut self, places: impl Iterator<Item = (f64, f64)>, others: &[Tag]) {
        let (w, h) = (self.rect.2 - self.rect.0, self.rect.3 - self.rect.1);
        let mut best = (f64::INFINITY, self.rect);
        for (x, y) in places {
            self.rect = (x - w / 2.0, y - h / 2.0, x + w / 2.0, y + h / 2.0);
            let over =
                |o: &Tag| shared_area(self.rect, o.letters()) + shared_area(self.letters(), o.rect);
            let covered: f64 = others.iter().map(over).sum();
            if covered < best.0 {
                best = (covered, self.rect);
            }
            if covered == 0.0 {
                break;
            }
        }
        self.rect = best.1;
    }

    pub fn has(&self, (x, y): (f64, f64)) -> bool {
        let (l, t, r, b) = self.rect;
        (l..=r).contains(&x) && (t..=b).contains(&y)
    }

    /// What the letters take: the rectangle without its empty border.
    pub fn letters(&self) -> Rect {
        let (l, t, r, b) = self.rect;
        (l + 3.0, t + 3.0, r - 3.0, b - 3.0)
    }

    fn draw(&self, cr: &cairo::Context, p: &Palette) {
        let (l, t, r, b) = self.rect;
        set_a(cr, p.background, 0.9);
        rounded(cr, l, t, r - l, b - t, 3.0);
        cr.fill().ok();
        set(cr, self.color);
        cr.move_to(l + 3.0, t + 1.0);
        pangocairo::functions::show_layout(cr, &self.lines);
    }
}

/// A drawing nobody sees, to measure the labels with.
pub fn measuring() -> Result<cairo::Context, cairo::Error> {
    let surface = cairo::ImageSurface::create(cairo::Format::A8, 1, 1)?;
    cairo::Context::new(&surface)
}

/// The labels of the cables: the port near each end and the name in the middle, on the cable
/// (farther along it where another label is); the addresses of a port near it, where they
/// cover nothing else.
pub fn cable_labels(cr: &cairo::Context, m: &Model, p: &Palette) -> Vec<Tag> {
    const STEP: f64 = 17.0;
    let mut tags: Vec<Tag> = vec![];
    let mut taken: Vec<Rect> = vec![];
    let mut addressed = vec![];
    let paths: Vec<(&SceneCable, Path)> = m
        .cables
        .iter()
        .filter_map(|c| Some((c, m.cable_path(c)?)))
        .collect();
    for (c, path) in &paths {
        for (left, end) in [(true, &c.left), (false, &c.right)] {
            let (led, at) = (path.near(left, 9.0), path.near(left, 26.0));
            taken.push((led.0 - 5.0, led.1 - 5.0, led.0 + 5.0, led.1 + 5.0));
            let mut near = (at.0, at.1, at.0, at.1);
            if m.labels.ports {
                let mut t = Tag::new(cr, &c.name, Says::Port, end.1.clone(), p.dim);
                let along = (0..4).map(|k| 26.0 + STEP * f64::from(k));
                let half = along.filter(|d| *d < 27.0 || *d < path.length() / 2.0 - HALF);
                t.put(half.map(|d| path.near(left, d)), &tags);
                near = t.rect;
                tags.push(t);
            }
            if m.labels.ip {
                addressed.extend(m.addresses.get(end).map(|l| (c, near, l.join("\n"))));
            }
        }
    }
    if m.zoom >= 0.6 || !m.labels.ports {
        for (c, path) in &paths {
            let name = if c.label.is_empty() {
                c.name.clone()
            } else {
                format!("{} {}", c.name, c.label)
            };
            let color = if c.correct { p.dim } else { p.off };
            let mut t = Tag::new(cr, &c.name, Says::Name, name, color);
            // the middle, then on one side and on the other
            let aside = (0..7).map(|k| STEP * f64::from((k + 1) / 2 * (1 - k % 2 * 2)));
            let inner = aside.filter(|d| d.abs() < path.length() / 4.0);
            t.put(inner.map(|d| path.middle(d)), &tags);
            tags.push(t);
        }
    }
    if addressed.is_empty() {
        return tags;
    }
    taken.extend(tags.iter().map(Tag::letters));
    for n in m.nodes.iter().filter(|n| n.placed) {
        let ((x, y), below) = (n.pos, n.pos.1 + HALF);
        taken.push((x - HALF, y - HALF, x + HALF, below));
        for (s, font, bottom) in [
            (&n.name, (11.0, true), 18.0),
            (&n.label, (9.5, false), 31.0),
        ] {
            if !s.is_empty() {
                let w = metrics(&text_layout(cr, s, font.0, font.1)).0 / 2.0 + 3.0;
                taken.push((x - w, below, x + w, below + bottom));
            }
        }
    }
    for (c, near, addresses) in addressed {
        let mut t = Tag::new(cr, &c.name, Says::Addresses, addresses, p.accent);
        t.rect = place_near(near, (t.rect.2 - t.rect.0, t.rect.3 - t.rect.1), &taken);
        taken.push(t.letters());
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

fn draw_cable(cr: &cairo::Context, m: &Model, p: &Palette, c: &SceneCable, interactive: bool) {
    let Some(path) = m.cable_path(c) else {
        return;
    };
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
    // the ends: one LED each (state, defects), flashing with the traffic
    let flash = m.flashing.contains(&c.name);
    for (left, l) in [(true, la), (false, lb)] {
        let e = path.near(left, 9.0);
        let fill = match l {
            Led::Dark => None,
            Led::Green => Some(p.on),
            Led::Amber => Some(p.sleeping),
            Led::Red => Some(p.off),
        };
        if flash && fill.is_some() {
            set_a(cr, fill.unwrap_or(p.on), 0.35);
            cr.arc(e.0, e.1, 7.5, 0.0, 2.0 * std::f64::consts::PI);
            cr.fill().ok();
        }
        set(cr, fill.unwrap_or(p.background));
        cr.arc(e.0, e.1, 3.6, 0.0, 2.0 * std::f64::consts::PI);
        cr.fill_preserve().ok();
        set(cr, fill.unwrap_or(color));
        cr.set_line_width(1.2);
        cr.stroke().ok();
    }
}

fn draw_node(cr: &cairo::Context, p: &Palette, n: &VNode, selected: bool) {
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
    rounded(cr, x - HALF, y - HALF, 2.0 * HALF, 2.0 * HALF, 9.0);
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
    text_at(cr, p, &n.name, (x, y + HALF + 14.0), (11.0, true), p.text);
    if !n.label.is_empty() {
        text_at(cr, p, &n.label, (x, y + HALF + 27.0), (9.5, false), p.dim);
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
    for c in &m.cables {
        draw_cable(cr, m, p, c, o.interactive);
    }
    for t in cable_labels(cr, m, p) {
        t.draw(cr, p);
    }
    for n in m.nodes.iter().filter(|n| n.placed) {
        draw_node(cr, p, n, o.interactive && m.selection.contains(&n.name));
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
pub fn export_frame(m: &Model, p: &Palette, scale: f64) -> Result<(Model, f64, f64), cairo::Error> {
    let mut e = m.clone();
    e.zoom = scale;
    let margin = |r: Rect, by: f64| (r.0 - by, r.1 - by, r.2 + by, r.3 + by);
    let nodes = m.placed_bounds().unwrap_or((0.0, 0.0, 100.0, 100.0));
    let labels = cable_labels(&measuring()?, &e, p);
    let (l, t, r, b) = labels
        .iter()
        .map(|t| margin(t.rect, 10.0))
        .fold(margin(nodes, 40.0), |a, b| {
            (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
        });
    e.pan = (-l * scale, -t * scale);
    Ok((e, (r - l) * scale, (b - t) * scale))
}

/// Write the drawing as a PNG (at twice the size) or an SVG.
pub fn export(m: &Model, p: &Palette, path: &std::path::Path, svg: bool) -> Result<(), String> {
    let (e, w, h) = export_frame(m, p, if svg { 1.0 } else { 2.0 }).map_err(|e| e.to_string())?;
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
}
