// The topology canvas: a drawing area, its gestures, and its view-model.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The widget only translates gestures into calls on the [`model::Model`] and draws it with
//! [`draw`]. What has to reach the core (moved components, the view) leaves through the
//! callbacks the window installs; the canvas never talks to the core itself.
//!
//! Gestures: a click selects (Ctrl adds or removes), a drag on a component moves the
//! selection (aligned on the others' axes, else on the grid; Alt moves freely), a drag on the
//! background draws a rubber band (Shift or Ctrl adds to the selection), the middle button or
//! the wheel pans, Ctrl+wheel and pinch zoom at the pointer. Keys: Ctrl+A, Escape, arrows
//! (Shift: ×10), Ctrl+0 (fit), Ctrl+1 (100 %), Ctrl+plus/minus, Delete, F2.
//!
//! Editing: with the cable tool a drag from a component to another asks for a cable, and so do
//! two clicks, one on each; a kind dropped from the dock asks for a component; a secondary click
//! asks for a context menu. The window does the asking (to the core) through the callbacks.

pub mod draw;
pub mod model;

use crate::scene::Scene;
use draw::{Overlay, Palette, Says};
use gtk::prelude::*;
use gtk::{gdk, glib};
use marionnet_core::layout::View;
use model::Model;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub type Positions = Vec<(String, f64, f64)>;
type Point = (f64, f64);
type ConnectFn = Box<dyn Fn(String, String, Point)>;
type DropFn = Box<dyn Fn(String, Point)>;
type ContextFn = Box<dyn Fn(Target, Point)>;
type ActivateFn = Box<dyn Fn(String)>;

enum Drag {
    None,
    Move {
        /// Where the component under the pointer was, and the world point it was taken by.
        anchor_start: (f64, f64),
        taken: (f64, f64),
        starts: BTreeMap<String, (f64, f64)>,
        moved: bool,
        /// The offset so far (a refresh during the drag puts it back).
        delta: (f64, f64),
    },
    Rubber {
        start: (f64, f64),
        base: BTreeSet<String>,
    },
    Pan {
        start: (f64, f64),
    },
    Wire {
        from: String,
        start: (f64, f64),
        to: (f64, f64),
        /// It has been away from where it began: no click.
        away: bool,
    },
}

impl Drag {
    /// What is being dragged has the names that there are now.
    fn rename(&mut self, now: impl Fn(String) -> String) {
        use std::mem::take;
        match self {
            Drag::Move { starts, .. } => {
                let all = take(starts).into_iter();
                *starts = all.map(|(n, at)| (now(n), at)).collect();
            }
            Drag::Rubber { base, .. } => *base = take(base).into_iter().map(now).collect(),
            Drag::Wire { from, .. } => *from = now(take(from)),
            Drag::None | Drag::Pan { .. } => {}
        }
    }
}

/// The cable tool: the primary button draws cables, instead of selecting and moving.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tool {
    #[default]
    Off,
    /// Until it is left.
    Cables,
    /// For one cable.
    OneCable,
}

/// What a secondary click is on.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Node(String),
    Cable(String),
    /// The background, at this world point.
    Background((f64, f64)),
}

#[derive(Default)]
struct Callbacks {
    positions: Option<Box<dyn Fn(Positions)>>,
    view: Option<Box<dyn Fn(View)>>,
    selection: Option<Box<dyn Fn(BTreeSet<String>)>>,
    /// A cable drawn from a component to another (released at this screen point).
    connect: Option<ConnectFn>,
    /// A kind dropped at a world point.
    dropped: Option<DropFn>,
    /// A secondary click, at a screen point.
    context: Option<ContextFn>,
    /// A double click on a component.
    activate: Option<ActivateFn>,
}

pub struct Canvas {
    pub area: gtk::DrawingArea,
    model: RefCell<Model>,
    overlay: RefCell<Overlay>,
    drag: RefCell<Drag>,
    callbacks: Rc<RefCell<Callbacks>>,
    /// The view to set once the area has a size: `Some(None)` = fit.
    pending_view: RefCell<Option<Option<View>>>,
    /// The view is one that the user chose (or that the project has), not everything in sight.
    own_view: Cell<bool>,
    /// The width of the area for which the selection is in sight, and how much the view has
    /// gone to the left for that.
    width: Cell<f64>,
    aside: Cell<f64>,
    /// Where on the screen, and when, the primary button was pressed; how far the pointer has
    /// gone since, if it has moved, and whether what it drags is aligned.
    pressed: Cell<((f64, f64), Option<Instant>)>,
    dragged: Cell<Option<(f64, f64, bool)>>,
    /// Bumped at each view change: only the last one is reported, once the gesture settles.
    view_generation: Rc<Cell<u64>>,
    pointer: Cell<(f64, f64)>,
    pointer_here: Cell<bool>,
    pinch_start: Cell<f64>,
    tool: Cell<Tool>,
    /// The component where a cable begins that follows the pointer, until another is clicked.
    wire_from: RefCell<Option<String>>,
}

impl Canvas {
    pub fn new() -> Rc<Canvas> {
        let area = gtk::DrawingArea::builder()
            .hexpand(true)
            .vexpand(true)
            .focusable(true)
            .can_focus(true)
            .accessible_role(gtk::AccessibleRole::Img)
            .build();
        area.update_property(&[gtk::accessible::Property::Label("Network topology")]);
        let c = Rc::new(Canvas {
            area,
            model: RefCell::default(),
            overlay: RefCell::new(Overlay {
                interactive: true,
                ..Overlay::default()
            }),
            drag: RefCell::new(Drag::None),
            callbacks: Rc::default(),
            pending_view: RefCell::default(),
            own_view: Cell::new(false),
            width: Cell::new(0.0),
            aside: Cell::new(0.0),
            pressed: Cell::new(((0.0, 0.0), None)),
            dragged: Cell::new(None),
            view_generation: Rc::default(),
            pointer: Cell::new((0.0, 0.0)),
            pointer_here: Cell::new(false),
            pinch_start: Cell::new(1.0),
            tool: Cell::default(),
            wire_from: RefCell::default(),
        });
        c.install();
        c
    }

    // ---- what the window sees ---------------------------------------------------------------

    pub fn model(&self) -> Model {
        self.model.borrow().clone()
    }

    pub fn on_positions(&self, f: impl Fn(Positions) + 'static) {
        self.callbacks.borrow_mut().positions = Some(Box::new(f));
    }

    pub fn on_view(&self, f: impl Fn(View) + 'static) {
        self.callbacks.borrow_mut().view = Some(Box::new(f));
    }

    pub fn on_selection(&self, f: impl Fn(BTreeSet<String>) + 'static) {
        self.callbacks.borrow_mut().selection = Some(Box::new(f));
    }

    pub fn on_connect(&self, f: impl Fn(String, String, (f64, f64)) + 'static) {
        self.callbacks.borrow_mut().connect = Some(Box::new(f));
    }

    pub fn on_drop(&self, f: impl Fn(String, (f64, f64)) + 'static) {
        self.callbacks.borrow_mut().dropped = Some(Box::new(f));
    }

    pub fn on_activate(&self, f: impl Fn(String) + 'static) {
        self.callbacks.borrow_mut().activate = Some(Box::new(f));
    }

    /// Traffic on a cable: its LEDs flash for a moment.
    pub fn flash(self: &Rc<Self>, cable: &str) {
        if !self.model.borrow_mut().flashing.insert(cable.to_string()) {
            return; // already flashing
        }
        self.area.queue_draw();
        let weak = Rc::downgrade(self);
        let cable = cable.to_string();
        glib::timeout_add_local_once(Duration::from_millis(180), move || {
            if let Some(c) = weak.upgrade() {
                c.model.borrow_mut().flashing.remove(&cable);
                c.area.queue_draw();
            }
        });
    }

    pub fn on_context(&self, f: impl Fn(Target, (f64, f64)) + 'static) {
        self.callbacks.borrow_mut().context = Some(Box::new(f));
    }

    /// Take or leave the cable tool; `from`: the component where a cable begins at once. What was
    /// being drawn with it is given up.
    pub fn set_tool(&self, tool: Tool, from: Option<&str>) {
        self.tool.set(tool);
        let drawing = matches!(*self.drag.borrow(), Drag::Wire { .. });
        if drawing {
            *self.drag.borrow_mut() = Drag::None;
        }
        self.begin_wire(from);
        let cursor = match tool {
            Tool::Off => "default",
            _ => "crosshair",
        };
        self.area.set_cursor_from_name(Some(cursor));
    }

    pub fn tool(&self) -> Tool {
        self.tool.get()
    }

    /// The component where a cable begins that waits for a second click.
    pub fn wire_from(&self) -> Option<String> {
        self.wire_from.borrow().clone()
    }

    /// Something is being dragged: the primary button is held on the drawing, or the middle one.
    pub fn held(&self) -> bool {
        !matches!(*self.drag.borrow(), Drag::None)
    }

    /// Where each component is.
    pub fn places(&self) -> Positions {
        self.model.borrow().positions()
    }

    /// The world point at the centre of the visible area.
    pub fn center(&self) -> (f64, f64) {
        let (w, h) = self.size();
        self.model.borrow().to_world((w / 2.0, h / 2.0))
    }

    /// A component or a cable is being renamed: until a scene shows the new name it stays
    /// selected, and a component keeps its place (`false`: the renaming was refused).
    pub fn expect_rename(&self, old: &str, new: &str, on: bool) {
        let mut m = self.model.borrow_mut();
        if on {
            m.renamed.insert(new.to_string(), old.to_string());
        } else {
            m.renamed.remove(new);
        }
    }

    pub fn select_cable(&self, name: Option<&str>) {
        {
            let mut m = self.model.borrow_mut();
            m.selected_cable = name.map(String::from);
            if name.is_some() {
                m.selection.clear();
            }
        }
        self.selection_changed();
        self.area.queue_draw();
    }

    /// A new scene; `fresh` for another project (its saved view, or everything in sight).
    /// Returns whether there is something for Graphviz to place.
    pub fn set_scene(&self, scene: &Scene, fresh: bool) -> bool {
        let before = self.model.borrow().selection.clone();
        let mut names = BTreeMap::new();
        let added = {
            let mut m = self.model.borrow_mut();
            let chosen = m.selection.iter();
            let new: Vec<String> = chosen.filter(|n| !m.shows(n)).cloned().collect();
            let there = |n: &str| scene.nodes.iter().any(|m| m.name == n);
            let renamed = m.renamed.iter().filter(|(new, _)| there(new));
            names.extend(renamed.map(|(new, old)| (old.clone(), new.clone())));
            m.apply(scene, fresh);
            new.iter().any(|n| m.node(n).is_some())
        };
        // where a cable begins, and what is being dragged, may have another name now
        let now = |name: String| names.get(&name).cloned().unwrap_or(name);
        let from = self.wire_from.take().map(now);
        self.drag.borrow_mut().rename(now);
        // a drag under way: what is being moved stays where the pointer has it
        if let Drag::Move { starts, delta, .. } = &*self.drag.borrow() {
            if !fresh {
                self.model.borrow_mut().move_from(starts, *delta);
            }
        }
        // no cable begins where there is nothing any more
        *self.wire_from.borrow_mut() = from.filter(|n| !fresh && self.model.borrow().expects(n));
        if fresh {
            let view = scene.layout.as_ref().and_then(|l| l.view);
            *self.pending_view.borrow_mut() = Some(view);
            self.apply_pending_view();
        }
        if added {
            self.show_selection();
        }
        if self.model.borrow().selection != before {
            self.selection_changed();
        }
        self.area.queue_draw();
        self.model.borrow().to_place()
    }

    /// Positions from Graphviz (see [`Model::place`]); `all` for auto-arrange, which is a
    /// move like any other (reported). A drawing which is all Graphviz's stays in sight as it
    /// grows, and what it puts beside the components that have their place is in sight too,
    /// unless the user is looking elsewhere.
    pub fn place(&self, dot: &std::collections::HashMap<String, (f64, f64)>, all: bool) {
        let had_any = self.model.borrow().placed_bounds().is_some();
        self.model.borrow_mut().place(dot, all);
        let (chosen, hidden) = {
            let m = self.model.borrow();
            let hidden = |n: &model::VNode| !n.chosen && !m.in_sight(n, self.size());
            (m.nodes.iter().any(|n| n.chosen), m.nodes.iter().any(hidden))
        };
        // (as in `set_scene`)
        if let Drag::Move { starts, delta, .. } = &*self.drag.borrow() {
            self.model.borrow_mut().move_from(starts, *delta);
        }
        if all {
            self.report_positions();
        }
        if all || !had_any || (!self.own_view.get() && (!chosen || hidden)) {
            *self.pending_view.borrow_mut() = Some(None);
            self.apply_pending_view();
        }
        self.area.queue_draw();
    }

    /// Select these components, and nothing else.
    pub fn select(&self, names: &[&str]) {
        {
            let mut m = self.model.borrow_mut();
            m.selection = names.iter().map(|s| s.to_string()).collect();
            m.selected_cable = None;
        }
        self.selection_changed();
        self.area.queue_draw();
    }

    /// Select a component that was just added, and have it in sight. The scene that shows it
    /// may be here already, or come in a moment ([`Canvas::set_scene`]).
    pub fn select_added(&self, name: &str) {
        let drawn = self.expect_added(name);
        self.select(&[name]);
        if drawn {
            self.show_selection();
        }
    }

    /// The same for a cable (its ends are in sight, or were).
    pub fn select_added_cable(&self, name: &str) {
        self.expect_added(name);
        self.select_cable(Some(name));
    }

    /// Is what was just added drawn already? If not, a scene that was read before it was added
    /// does not unselect it.
    fn expect_added(&self, name: &str) -> bool {
        let drawn = self.draws(name);
        if !drawn {
            self.expect_rename(name, name, true);
        }
        drawn
    }

    /// Is this component, or cable, in the drawing? What was just added is a moment later.
    pub fn draws(&self, name: &str) -> bool {
        let m = self.model.borrow();
        m.shows(name) || m.cables.iter().any(|c| c.name == name)
    }

    /// Move components by a world offset, as a drag would (reported).
    pub fn move_nodes(&self, names: &[&str], dx: f64, dy: f64) {
        let set: BTreeSet<String> = names.iter().map(|s| s.to_string()).collect();
        let starts = self.model.borrow().starts(&set);
        self.model.borrow_mut().move_from(&starts, (dx, dy));
        self.report_positions();
        self.area.queue_draw();
    }

    pub fn zoom_by(&self, factor: f64) {
        let (w, h) = self.size();
        self.model.borrow_mut().zoom_at(factor, (w / 2.0, h / 2.0));
        self.view_changed();
    }

    pub fn pan_by(&self, dx: f64, dy: f64) {
        {
            let mut m = self.model.borrow_mut();
            m.pan = (m.pan.0 + dx, m.pan.1 + dy);
        }
        self.view_changed();
    }

    pub fn fit(&self) {
        let (w, h) = self.size();
        self.model.borrow_mut().fit(w, h);
        self.view_changed();
        self.own_view.set(false);
    }

    pub fn reset_zoom(&self) {
        let (w, h) = self.size();
        let c = self.model.borrow().to_world((w / 2.0, h / 2.0));
        let mut m = self.model.borrow_mut();
        m.zoom = 1.0;
        m.center_on(c, w, h);
        drop(m);
        self.view_changed();
    }

    pub fn set_labels(&self, labels: marionnet_core::layout::Labels) {
        self.model.borrow_mut().labels = labels;
        self.area.queue_draw();
    }

    pub fn palette(&self) -> Palette {
        if adw::StyleManager::default().is_dark() {
            Palette::dark()
        } else {
            Palette::light()
        }
    }

    // ---- internals ---------------------------------------------------------------------------

    fn size(&self) -> (f64, f64) {
        (
            f64::from(self.area.width().max(1)),
            f64::from(self.area.height().max(1)),
        )
    }

    fn apply_pending_view(&self) {
        if self.area.width() <= 1 || self.area.height() <= 1 {
            return; // at the first size
        }
        if self.model.borrow().placed_bounds().is_none() && !self.model.borrow().nodes.is_empty() {
            return; // once placed
        }
        let Some(v) = self.pending_view.borrow_mut().take() else {
            return;
        };
        let (w, h) = self.size();
        self.own_view.set(v.is_some());
        self.aside.set(0.0);
        match v {
            Some(v) => self.model.borrow_mut().set_view(v, w, h),
            None => self.model.borrow_mut().fit(w, h),
        }
        self.drag_again();
        self.area.queue_draw();
    }

    fn report_positions(&self) {
        if let Some(f) = &self.callbacks.borrow().positions {
            f(self.places());
        }
    }

    fn selection_changed(&self) {
        let s = self.model.borrow().selection.clone();
        if let Some(f) = &self.callbacks.borrow().selection {
            f(s);
        }
    }

    /// The cable at a world point: the one whose label is read there, else the nearest line.
    fn cable_at(&self, w: (f64, f64)) -> Option<String> {
        let m = self.model.borrow();
        let labels = draw::cable_labels(&m, &self.palette());
        let read = |t: &&draw::Tag| t.says != Says::Addresses && t.has(w);
        match labels.iter().rev().find(read) {
            Some(t) => Some(t.cable.clone()),
            None => m.cable_at(w, 6.0).map(String::from),
        }
    }

    /// The area has another width: the properties open beside it, or close. What is selected
    /// stays in sight: the view goes aside as much as it takes, and comes back with the room.
    fn resized(&self) {
        if self.held() {
            return; // once it is let go: what is dragged stays under the pointer
        }
        let (width, _) = self.size();
        let room = width - self.width.replace(width);
        let aside = self.aside.get();
        let by = if room < 0.0 {
            self.out_of_sight().0.min(0.0)
        } else {
            room.min(aside)
        };
        self.model.borrow_mut().pan.0 += by;
        self.aside.set(aside - by);
        self.area.queue_draw();
    }

    /// What is selected was moved, or just added: the view goes where it is seen, by the least.
    fn show_selection(&self) {
        let (dx, dy) = self.out_of_sight();
        let mut m = self.model.borrow_mut();
        m.pan = (m.pan.0 + dx, m.pan.1 + dy);
        drop(m);
        self.area.queue_draw();
    }

    /// How much the view has to move for what is selected to be in sight.
    fn out_of_sight(&self) -> (f64, f64) {
        let m = self.model.borrow();
        let Some((l, t, r, b)) = m.selected_box() else {
            return (0.0, 0.0);
        };
        let ((l, t), (r, b), (w, h)) = (m.to_screen((l, t)), m.to_screen((r, b)), self.size());
        let by = |from: f64, to: f64, size: f64| {
            let (first, last) = (model::GRID - from, size - model::GRID - to);
            if first <= last {
                0f64.clamp(first, last)
            } else if from < size && to > 0.0 {
                0.0 // there is no room for all, and a part is seen
            } else {
                first
            }
        };
        (by(l, r, w), by(t, b, h))
    }

    /// Is what is selected, or a part of it, in the last `width` points of the drawing?
    pub fn selected_within(&self, width: f64) -> bool {
        let m = self.model.borrow();
        let right = m.selected_box().map(|b| m.to_screen((b.2, 0.0)).0);
        right.is_some_and(|x| x > self.size().0 - width)
    }

    /// Until the primary button is let go, and too late for a click to be the second of two.
    pub async fn let_go(&self) {
        let twice = self.area.settings().gtk_double_click_time().max(0);
        let twice = Duration::from_millis(twice.unsigned_abs().into());
        loop {
            let since = self.pressed.get().1.map(|t| t.elapsed());
            let wait = match since.and_then(|t| twice.checked_sub(t)) {
                Some(rest) => rest,
                None if self.held() => Duration::from_millis(50),
                None => return,
            };
            glib::timeout_future(wait.max(Duration::from_millis(1))).await;
        }
    }

    /// The view has moved: what is dragged stays under the pointer.
    fn drag_again(&self) {
        let still = matches!(*self.drag.borrow(), Drag::None | Drag::Pan { .. });
        if let Some((dx, dy, aligned)) = self.dragged.get().filter(|_| !still) {
            self.drag_to(dx, dy, aligned);
        }
    }

    /// A cable begins at this component, or none does any more.
    fn begin_wire(&self, from: Option<&str>) {
        *self.wire_from.borrow_mut() = from.map(String::from);
        self.area.queue_draw();
    }

    /// The cable being drawn, in the world: the one under the button, or the one that follows the
    /// pointer until a second component is clicked.
    pub fn wire(&self) -> Option<((f64, f64), (f64, f64))> {
        let drawn = self.overlay.borrow().wire;
        if drawn.is_some() || !self.pointer_here.get() {
            return drawn;
        }
        let m = self.model.borrow();
        let from = self
            .wire_from
            .borrow()
            .as_ref()
            .and_then(|n| m.node(n))?
            .pos;
        Some((from, m.to_world(self.pointer.get())))
    }

    /// The pointer is here on the drawing, or it has left it (and the tests').
    pub fn point(&self, at: Option<(f64, f64)>) {
        if let Some(at) = at {
            self.pointer.set(at);
        }
        self.pointer_here.set(at.is_some());
        if self.wire_from.borrow().is_some() {
            self.area.queue_draw();
        }
    }

    /// Ask for a cable from a component to another; it was drawn to this point of the world.
    fn ask_cable(&self, from: String, to: String, at: (f64, f64)) {
        self.begin_wire(None);
        let at = self.model.borrow().to_screen(at);
        if let Some(f) = &self.callbacks.borrow().connect {
            f(from, to, at);
        }
    }

    /// Redraw, and report the view once it has not changed for a moment.
    fn view_changed(self: &Canvas) {
        self.area.queue_draw();
        self.own_view.set(true);
        self.aside.set(0.0);
        self.drag_again();
        let g = self.view_generation.get() + 1;
        self.view_generation.set(g);
        let (w, h) = self.size();
        let view = self.model.borrow().view(w, h);
        let (callbacks, generation) = (self.callbacks.clone(), self.view_generation.clone());
        glib::timeout_add_local_once(Duration::from_millis(600), move || {
            if generation.get() == g {
                if let Some(f) = &callbacks.borrow().view {
                    f(view);
                }
            }
        });
    }

    fn install(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.area.set_draw_func(move |area, cr, w, h| {
            if let Some(c) = weak.upgrade() {
                let p = c.palette();
                let (w, h) = (f64::from(w), f64::from(h));
                let mut over = c.overlay.borrow().clone();
                over.wire = c.wire();
                draw::draw(cr, &c.model.borrow(), &p, &over, w, h);
                if area.has_visible_focus() {
                    draw::focus_ring(cr, &p, w, h);
                }
            }
        });
        // (the keyboard's focus comes and goes)
        self.area
            .connect_state_flags_changed(|area, _| area.queue_draw());
        let weak = Rc::downgrade(self);
        self.area.connect_resize(move |_, _, _| {
            if let Some(c) = weak.upgrade() {
                c.apply_pending_view();
                c.resized();
            }
        });
        let weak = Rc::downgrade(self);
        adw::StyleManager::default().connect_dark_notify(move |_| {
            if let Some(c) = weak.upgrade() {
                c.area.queue_draw();
            }
        });

        // pointer position (zoom at the pointer, a cable that follows it)
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, x, y| {
            if let Some(c) = weak.upgrade() {
                c.point(Some((x, y)));
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_enter(move |_, x, y| {
            if let Some(c) = weak.upgrade() {
                c.point(Some((x, y)));
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            if let Some(c) = weak.upgrade() {
                c.point(None);
            }
        });
        self.area.add_controller(motion);

        // primary button: select, move, rubber band
        let drag = gtk::GestureDrag::builder()
            .button(gdk::BUTTON_PRIMARY)
            .build();
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |g, x, y| {
            if let Some(c) = weak.upgrade() {
                c.area.grab_focus();
                let state = g.current_event_state();
                c.press((x, y), state);
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |g, dx, dy| {
            if let Some(c) = weak.upgrade() {
                let free = g
                    .current_event_state()
                    .contains(gdk::ModifierType::ALT_MASK);
                c.drag_to(dx, dy, !free);
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(c) = weak.upgrade() {
                c.release();
            }
        });
        self.area.add_controller(drag);

        // middle button: pan
        let pan = gtk::GestureDrag::builder()
            .button(gdk::BUTTON_MIDDLE)
            .build();
        let weak = Rc::downgrade(self);
        pan.connect_drag_begin(move |_, _, _| {
            if let Some(c) = weak.upgrade() {
                let p = c.model.borrow().pan;
                *c.drag.borrow_mut() = Drag::Pan { start: p };
            }
        });
        let weak = Rc::downgrade(self);
        pan.connect_drag_update(move |_, dx, dy| {
            if let Some(c) = weak.upgrade() {
                c.drag_to(dx, dy, false);
            }
        });
        let weak = Rc::downgrade(self);
        pan.connect_drag_end(move |_, _, _| {
            if let Some(c) = weak.upgrade() {
                c.release();
            }
        });
        self.area.add_controller(pan);

        // wheel: pan, Ctrl+wheel: zoom
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let weak = Rc::downgrade(self);
        scroll.connect_scroll(move |s, dx, dy| {
            let Some(c) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if s.current_event_state()
                .contains(gdk::ModifierType::CONTROL_MASK)
            {
                let f = (-dy * 0.15).exp();
                c.model.borrow_mut().zoom_at(f, c.pointer.get());
                c.view_changed();
            } else {
                c.pan_by(-dx * 40.0, -dy * 40.0);
            }
            glib::Propagation::Stop
        });
        self.area.add_controller(scroll);

        // pinch
        let pinch = gtk::GestureZoom::new();
        let weak = Rc::downgrade(self);
        pinch.connect_begin(move |_, _| {
            if let Some(c) = weak.upgrade() {
                c.pinch_start.set(1.0);
            }
        });
        let weak = Rc::downgrade(self);
        pinch.connect_scale_changed(move |g, scale| {
            if let Some(c) = weak.upgrade() {
                let f = scale / c.pinch_start.get();
                c.pinch_start.set(scale);
                let at = g.bounding_box_center().unwrap_or(c.pointer.get());
                c.model.borrow_mut().zoom_at(f, at);
                c.view_changed();
            }
        });
        self.area.add_controller(pinch);

        // a kind from the dock
        let drop = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::COPY);
        let weak = Rc::downgrade(self);
        drop.connect_drop(move |_, value, x, y| {
            let (Some(c), Ok(kind)) = (weak.upgrade(), value.get::<String>()) else {
                return false;
            };
            let w = c.model.borrow().to_world((x, y));
            if let Some(f) = &c.callbacks.borrow().dropped {
                f(kind, w);
            }
            true
        });
        self.area.add_controller(drop);

        // double click on a component
        let twice = gtk::GestureClick::builder()
            .button(gdk::BUTTON_PRIMARY)
            .build();
        let weak = Rc::downgrade(self);
        twice.connect_pressed(move |_, n, x, y| {
            let Some(c) = weak.upgrade() else { return };
            if n != 2 || c.tool.get() != Tool::Off {
                return;
            }
            let w = c.model.borrow().to_world((x, y));
            let hit = c.model.borrow().node_at(w).map(String::from);
            if let Some(name) = hit {
                let callbacks = c.callbacks.clone();
                if let Some(f) = &callbacks.borrow().activate {
                    f(name);
                };
            }
        });
        self.area.add_controller(twice);

        // secondary click: a context menu
        let menu = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        let weak = Rc::downgrade(self);
        menu.connect_pressed(move |_, _, x, y| {
            let Some(c) = weak.upgrade() else { return };
            let w = c.model.borrow().to_world((x, y));
            let node = c.model.borrow().node_at(w).map(String::from);
            let target = if let Some(n) = node {
                Target::Node(n)
            } else if let Some(k) = c.cable_at(w) {
                Target::Cable(k)
            } else {
                Target::Background(w)
            };
            match &target {
                Target::Node(n) => {
                    if !c.model.borrow().selection.contains(n) {
                        c.select(&[n.as_str()]);
                    }
                }
                Target::Cable(k) => c.select_cable(Some(k)),
                Target::Background(_) => {}
            }
            let callbacks = c.callbacks.clone();
            if let Some(f) = &callbacks.borrow().context {
                f(target, (x, y));
            };
        });
        self.area.add_controller(menu);

        // keys
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(c) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if c.key(key, state) {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        self.area.add_controller(keys);
    }

    /// The primary button is pressed here (and the tests').
    pub fn press(&self, at: (f64, f64), state: gdk::ModifierType) {
        self.pressed.set((at, Some(Instant::now())));
        self.dragged.set(None);
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        let w = self.model.borrow().to_world(at);
        let hit = self.model.borrow().node_at(w).map(String::from);
        if self.tool.get() != Tool::Off {
            if let Some(from) = hit {
                let (start, to, away) = (w, w, false);
                let wire = Drag::Wire {
                    from,
                    start,
                    to,
                    away,
                };
                *self.drag.borrow_mut() = wire;
            }
            return;
        }
        let cable = match hit {
            None => self.cable_at(w),
            Some(_) => None,
        };
        if let Some(c) = cable {
            self.select_cable(Some(&c));
            return;
        }
        let mut m = self.model.borrow_mut();
        let had_cable = m.selected_cable.take().is_some();
        let before = m.selection.clone();
        let drag = match hit {
            Some(name) => {
                if ctrl && m.selection.contains(&name) {
                    m.selection.remove(&name);
                    Drag::None
                } else {
                    if !m.selection.contains(&name) {
                        if !(ctrl || shift) {
                            m.selection.clear();
                        }
                        m.selection.insert(name.clone());
                    }
                    let anchor_start = m.node(&name).map(|n| n.pos).unwrap_or(w);
                    Drag::Move {
                        anchor_start,
                        taken: w,
                        starts: m.starts(&m.selection),
                        moved: false,
                        delta: (0.0, 0.0),
                    }
                }
            }
            None => {
                let base = if ctrl || shift {
                    m.selection.clone()
                } else {
                    BTreeSet::new()
                };
                m.selection = base.clone();
                Drag::Rubber { start: w, base }
            }
        };
        let changed = had_cable || m.selection != before;
        drop(m);
        *self.drag.borrow_mut() = drag;
        if changed {
            self.selection_changed();
        }
        self.area.queue_draw();
    }

    /// The pointer is now this far from where the button was pressed (and the tests').
    pub fn drag_to(&self, dx: f64, dy: f64, snap: bool) {
        self.dragged.set(Some((dx, dy, snap)));
        // (in the world, for the view may move meanwhile: the wheel)
        let from = self.pressed.get().0;
        let here = self.model.borrow().to_world((from.0 + dx, from.1 + dy));
        let mut d = self.drag.borrow_mut();
        match &mut *d {
            Drag::None => {}
            Drag::Move {
                anchor_start,
                taken,
                starts,
                moved,
                delta: current,
            } => {
                let wanted = (
                    anchor_start.0 + here.0 - taken.0,
                    anchor_start.1 + here.1 - taken.1,
                );
                let keys: BTreeSet<String> = starts.keys().cloned().collect();
                let (p, guides) = self.model.borrow().snap(&keys, wanted, snap);
                let delta = (p.0 - anchor_start.0, p.1 - anchor_start.1);
                self.model.borrow_mut().move_from(starts, delta);
                *current = delta;
                *moved = *moved || delta != (0.0, 0.0);
                self.overlay.borrow_mut().guides = guides;
            }
            Drag::Rubber { start, base } => {
                let inside = self.model.borrow().in_rect(*start, here);
                self.model.borrow_mut().selection = base.union(&inside).cloned().collect();
                self.overlay.borrow_mut().rubber = Some((*start, here));
            }
            Drag::Wire {
                from,
                start,
                to,
                away,
            } => {
                *to = here;
                let m = self.model.borrow();
                *away = *away || m.node_at(here) != Some(from);
                let centre = m.node(from).map(|n| n.pos);
                let line = (centre.unwrap_or(*start), *to);
                self.overlay.borrow_mut().wire = away.then_some(line);
            }
            Drag::Pan { start } => {
                self.model.borrow_mut().pan = (start.0 + dx, start.1 + dy);
                drop(d);
                self.view_changed();
                return;
            }
        }
        self.area.queue_draw();
    }

    /// The button is let go (and the tests').
    pub fn release(&self) {
        let d = std::mem::replace(&mut *self.drag.borrow_mut(), Drag::None);
        {
            let mut o = self.overlay.borrow_mut();
            o.guides.clear();
            o.rubber = None;
            o.wire = None;
        }
        match d {
            Drag::Wire { from, to, away, .. } => {
                let over = self.model.borrow().node_at(to).map(String::from);
                let begun = self.wire_from();
                match over {
                    Some(b) if b != from => self.ask_cable(from, b, to),
                    // clicked: a cable that has begun ends here, or one begins
                    Some(_) if !away => match begun.filter(|a| *a != from) {
                        Some(a) => self.ask_cable(a, from, to),
                        None => self.begin_wire(Some(&from)),
                    },
                    _ => {}
                }
            }
            Drag::Move { moved: true, .. } => {
                self.report_positions();
                self.show_selection();
            }
            Drag::Rubber { .. } => self.selection_changed(),
            _ => {}
        }
        self.resized();
        self.area.queue_draw();
    }

    /// The context menu from the keyboard: of the selected cable, or of the (first) selected
    /// component, at its place; of the background, in the middle, when nothing is selected.
    pub fn keyboard_menu(&self) {
        let (target, at) = {
            let m = self.model.borrow();
            let (w, h) = self.size();
            if let Some(c) = m.selected_cable.clone() {
                let at = m
                    .cables
                    .iter()
                    .find(|x| x.name == c)
                    .and_then(|x| m.cable_path(x))
                    .map(|p| m.to_screen(p.middle(0.0)))
                    .unwrap_or((w / 2.0, h / 2.0));
                (Target::Cable(c), at)
            } else if let Some(n) = m.selection.iter().next().and_then(|n| m.node(n)) {
                (Target::Node(n.name.clone()), m.to_screen(n.pos))
            } else {
                (
                    Target::Background(m.to_world((w / 2.0, h / 2.0))),
                    (w / 2.0, h / 2.0),
                )
            }
        };
        let callbacks = self.callbacks.clone();
        if let Some(f) = &callbacks.borrow().context {
            f(target, at);
        };
    }

    /// A key is pressed (and the tests').
    pub fn key(&self, key: gdk::Key, state: gdk::ModifierType) -> bool {
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        let step = if shift {
            10.0 * model::GRID
        } else {
            model::GRID
        };
        let nudge = |dx: f64, dy: f64| {
            let sel: Vec<String> = self.model.borrow().selection.iter().cloned().collect();
            if sel.is_empty() {
                return;
            }
            let names: Vec<&str> = sel.iter().map(String::as_str).collect();
            self.move_nodes(&names, dx, dy);
            self.show_selection();
        };
        match key {
            gdk::Key::a | gdk::Key::A if ctrl && !shift => {
                let all: Vec<String> = self
                    .model
                    .borrow()
                    .nodes
                    .iter()
                    .map(|n| n.name.clone())
                    .collect();
                let names: Vec<&str> = all.iter().map(String::as_str).collect();
                self.select(&names);
            }
            gdk::Key::Escape => {
                self.select(&[]);
                if self.tool.get() != Tool::Off {
                    let _ = WidgetExt::activate_action(&self.area, "win.cable-tool", None);
                }
            }
            gdk::Key::Delete | gdk::Key::KP_Delete => {
                let _ = WidgetExt::activate_action(&self.area, "win.delete", None);
            }
            gdk::Key::Menu => self.keyboard_menu(),
            gdk::Key::Return | gdk::Key::KP_Enter => {
                let one = {
                    let m = self.model.borrow();
                    (m.selection.len() == 1)
                        .then(|| m.selection.iter().next().cloned())
                        .flatten()
                };
                if let Some(n) = one {
                    let callbacks = self.callbacks.clone();
                    if let Some(f) = &callbacks.borrow().activate {
                        f(n);
                    };
                }
            }
            gdk::Key::F10 if shift => self.keyboard_menu(),
            gdk::Key::F2 => {
                let _ = WidgetExt::activate_action(&self.area, "win.rename", None);
            }
            gdk::Key::_0 | gdk::Key::KP_0 if ctrl => self.fit(),
            gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add if ctrl => self.zoom_by(1.25),
            gdk::Key::minus | gdk::Key::KP_Subtract if ctrl => self.zoom_by(0.8),
            gdk::Key::Left => nudge(-step, 0.0),
            gdk::Key::Right => nudge(step, 0.0),
            gdk::Key::Up => nudge(0.0, -step),
            gdk::Key::Down => nudge(0.0, step),
            _ => return false,
        }
        true
    }
}
