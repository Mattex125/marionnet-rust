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

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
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
/// The cells that show a row at this moment, with their column.
type Shown = Rc<RefCell<Vec<(glib::WeakRef<gtk::ListItem>, usize)>>>;

pub struct Table {
    pub root: gtk::ScrolledWindow,
    pub view: gtk::ColumnView,
    /// The rows, each in an object of its own.
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    shown: Shown,
    on_edit: Rc<RefCell<Option<EditFn>>>,
    on_menu: Rc<RefCell<Option<MenuFn>>>,
    /// A cell is being edited: a refresh is skipped (it would rebind the cell and lose the
    /// text), and asked for again when the cell is left.
    editing: Rc<Cell<bool>>,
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
        let editing: Rc<Cell<bool>> = Rc::default();
        let missed: Rc<Cell<bool>> = Rc::default();
        let on_missed: Rc<RefCell<Option<MissedFn>>> = Rc::default();
        for (col, title) in columns.iter().enumerate() {
            let factory = gtk::SignalListItemFactory::new();
            let (e2, m2, sel2, ed2, view2) = (
                on_edit.clone(),
                on_menu.clone(),
                selection.clone(),
                editing.clone(),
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
                let weak = item.downgrade();
                let (edit, editing) = (e2.clone(), ed2.clone());
                let (missed, on_missed) = (missed.clone(), on_missed.clone());
                label.connect_editing_notify(move |l| {
                    editing.set(l.is_editing());
                    if l.is_editing() {
                        return;
                    }
                    if let (true, Some(f)) = (missed.take(), &*on_missed.borrow()) {
                        f();
                    }
                    let Some(item) = weak.upgrade() else { return };
                    let Some(row) = row_of(item.item()) else {
                        return;
                    };
                    let text = l.text().to_string();
                    if row.cells.get(col) == Some(&text) {
                        return;
                    }
                    if let Some(f) = &*edit.borrow() {
                        f(&row, col, text);
                    }
                });
                item.set_child(Some(&label));
            });
            let cells = shown.clone();
            factory.connect_bind(move |_, item| {
                if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                    fill(item, col);
                    cells.borrow_mut().push((item.downgrade(), col));
                }
            });
            let cells = shown.clone();
            factory.connect_unbind(move |_, item| {
                let mut cells = cells.borrow_mut();
                cells.retain(|(i, _)| i.upgrade().is_some_and(|i| i != *item));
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
            editing,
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
        if self.rows() == rows {
            return;
        }
        if self.editing.get() {
            self.missed.set(true);
            return;
        }
        let selected = self.selected().map(|r| r.id);
        // those that are gone
        for i in (0..self.store.n_items()).rev() {
            let gone = row_of(self.store.item(i)).is_none_or(|o| rows.iter().all(|r| r.id != o.id));
            if gone {
                self.remove(i);
            }
        }
        // the others in their places, and the new ones
        let id_at = |i: u32| row_of(self.store.item(i)).map(|r| r.id);
        for (i, row) in (0..).zip(&rows) {
            if id_at(i).as_ref() != Some(&row.id) {
                let moved =
                    (i + 1..self.store.n_items()).find(|j| id_at(*j).as_ref() == Some(&row.id));
                if let Some(j) = moved {
                    self.remove(j);
                }
                self.store
                    .insert(i, &glib::BoxedAnyObject::new(row.clone()));
            } else if let Some(o) = self.store.item(i).and_downcast::<glib::BoxedAnyObject>() {
                o.replace(row.clone());
            }
        }
        for i in (rows.len() as u32..self.store.n_items()).rev() {
            self.remove(i);
        }
        for (item, col) in &*self.shown.borrow() {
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

    /// Take a row away; the keyboard's focus, if the row has it, goes to its neighbour.
    fn remove(&self, i: u32) {
        let root = self.view.root();
        let focus = root.as_ref().and_then(|r| r.focus());
        let has_it = focus.is_some_and(|f| {
            f != self.view
                && f.is_ancestor(&self.view)
                && self.shown.borrow().iter().any(|(item, _)| {
                    let item = item.upgrade().filter(|item| item.position() == i);
                    let cell = item.and_then(|item| item.child());
                    cell.is_some_and(|c| c == f || c.is_ancestor(&f) || f.is_ancestor(&c))
                })
        });
        if let (true, Some(root)) = (has_it, root) {
            root.set_focus(None::<&gtk::Widget>);
        }
        self.store.remove(i);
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

    /// Edit a cell as a person would (tests): the callback gets it.
    pub fn edit(&self, row: &Row, col: usize, text: &str) {
        if let Some(f) = &*self.on_edit.borrow() {
            f(row, col, text.to_string());
        }
    }
}
