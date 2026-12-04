// A tree shown as a table: the treeviews of the core (interfaces, defects, snapshots,
// documents) in a column view, with in-cell editing.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Rows are flat, each with its depth (the first column is indented), its cells and which of
//! them may be edited. An edit ends in the callback with the row, the column and the text;
//! the table never changes a value by itself: the window sends the verb, and the next
//! refresh shows what the core kept.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub depth: usize,
    pub cells: Vec<String>,
    pub editable: Vec<bool>,
    /// What the row is (e.g. node, port, direction), for the verbs.
    pub key: Vec<String>,
}

type EditFn = Box<dyn Fn(&Row, usize, String)>;
type MenuFn = Box<dyn Fn(&Row, f64, f64)>;

pub struct Table {
    pub root: gtk::ScrolledWindow,
    pub view: gtk::ColumnView,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    rows: Rc<RefCell<Vec<Row>>>,
    on_edit: Rc<RefCell<Option<EditFn>>>,
    on_menu: Rc<RefCell<Option<MenuFn>>>,
    /// A cell is being edited: a refresh is skipped (it would rebind the cell and lose the
    /// text); the edit, once sent, reads the table again.
    editing: Rc<std::cell::Cell<bool>>,
}

fn row_of(item: Option<glib::Object>, rows: &RefCell<Vec<Row>>) -> Option<Row> {
    let i = *item?
        .downcast::<glib::BoxedAnyObject>()
        .ok()?
        .borrow::<usize>();
    rows.borrow().get(i).cloned()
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
        let rows: Rc<RefCell<Vec<Row>>> = Rc::default();
        let on_edit: Rc<RefCell<Option<EditFn>>> = Rc::default();
        let on_menu: Rc<RefCell<Option<MenuFn>>> = Rc::default();
        let editing: Rc<std::cell::Cell<bool>> = Rc::default();
        for (col, title) in columns.iter().enumerate() {
            let factory = gtk::SignalListItemFactory::new();
            let (r2, e2, m2, sel2, ed2, view2) = (
                rows.clone(),
                on_edit.clone(),
                on_menu.clone(),
                selection.clone(),
                editing.clone(),
                view.downgrade(),
            );
            factory.connect_setup(move |_, item| {
                let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                    return;
                };
                let label = gtk::EditableLabel::builder().hexpand(true).build();
                label.set_editable(false);
                // a secondary click: the menu of THIS row (selected first)
                let click = gtk::GestureClick::builder().button(3).build();
                let (weak, rows, menu, sel, view) = (
                    item.downgrade(),
                    r2.clone(),
                    m2.clone(),
                    sel2.clone(),
                    view2.clone(),
                );
                click.connect_pressed(move |g, _, x, y| {
                    let Some(item) = weak.upgrade() else { return };
                    let Some(row) = row_of(item.item(), &rows) else {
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
                let (rows, edit, editing) = (r2.clone(), e2.clone(), ed2.clone());
                label.connect_editing_notify(move |l| {
                    editing.set(l.is_editing());
                    if l.is_editing() {
                        return;
                    }
                    let Some(item) = weak.upgrade() else { return };
                    let Some(row) = row_of(item.item(), &rows) else {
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
            let r3 = rows.clone();
            factory.connect_bind(move |_, item| {
                let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                    return;
                };
                let Some(label) = item.child().and_downcast::<gtk::EditableLabel>() else {
                    return;
                };
                let Some(row) = row_of(item.item(), &r3) else {
                    return;
                };
                label.set_text(row.cells.get(col).map(String::as_str).unwrap_or(""));
                label.set_editable(row.editable.get(col).copied().unwrap_or(false));
                label.set_margin_start(if col == 0 { 18 * row.depth as i32 } else { 0 });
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
            rows,
            on_edit,
            on_menu,
            editing,
        })
    }

    pub fn on_edit(&self, f: impl Fn(&Row, usize, String) + 'static) {
        *self.on_edit.borrow_mut() = Some(Box::new(f));
    }

    pub fn on_menu(&self, f: impl Fn(&Row, f64, f64) + 'static) {
        *self.on_menu.borrow_mut() = Some(Box::new(f));
    }

    /// Show `rows`, keeping the selection on the same row (same key) when it is still there.
    pub fn set_rows(&self, rows: Vec<Row>) {
        if *self.rows.borrow() == rows {
            return; // nothing changed: the cells stay as they are
        }
        if self.editing.get() {
            return;
        }
        let selected_key = self.selected().map(|r| r.key);
        *self.rows.borrow_mut() = rows;
        let n = self.rows.borrow().len();
        let items: Vec<glib::BoxedAnyObject> = (0..n).map(glib::BoxedAnyObject::new).collect();
        self.store.splice(0, self.store.n_items(), &items);
        if let Some(k) = selected_key {
            if let Some(i) = self.rows.borrow().iter().position(|r| r.key == k) {
                self.selection.set_selected(i as u32);
            }
        }
    }

    pub fn rows(&self) -> Vec<Row> {
        self.rows.borrow().clone()
    }

    pub fn selected(&self) -> Option<Row> {
        let i = self.selection.selected();
        if i == gtk::INVALID_LIST_POSITION {
            return None;
        }
        self.rows.borrow().get(i as usize).cloned()
    }

    pub fn select_key(&self, key: &[String]) {
        if let Some(i) = self.rows.borrow().iter().position(|r| r.key == key) {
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
