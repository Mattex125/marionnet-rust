// What a key does in the window: the shortcuts, and what one that is held does only once.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The shortcuts of the whole window ([`app::SHORTCUTS`]) are GTK's, that shows them in the menus
//! too. It would obey them each time that a key that is held repeats, and (before libadwaita 1.7)
//! behind a dialog: here is what it does not hear of. Those that build the network
//! ([`app::TOPOLOGY_SHORTCUTS`]) are keys of the drawing, some of which mean something else in a
//! text: they are obeyed here.

use super::Ui;
use crate::app;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

/// The keys that act without being shortcuts: they press what has the keyboard, open its terminal
/// or its menu, rename it, delete it.
const ACTS: &[gdk::Key] = &[
    gdk::Key::Return,
    gdk::Key::KP_Enter,
    gdk::Key::space,
    gdk::Key::KP_Space,
    gdk::Key::Delete,
    gdk::Key::KP_Delete,
    gdk::Key::F2,
    gdk::Key::F10,
    gdk::Key::Menu,
];

/// Milliseconds. A key heard again after so long was let go meanwhile, and nobody heard it.
const LET_GO: u32 = 2500;

/// The shortcuts of a table of `app`, to be recognized: what is pressed, and its action.
struct Shortcuts(Vec<(gtk::ShortcutTrigger, &'static str)>);

impl Shortcuts {
    fn of(table: &[(&'static str, &[&str], &str, &str)]) -> Shortcuts {
        let trigger = |keys: &[&str]| gtk::ShortcutTrigger::parse_string(&keys.join("|"));
        let all = table
            .iter()
            .filter_map(|(a, k, _, _)| Some((trigger(k)?, *a)));
        Shortcuts(all.collect())
    }

    fn action(&self, pressed: &gdk::Event) -> Option<&'static str> {
        let is = |t: &gtk::ShortcutTrigger| t.trigger(pressed, false) != gdk::KeyMatch::None;
        self.0.iter().find(|(t, _)| is(t)).map(|(_, a)| *a)
    }
}

/// The keys that are down, and what one that is held does only once.
struct Held {
    ui: Weak<Ui>,
    /// Those of the whole window, and those of the drawing.
    shortcuts: (Shortcuts, Shortcuts),
    /// When each was heard last, and if it is writing since it was pressed.
    down: RefCell<BTreeMap<u32, (u32, bool)>>,
    /// The last press, and if it is obeyed.
    last: RefCell<Option<(gdk::Event, bool)>>,
}

impl Held {
    /// Hear the keys that go to this widget before anybody else: the window, and whoever takes
    /// the keyboard for itself, a menu or a dialog (which hears after the window, if that does).
    fn hears(self: &Rc<Self>, w: &gtk::Widget) {
        const NAME: &str = "held-keys";
        let ours = |c: glib::Object| {
            let c = c.downcast::<gtk::EventController>();
            c.is_ok_and(|c| c.name().as_deref() == Some(NAME))
        };
        let all = w.observe_controllers();
        if all.iter::<glib::Object>().flatten().any(ours) {
            return;
        }
        // (what is added to a widget last comes first)
        let ears = gtk::EventControllerKey::new();
        ears.set_name(Some(NAME));
        ears.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = self.clone();
        ears.connect_key_pressed(move |ears, key, code, _| match ears.current_event() {
            Some(pressed) if !me.obeys(&pressed, key, code) => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        });
        let me = self.clone();
        ears.connect_key_released(move |_, _, code, _| {
            me.down.borrow_mut().remove(&code);
        });
        w.add_controller(ears);
    }

    /// Does this press do what the key says?
    fn obeys(&self, pressed: &gdk::Event, key: gdk::Key, code: u32) -> bool {
        if let Some((e, obeyed)) = &*self.last.borrow() {
            if e.as_ptr() == pressed.as_ptr() {
                return *obeyed;
            }
        }
        let Some(ui) = self.ui.upgrade() else {
            return true;
        };
        let (now, mut writes) = (pressed.time(), ui.writing());
        let mut down = self.down.borrow_mut();
        let before = down.get(&code);
        let before = before.filter(|(t, _)| now.wrapping_sub(*t) < LET_GO);
        let held = before.is_some();
        // (what has opened a field does not answer in it)
        writes &= before.is_none_or(|(_, wrote)| *wrote);
        down.insert(code, (now, writes));
        let (window, drawing) = &self.shortcuts;
        let obeyed = if let Some(action) = window.action(pressed) {
            let goes_on = matches!(action, "win.zoom-in" | "win.zoom-out");
            (goes_on || !held) && ui.window.visible_dialog().is_none()
        } else {
            let acts = ACTS.contains(&key) || drawing.action(pressed).is_some();
            !(held && acts) || writes
        };
        self.last.replace(Some((pressed.clone(), obeyed)));
        obeyed
    }
}

impl Ui {
    pub(super) fn install_keys(self: &Rc<Self>) {
        let of = Shortcuts::of;
        let held = Rc::new(Held {
            ui: Rc::downgrade(self),
            shortcuts: (of(app::SHORTCUTS), of(app::TOPOLOGY_SHORTCUTS)),
            down: RefCell::default(),
            last: RefCell::default(),
        });
        held.hears(self.window.upcast_ref());
        let h = held.clone();
        self.window.connect_focus_widget_notify(move |w| {
            let focus = GtkWindowExt::focus(w);
            for t in [gtk::Popover::static_type(), adw::Dialog::static_type()] {
                if let Some(taker) = focus.as_ref().and_then(|f| f.ancestor(t)) {
                    h.hears(&taker);
                }
            }
        });
        // what is let go in another window is not heard (a menu that opens or closes is one only
        // for an instant, with the older GTK on X11)
        self.window.connect_is_active_notify(move |w| {
            let (w, held) = (w.downgrade(), held.clone());
            glib::timeout_add_local_once(Duration::from_millis(200), move || {
                if w.upgrade().is_some_and(|w| !w.is_active()) {
                    held.down.borrow_mut().clear();
                }
            });
        });
        self.install_topology_keys();
    }

    /// The keys of the page of the drawing, wherever the keyboard is in the window. They come
    /// before whoever has it: the lists of the panel have a Ctrl+Shift+A of their own.
    fn install_topology_keys(self: &Rc<Self>) {
        let all = gtk::ShortcutController::new();
        all.set_scope(gtk::ShortcutScope::Global);
        all.set_propagation_phase(gtk::PropagationPhase::Capture);
        let copy = gtk::KeyvalTrigger::new(gdk::Key::c, gdk::ModifierType::CONTROL_MASK);
        for (trigger, action) in Shortcuts::of(app::TOPOLOGY_SHORTCUTS).0 {
            let (ui, copies) = (Rc::downgrade(self), trigger.equal(&copy));
            let act = gtk::CallbackAction::new(move |_, _| match ui.upgrade() {
                Some(ui) if ui.takes_topology_key(copies) => {
                    ui.act_by_key(action);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            });
            all.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(act)));
        }
        self.split.add_controller(all);
    }

    /// Is a key for the drawing? Not in the other views (whose page the newer libadwaita puts in
    /// the place of this one little by little), nor when a text wants it, nor while a dialog is
    /// open or something is being dragged. (A menu keeps its keys by itself.)
    fn takes_topology_key(&self, copies: bool) -> bool {
        !self.table_shown()
            && !self.text_wants_key(copies)
            && self.window.visible_dialog().is_none()
            && !self.canvas.held()
    }

    /// Is a key for the text that has the keyboard? Any, while something is being written in it,
    /// and the one that `copies` when a part of it is selected. A field of the panel keeps the
    /// keyboard once its `+` is pressed too, or what was written in it is given with Enter: then
    /// it wants none.
    fn text_wants_key(&self, copies: bool) -> bool {
        let Some(focus) = GtkWindowExt::focus(&self.window) else {
            return false;
        };
        let written = self.field_being_written(&focus);
        let (written, selected) = if let Some(label) = focus.downcast_ref::<gtk::Label>() {
            (false, label.selection_bounds().is_some())
        } else if let Some(view) = focus.downcast_ref::<gtk::TextView>() {
            (view.is_editable(), view.buffer().has_selection())
        } else if let Some(text) = focus.downcast_ref::<gtk::Text>() {
            (written.unwrap_or(true), text.selection_bounds().is_some())
        } else {
            // (the button that gives what is written)
            (written.unwrap_or(false), false)
        };
        written || (copies && selected)
    }

    /// The keyboard is in a text. (A cell that is not being edited is none.)
    fn writing(&self) -> bool {
        let text = |w: gtk::Widget| w.is::<gtk::Text>() || w.is::<gtk::TextView>();
        GtkWindowExt::focus(&self.window).is_some_and(text)
    }

    /// The keys that follow are for what this one adds: the arrows, F2, Delete, and Escape for a
    /// cable.
    fn act_by_key(&self, action: &str) {
        self.canvas.area.grab_focus();
        if let Ok((name, target)) = gio::Action::parse_detailed_name(action) {
            let _ = WidgetExt::activate_action(&self.window, &name, target.as_ref());
        }
    }
}
