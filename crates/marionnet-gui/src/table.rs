// A tree shown as a table: the treeviews of the core (interfaces, defects, snapshots,
// documents) in a column view, with in-cell editing.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Rows are flat, each with its depth (the first column is indented), its cells and which of
//! them may be edited. An edit ends in the callback with the row, the column and the text;
//! the table never changes a value by itself: the window sends the verb, and the next
//! refresh shows what the core kept.
//!
//! A refresh changes the rows that are different and leaves the others where they are: the
//! selection and the keyboard's focus stay on what the user chose. And a row never goes while
//! it has the focus: GTK (4.14) keeps it as the window's focus until the next frame, and if the
//! window becomes the active one before that, the program dies.
//!
//! What is written in a cell is given when the cell is left, with Enter or in any other way.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub depth: usize,
    pub cells: Vec<String>,
    pub editable: Vec<bool>,
    /// What the row is (e.g. node, port, direction), for the verbs.
    pub key: Vec<String>,
    /// What tells the row from any other (two states of a machine have the same key).
    pub id: String,
}

type EditFn = Box<dyn Fn(&Row, usize, String)>;
type MenuFn = Box<dyn Fn(&Row, f64, f64)>;
type MissedFn = Box<dyn Fn()>;
/// The cells that show a row at this moment, with their column. (By address: there are a thousand
/// of them, and they all go and come back when a row is taken away.)
type Shown = Rc<RefCell<HashMap<usize, (glib::WeakRef<gtk::ListItem>, usize)>>>;

pub struct Table {
    pub root: gtk::ScrolledWindow,
    pub view: gtk::ColumnView,
    /// The rows, each in an object of its own.
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    shown: Shown,
    on_edit: Rc<RefCell<Option<EditFn>>>,
    on_menu: Rc<RefCell<Option<MenuFn>>>,
    /// A refresh was skipped, because a cell was being edited (it would rebind the cell and
    /// lose the text): it is asked for again when the cell is left.
    missed: Rc<Cell<bool>>,
    on_missed: Rc<RefCell<Option<MissedFn>>>,
}

fn row_of(item: Option<glib::Object>) -> Option<Row> {
    let boxed = item?.downcast::<glib::BoxedAnyObject>().ok()?;
    let row = boxed.try_borrow::<Row>().ok()?.clone();
    Some(row)
}

/// Write in a cell what its row says.
fn fill(item: &gtk::ListItem, col: usize) {
    let label = item.child().and_downcast::<gtk::EditableLabel>();
    let (Some(label), Some(row)) = (label, row_of(item.item())) else {
        return;
    };
    let text = row.cells.get(col).map(String::as_str).unwrap_or("");
    if label.text() != text {
        label.set_text(text);
    }
    label.set_editable(row.editable.get(col).copied().unwrap_or(false));
    label.set_margin_start(if col == 0 { 18 * row.depth as i32 } else { 0 });
}

/// The cell that is being edited, if any.
fn edited(shown: &Shown) -> Option<gtk::EditableLabel> {
    shown.borrow().values().find_map(|(item, _)| {
        let cell = item.upgrade().and_then(|item| item.child());
        let cell = cell.and_downcast::<gtk::EditableLabel>();
        cell.filter(|cell| cell.is_editing())
    })
}

/// A cell gives what is written in it as soon as the keyboard goes elsewhere. GTK (4.14 to 4.22 at
/// least) does it a moment later, and takes the keyboard back with it: from the next cell, where
/// one is already writing, or from another view. And when the keyboard comes back to what had it,
/// because a dialog is closed or the view is shown again, it is for the cell: its text is not in
/// sight any more.
fn mind_the_keyboard(cell: &gtk::EditableLabel) {
    let focus = gtk::EventControllerFocus::new();
    let weak = cell.downgrade();
    focus.connect_contains_focus_notify(move |_| {
        let weak = weak.clone();
        // (now it is still going, and this is before anything else happens)
        glib::idle_add_local_full(glib::Priority::HIGH, move || {
            if let Some(cell) = weak.upgrade() {
                let focus = cell.root().and_then(|r| r.focus());
                let in_text = focus.is_some_and(|f| f.is_ancestor(&cell));
                if cell.is_editing() && !in_text {
                    cell.set_can_focus(false);
                    cell.stop_editing(true);
                    cell.set_can_focus(true);
                } else if in_text && !cell.is_editing() {
                    cell.grab_focus();
                }
            }
            glib::ControlFlow::Break
        });
    });
    cell.add_controller(focus);
}

impl Table {
    pub fn new(columns: &[&str]) -> Rc<Table> {
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::new(Some(store.clone()));
        let view = gtk::ColumnView::builder()
            .model(&selection)
            .reorderable(false)
            .show_row_separators(true)
            .css_classes(["data-table"])
            .build();
        let shown = Shown::default();
        let on_edit: Rc<RefCell<Option<EditFn>>> = Rc::default();
        let on_menu: Rc<RefCell<Option<MenuFn>>> = Rc::default();
        let missed: Rc<Cell<bool>> = Rc::default();
        let on_missed: Rc<RefCell<Option<MissedFn>>> = Rc::default();
        for (col, title) in columns.iter().enumerate() {
            let factory = gtk::SignalListItemFactory::new();
            let (e2, m2, sel2, view2) = (
                on_edit.clone(),
                on_menu.clone(),
                selection.clone(),
                view.downgrade(),
            );
            let (missed, on_missed) = (missed.clone(), on_missed.clone());
            factory.connect_setup(move |_, item| {
                let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                    return;
                };
                let label = gtk::EditableLabel::builder().hexpand(true).build();
                label.set_editable(false);
                // a secondary click: the menu of THIS row (selected first)
                let click = gtk::GestureClick::builder().button(3).build();
                let (weak, menu, sel, view) =
                    (item.downgrade(), m2.clone(), sel2.clone(), view2.clone());
                click.connect_pressed(move |g, _, x, y| {
                    let Some(item) = weak.upgrade() else { return };
                    let Some(row) = row_of(item.item()) else {
                        return;
                    };
                    sel.set_selected(item.position());
                    let (Some(w), Some(view)) = (g.widget(), view.upgrade()) else {
                        return;
                    };
                    let p = w
                        .compute_point(&view, &gtk::graphene::Point::new(x as f32, y as f32))
                        .map(|p| (f64::from(p.x()), f64::from(p.y())))
                        .unwrap_or((x, y));
                    let menu = menu.clone();
                    if let Some(f) = &*menu.borrow() {
                        f(&row, p.0, p.1);
                    };
                });
                label.add_controller(click);
                mind_the_keyboard(&label);
                let weak = item.downgrade();
                let edit = e2.clone();
                let (missed, on_missed) = (missed.clone(), on_missed.clone());
                label.connect_editing_notify(move |l| {
                    if l.is_editing() {
                        return;
                    }
                    let row = weak.upgrade().and_then(|item| row_of(item.item()));
                    let text = l.text().to_string();
                    let changed = row.filter(|r| r.cells.get(col) != Some(&text));
                    if let (Some(row), Some(f)) = (changed, &*edit.borrow()) {
                        f(&row, col, text);
                    }
                    if let (true, Some(f)) = (missed.take(), &*on_missed.borrow()) {
                        f();
                    }
                });
                item.set_child(Some(&label));
            });
            let cells = shown.clone();
            factory.connect_bind(move |_, item| {
                if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                    fill(item, col);
                    let at = item.as_ptr() as usize;
                    cells.borrow_mut().insert(at, (item.downgrade(), col));
                }
            });
            let cells = shown.clone();
            factory.connect_unbind(move |_, item| {
                cells.borrow_mut().remove(&(item.as_ptr() as usize));
            });
            let c = gtk::ColumnViewColumn::builder()
                .title(*title)
                .factory(&factory)
                .resizable(true)
                .expand(col > 0)
                .build();
            view.append_column(&c);
        }
        let root = gtk::ScrolledWindow::builder()
            .child(&view)
            .vexpand(true)
            .hexpand(true)
            .build();
        Rc::new(Table {
            root,
            view,
            store,
            selection,
            shown,
            on_edit,
            on_menu,
            missed,
            on_missed,
        })
    }

    pub fn on_edit(&self, f: impl Fn(&Row, usize, String) + 'static) {
        *self.on_edit.borrow_mut() = Some(Box::new(f));
    }

    pub fn on_menu(&self, f: impl Fn(&Row, f64, f64) + 'static) {
        *self.on_menu.borrow_mut() = Some(Box::new(f));
    }

    /// When a cell is left, and the table should have changed while it was being edited.
    pub fn on_missed(&self, f: impl Fn() + 'static) {
        *self.on_missed.borrow_mut() = Some(Box::new(f));
    }

    /// Show `rows`.
    pub fn set_rows(&self, rows: Vec<Row>) {
        let old = self.rows();
        if old == rows {
            return;
        }
        if edited(&self.shown).is_some() {
            self.missed.set(true);
            return;
        }
        let selected = self.selected().map(|r| r.id);
        // those that are gone, all that are together at once: the view is made again each time
        let wanted: HashSet<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        let stays = |r: &Row| wanted.contains(r.id.as_str());
        let mut end = old.len();
        while end > 0 {
            let start = old[..end].iter().rposition(stays).map_or(0, |i| i + 1);
            if start < end {
                self.remove(start as u32, (end - start) as u32);
            }
            end = start.saturating_sub(1);
        }
        // the others in their places, and the new ones
        let known: HashSet<&str> = old.iter().map(|r| r.id.as_str()).collect();
        let object = |r: &Row| glib::BoxedAnyObject::new(r.clone());
        let id_at = |i: usize| row_of(self.store.item(i as u32)).map(|r| r.id);
        let mut i = 0;
        while let Some(row) = rows.get(i) {
            let new = rows[i..].iter();
            let new = new.take_while(|r| !known.contains(r.id.as_str()));
            let new: Vec<glib::BoxedAnyObject> = new.map(object).collect();
            if !new.is_empty() {
                self.store.splice(i as u32, 0, &new);
                i += new.len();
                continue;
            }
            if id_at(i).as_ref() == Some(&row.id) {
                let there = self.store.item(i as u32);
                if let Some(o) = there.and_downcast::<glib::BoxedAnyObject>() {
                    o.replace(row.clone());
                }
            } else {
                let after = i + 1..self.store.n_items() as usize;
                if let Some(j) = after
                    .into_iter()
                    .find(|j| id_at(*j).as_ref() == Some(&row.id))
                {
                    self.remove(j as u32, 1);
                }
                self.store.insert(i as u32, &object(row));
            }
            i += 1;
        }
        let more = self.store.n_items().saturating_sub(i as u32);
        if more > 0 {
            self.remove(i as u32, more);
        }
        for (item, col) in self.shown.borrow().values() {
            if let Some(item) = item.upgrade() {
                fill(&item, *col);
            }
        }
        if let Some(i) = rows.iter().position(|r| Some(&r.id) == selected.as_ref()) {
            if self.selection.selected() != i as u32 {
                self.selection.set_selected(i as u32);
            }
        }
    }

    /// Take `n` rows away; the keyboard's focus, if one of them has it, goes to their neighbour.
    fn remove(&self, i: u32, n: u32) {
        let root = self.view.root();
        let focus = root.as_ref().and_then(|r| r.focus());
        let has_it = focus.is_some_and(|f| {
            f != self.view
                && f.is_ancestor(&self.view)
                && self.shown.borrow().values().any(|(item, _)| {
                    let item = item.upgrade();
                    let item = item.filter(|item| (i..i + n).contains(&item.position()));
                    let cell = item.and_then(|item| item.child());
                    cell.is_some_and(|c| c == f || c.is_ancestor(&f) || f.is_ancestor(&c))
                })
        });
        if let (true, Some(root)) = (has_it, root) {
            root.set_focus(None::<&gtk::Widget>);
        }
        self.store.splice(i, n, &[] as &[glib::BoxedAnyObject]);
        let left = self.store.n_items();
        if has_it && left > 0 {
            let to = i.min(left - 1);
            self.view
                .scroll_to(to, None, gtk::ListScrollFlags::FOCUS, None);
        }
    }

    pub fn rows(&self) -> Vec<Row> {
        let items = 0..self.store.n_items();
        items.filter_map(|i| row_of(self.store.item(i))).collect()
    }

    pub fn selected(&self) -> Option<Row> {
        row_of(self.selection.selected_item())
    }

    pub fn select_key(&self, key: &[String]) {
        if let Some(i) = self.rows().iter().position(|r| r.key == key) {
            self.selection.set_selected(i as u32);
        }
    }

    /// Give what is being written in a cell, before something else is done with the network.
    pub fn give(&self) {
        if let Some(cell) = edited(&self.shown) {
            cell.stop_editing(true);
        }
    }

    /// The cell of a row and a column, if it is in sight (tests).
    pub fn cell(&self, id: &str, col: usize) -> Option<gtk::EditableLabel> {
        self.shown.borrow().values().find_map(|(item, c)| {
            let item = item.upgrade().filter(|_| *c == col)?;
            let this = row_of(item.item()).is_some_and(|r| r.id == id);
            item.child().filter(|_| this).and_downcast()
        })
    }

    /// The edit of a cell, without a keyboard (tests): the callback gets it.
    pub fn edit(&self, row: &Row, col: usize, text: &str) {
        if let Some(f) = &*self.on_edit.borrow() {
            f(row, col, text.to_string());
        }
    }
}
