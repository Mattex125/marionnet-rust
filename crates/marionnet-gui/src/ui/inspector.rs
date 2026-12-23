// The inspector: the side panel of the selected component or cable.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Its pages are built from the registry and from what the core answers (`get`, `ifconfig`,
//! `defects`, `rc-get`, `can`), never from knowledge of its own: a kind with no special page
//! gets a complete form all the same. Every edit is a verb; a refusal is shown inline, on the
//! field and in its group, with the core's own words.
//!
//! Each editable value has a key (for the tests, `inspector_keys`): a field of the registry
//! (`memory`, `distrib`, `rc_config`…), `crossover` for a cable, `ifconfig:<port>:<slug>`,
//! `defects:<port>:<direction>:<slug>` (`defects::<direction>:<slug>` for a cable).

use super::Ui;
use crate::ui::sim::NODE_ACTIONS;
use adw::prelude::*;
use gtk::glib;
use marionnet_core::control::Server;
use marionnet_core::registry::{self, ChoiceSource, FieldSpec, FieldType};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

const JOURNALS: [&str; 7] = [
    "rc_config",
    "boot",
    "commands",
    "console",
    "terminal",
    "report",
    "exec",
];
const SLUG_LABELS: [(&str, &str); 6] = [
    ("mac-address", "MAC address"),
    ("mtu", "MTU"),
    ("ipv4-address", "IPv4 address"),
    ("ipv4-gateway", "IPv4 gateway"),
    ("ipv6-address", "IPv6 address"),
    ("ipv6-gateway", "IPv6 gateway"),
];
const DEFECT_LABELS: [(&str, &str); 5] = [
    ("loss", "Loss %"),
    ("duplication", "Duplication %"),
    ("flipped-bits", "Flipped bits %"),
    ("minimum-delay-ms", "Minimum delay (ms)"),
    ("maximum-delay-ms", "Maximum delay (ms)"),
];

/// The fields whose value the oracle's control channel takes unchecked while its dialog
/// checks it (Q-40): for them the inspector checks, as the dialog did. Elsewhere the core's
/// own refusal is what is shown.
const CHECKED_HERE: [(&str, &str); 1] = [("world_gateway", "network_address")];

/// The check of the oracle's dialog for a field the channel does not check (Q-40).
pub fn validate(kind: &str, key: &str, ty: FieldType, v: &str) -> Option<String> {
    if !CHECKED_HERE.contains(&(kind, key)) {
        return None;
    }
    let ipv4 = |s: &str| {
        let o: Vec<&str> = s.split('.').collect();
        o.len() == 4
            && o.iter()
                .all(|x| !x.is_empty() && x.len() <= 3 && x.parse::<u8>().is_ok())
    };
    match ty {
        FieldType::Ipv4Network if !ipv4(v) => Some(format!(
            "{v:?} is not an IPv4 network (a.b.c.0, each number at most 255)"
        )),
        FieldType::Ipv4Cidr => {
            let ok = v
                .split_once('/')
                .is_some_and(|(a, n)| ipv4(a) && n.parse::<u8>().is_ok_and(|n| n <= 32));
            (!ok).then(|| format!("{v:?} is not an IPv4 address with its prefix (a.b.c.d/n)"))
        }
        _ => None,
    }
}

/// What the core says of the inspected component (read in one job).
#[derive(Debug, Clone, Default)]
struct Loaded {
    name: String,
    /// The kind, `cable` for a cable.
    kind: String,
    fields: serde_json::Map<String, Value>,
    specs: Vec<FieldSpec>,
    choices: BTreeMap<String, Vec<String>>,
    /// Scripts: enabled, content.
    scripts: BTreeMap<String, (bool, String)>,
    ifconfig: Value,
    defects: Value,
    can: Vec<String>,
    state: String,
    /// A NAT bridge on a computer with no IPv6 connection of its own.
    no_ipv6: bool,
}

const NO_IPV6: &str = "The IPv6 fields are disabled because this computer has no IPv6 address and \
                       no IPv6 route of its own. A bridge cannot give the virtual machines an IPv6 \
                       access it does not have itself.";

impl Loaded {
    /// Can this field be changed now? As in the original's dialog of the NAT bridge: what is
    /// about IPv6 is shown, but fixed, where the computer has no IPv6 to share (the values stay
    /// in the project), and the address and its announcement where IPv6 is not asked for.
    fn can_change(&self, key: &str) -> bool {
        match key {
            "ipv6_enabled" => !self.no_ipv6,
            "ipv6_address" | "radvd_enabled" => {
                !self.no_ipv6 && self.fields.get("ipv6_enabled").is_some_and(|v| v == "true")
            }
            _ => true,
        }
    }
}

fn load_job(s: &Server, name: &str) -> Option<Loaded> {
    let get = s.dispatch(&format!("get {name}")).0.to_value();
    if get["ok"] != true {
        return None;
    }
    let kind = get["kind"].as_str().unwrap_or_default().to_string();
    let fields = get["fields"].as_object().cloned().unwrap_or_default();
    let specs = match registry::by_key(&kind) {
        Some(d) => d.fields.clone(),
        None => registry::cable_fields(),
    };
    let mut l = Loaded {
        name: name.to_string(),
        kind: kind.clone(),
        fields,
        specs,
        ..Loaded::default()
    };
    let inv = s.installed();
    let inst = if kind == "router" {
        &inv.router
    } else {
        &inv.machine
    };
    let distrib = l
        .fields
        .get("distrib")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    for f in &l.specs {
        match f.ty {
            FieldType::Choice(src) => {
                let mut opts: Vec<String> = match src {
                    ChoiceSource::Distributions => inst.epithets(),
                    ChoiceSource::Kernels => inst.supported_kernels_of(&distrib),
                    ChoiceSource::Variants => std::iter::once(String::new())
                        .chain(inst.variants_of(&distrib))
                        .collect(),
                    ChoiceSource::Static(v) => v.iter().map(|x| x.to_string()).collect(),
                };
                let cur = l
                    .fields
                    .get(&f.key)
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !opts.iter().any(|o| o == cur) {
                    opts.push(cur.to_string());
                }
                l.choices.insert(f.key.clone(), opts);
            }
            FieldType::Script => {
                let r = s
                    .dispatch(&format!("rc-get {name} --field={}", f.key))
                    .0
                    .to_value();
                l.scripts.insert(
                    f.key.clone(),
                    (
                        r["enabled"] == true,
                        r["content"].as_str().unwrap_or_default().to_string(),
                    ),
                );
            }
            _ => {}
        }
    }
    if kind != "cable" {
        let ifc = s.dispatch(&format!("ifconfig {name}")).0.to_value();
        if ifc["ok"] == true {
            l.ifconfig = ifc;
        }
        let can = s.dispatch(&format!("can {name}")).0.to_value();
        l.can = can["can"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(String::from))
            .collect();
        l.state = can["state"].as_str().unwrap_or_default().to_string();
    }
    let d = s.dispatch(&format!("defects {name}")).0.to_value();
    if d["ok"] == true {
        l.defects = d;
    }
    l.no_ipv6 = kind == "nat_bridge" && !marionnet_core::host::has_ipv6_uplink();
    Some(l)
}

/// The widget that edits a value.
#[derive(Clone)]
enum Editor {
    Entry(adw::EntryRow),
    Spin(adw::SpinRow),
    Switch(adw::SwitchRow),
    Combo(adw::ComboRow, Vec<String>),
    /// The content of a script and whether it runs, edited in a dialog.
    Script(adw::ActionRow, Rc<RefCell<(bool, String)>>),
}

impl Editor {
    fn row(&self) -> gtk::Widget {
        match self {
            Editor::Entry(r) => r.clone().upcast(),
            Editor::Spin(r) => r.clone().upcast(),
            Editor::Switch(r) => r.clone().upcast(),
            Editor::Combo(r, _) => r.clone().upcast(),
            Editor::Script(r, _) => r.clone().upcast(),
        }
    }

    fn value(&self) -> String {
        match self {
            Editor::Entry(r) => r.text().to_string(),
            Editor::Spin(r) => format!("{}", r.value() as i64),
            Editor::Switch(r) => r.is_active().to_string(),
            Editor::Combo(r, opts) => opts.get(r.selected() as usize).cloned().unwrap_or_default(),
            Editor::Script(_, c) => c.borrow().1.clone(),
        }
    }

    /// Show `v` (no edit is sent: the caller holds the loading flag).
    fn show(&self, v: &str) {
        match self {
            Editor::Entry(r) => r.set_text(v),
            Editor::Spin(r) => r.set_value(v.parse().unwrap_or(0.0)),
            Editor::Switch(r) => r.set_active(v == "true"),
            Editor::Combo(r, opts) => {
                if let Some(i) = opts.iter().position(|o| o == v) {
                    r.set_selected(i as u32);
                }
            }
            Editor::Script(_, c) => c.borrow_mut().1 = v.to_string(),
        }
    }
}

struct FieldEditor {
    key: String,
    label: String,
    editor: Editor,
    group: adw::PreferencesGroup,
}

/// The side panel.
pub struct Inspector {
    pub root: gtk::Box,
    title: gtk::Label,
    subtitle: gtk::Label,
    /// The ports of a component with an LED grid in the oracle: one square each, lit while
    /// its cable carries traffic.
    pub strip: gtk::DrawingArea,
    stack: adw::ViewStack,
    /// The pages stay; their content is made again for each component.
    properties: adw::Bin,
    interfaces: adw::Bin,
    quality: adw::Bin,
    journals: gtk::Box,
    actions: gtk::Box,
    target: RefCell<Option<String>>,
    loaded: RefCell<Option<Loaded>>,
    editors: RefCell<Vec<FieldEditor>>,
    errors: RefCell<BTreeMap<String, String>>,
    loading: Cell<bool>,
    generation: Cell<u64>,
    /// "Run it" as the script dialog says, for the edit it sends (the inspector may have been
    /// rebuilt while the dialog was open).
    script_enabled: Cell<Option<bool>>,
}

impl Inspector {
    pub fn new() -> Inspector {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .width_request(340)
            .build();
        let head = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .margin_top(12)
            .margin_bottom(6)
            .margin_start(12)
            .margin_end(12)
            .build();
        let title = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["title-2"])
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let subtitle = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["dim-label"])
            .build();
        head.append(&title);
        head.append(&subtitle);
        let strip = gtk::DrawingArea::builder()
            .content_height(14)
            .margin_top(6)
            .visible(false)
            .build();
        head.append(&strip);
        root.append(&head);
        let stack = adw::ViewStack::new();
        stack.set_vexpand(true);
        let switcher = adw::ViewSwitcher::builder()
            .stack(&stack)
            .policy(adw::ViewSwitcherPolicy::Narrow)
            .margin_start(6)
            .margin_end(6)
            .build();
        root.append(&switcher);
        root.append(&stack);
        let journals = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        let actions = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        let i = Inspector {
            root,
            title,
            subtitle,
            strip,
            stack,
            properties: adw::Bin::new(),
            interfaces: adw::Bin::new(),
            quality: adw::Bin::new(),
            journals,
            actions,
            target: RefCell::default(),
            loaded: RefCell::default(),
            editors: RefCell::default(),
            errors: RefCell::default(),
            loading: Cell::new(false),
            generation: Cell::new(0),
            script_enabled: Cell::new(None),
        };
        i.stack.add_titled_with_icon(
            &i.properties,
            Some("properties"),
            "Properties",
            "document-properties-symbolic",
        );
        i.stack.add_titled_with_icon(
            &i.interfaces,
            Some("interfaces"),
            "Interfaces",
            "network-wired-symbolic",
        );
        i.stack.add_titled_with_icon(
            &i.quality,
            Some("quality"),
            "Link Quality",
            "network-cellular-signal-good-symbolic",
        );
        i.stack.add_titled_with_icon(
            &gtk::ScrolledWindow::builder().child(&i.journals).build(),
            Some("journals"),
            "Journals",
            "text-x-generic-symbolic",
        );
        i.stack.add_titled_with_icon(
            &i.actions,
            Some("actions"),
            "Actions",
            "media-playback-start-symbolic",
        );
        i
    }

    pub fn target(&self) -> Option<String> {
        self.target.borrow().clone()
    }
}

fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
    }
}

impl Ui {
    pub(super) fn install_inspector(self: &Rc<Self>) {
        self.install_strip();
        let ui = Rc::downgrade(self);
        self.canvas.on_selection(move |sel| {
            let Some(ui) = ui.upgrade() else { return };
            let cable = ui.canvas.model().selected_cable.clone();
            let target = match (cable, sel.len()) {
                (Some(c), _) => Some(c),
                (None, 1) => sel.into_iter().next(),
                _ => None,
            };
            ui.inspect(target);
        });
    }

    /// Show the inspector of a component or a cable (`None`: hide it).
    pub fn inspect(self: &Rc<Self>, target: Option<String>) {
        let i = &self.inspector;
        let g = i.generation.get() + 1;
        i.generation.set(g);
        *i.target.borrow_mut() = target.clone();
        let Some(name) = target else {
            self.split.set_show_sidebar(false);
            *i.loaded.borrow_mut() = None;
            return;
        };
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let n = name.clone();
            let loaded = ui
                .link
                .with_server(move |s| load_job(s, &n))
                .await
                .flatten();
            if ui.inspector.generation.get() != g {
                return; // another selection meanwhile
            }
            match loaded {
                Some(l) => {
                    ui.build_inspector(&l);
                    *ui.inspector.loaded.borrow_mut() = Some(l);
                    ui.split.set_show_sidebar(true);
                }
                None => ui.split.set_show_sidebar(false),
            }
        });
    }

    /// The inspected component changed state: its state line and its actions follow, the
    /// editors stay as they are (text being typed, a refusal shown).
    pub fn refresh_inspector_state(self: &Rc<Self>) {
        let Some(name) = self.inspector.target() else {
            return;
        };
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let can = ui.link.read_verb(format!("can {name}")).await;
            if ui.inspector.target().as_deref() != Some(name.as_str()) || can["ok"] != true {
                return;
            }
            let l = {
                let mut loaded = ui.inspector.loaded.borrow_mut();
                let Some(l) = loaded.as_mut().filter(|l| l.name == name) else {
                    return;
                };
                l.state = can["state"].as_str().unwrap_or_default().to_string();
                l.can = can["can"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect();
                l.clone()
            };
            let kind_title = registry::by_key(&l.kind)
                .map(|d| d.title)
                .unwrap_or("Cable");
            ui.inspector
                .subtitle
                .set_label(&format!("{kind_title} · {}", l.state));
            ui.build_actions(&l);
            super::name_icon_buttons(ui.inspector.actions.upcast_ref());
        });
    }

    /// Read the inspected component again (after an edit, or a change of its state).
    pub fn reinspect(self: &Rc<Self>) {
        let t = self.inspector.target();
        if t.is_some() {
            self.inspect(t);
        }
    }

    /// Inspected, and loaded (tests).
    pub fn inspector_ready(&self, name: &str) -> bool {
        self.inspector
            .loaded
            .borrow()
            .as_ref()
            .is_some_and(|l| l.name == name)
    }

    pub fn inspector_keys(&self) -> Vec<String> {
        self.inspector
            .editors
            .borrow()
            .iter()
            .map(|e| e.key.clone())
            .collect()
    }

    pub fn inspector_value(&self, key: &str) -> Option<String> {
        self.inspector
            .editors
            .borrow()
            .iter()
            .find(|e| e.key == key)
            .map(|e| e.editor.value())
    }

    /// Can a person change this field (tests)?
    pub fn inspector_can_change(&self, key: &str) -> bool {
        let editors = self.inspector.editors.borrow();
        let editor = editors.iter().find(|e| e.key == key);
        editor.is_some_and(|e| e.editor.row().get_sensitive())
    }

    pub fn inspector_error(&self, key: &str) -> Option<String> {
        self.inspector.errors.borrow().get(key).cloned()
    }

    /// What is written over a field, under the title of its group (tests).
    pub fn inspector_note(&self, key: &str) -> Option<String> {
        let editors = self.inspector.editors.borrow();
        let group = &editors.iter().find(|e| e.key == key)?.group;
        let note: String = group.description()?.into();
        (!note.is_empty()).then_some(note)
    }

    /// The choices a field offers (tests).
    pub fn inspector_choices(&self, key: &str) -> Vec<String> {
        self.inspector
            .loaded
            .borrow()
            .as_ref()
            .and_then(|l| l.choices.get(key).cloned())
            .unwrap_or_default()
    }

    /// Edit a value as a person would: shown in its widget, then sent.
    pub async fn inspector_edit(self: &Rc<Self>, key: &str, value: &str) {
        let editor = self
            .inspector
            .editors
            .borrow()
            .iter()
            .find(|e| e.key == key)
            .map(|e| e.editor.clone());
        let Some(editor) = editor else { return };
        self.inspector.loading.set(true);
        editor.show(value);
        if let Editor::Script(_, c) = &editor {
            c.borrow_mut().0 = true;
        }
        self.inspector.loading.set(false);
        self.apply_edit(key.to_string(), value.to_string()).await;
    }

    /// Draw the activity strip of the inspected component (from the canvas's model: its
    /// ports, its cables, which of them flash).
    fn install_strip(self: &Rc<Self>) {
        let ui = Rc::downgrade(self);
        self.inspector.strip.set_draw_func(move |_, cr, _w, h| {
            let Some(ui) = ui.upgrade() else { return };
            let Some(name) = ui.inspector.target() else {
                return;
            };
            let m = ui.canvas.model();
            let Some(n) = m.node(&name) else { return };
            let p = ui.canvas.palette();
            let side = f64::from(h) - 2.0;
            for (k, port) in n.ports.iter().enumerate() {
                let cable = m.cables.iter().find(|c| {
                    (c.left.0 == name && &c.left.1 == port)
                        || (c.right.0 == name && &c.right.1 == port)
                });
                let (r, g, b) = match cable {
                    None => p.grid,
                    Some(c) if m.flashing.contains(&c.name) => p.on,
                    Some(c) if c.state == marionnet_core::model::DevState::On => p.dim,
                    Some(_) => p.border,
                };
                cr.set_source_rgb(r, g, b);
                cr.rectangle(k as f64 * (side + 3.0) + 1.0, 1.0, side, side);
                let _ = cr.fill();
            }
        });
    }

    fn build_inspector(self: &Rc<Self>, l: &Loaded) {
        let i = &self.inspector;
        let ledgrid = registry::by_key(&l.kind).is_some_and(|d| d.caps.ledgrid);
        i.strip.set_visible(ledgrid);
        i.strip
            .set_tooltip_text(Some("Ports: lit while their cable carries traffic"));
        i.strip.queue_draw();
        i.loading.set(true);
        i.title.set_label(&l.name);
        let kind_title = registry::by_key(&l.kind)
            .map(|d| d.title)
            .unwrap_or("Cable");
        i.subtitle.set_label(&if l.state.is_empty() {
            kind_title.to_string()
        } else {
            format!("{kind_title} · {}", l.state)
        });
        let page_now = i.stack.visible_child_name();
        i.editors.borrow_mut().clear();
        i.errors.borrow_mut().clear();

        // properties, by group of the registry
        let props = adw::PreferencesPage::new();
        let mut groups: Vec<(&str, adw::PreferencesGroup)> = vec![];
        for f in &l.specs {
            let group = match groups.iter().find(|(g, _)| *g == f.group) {
                Some((_, g)) => g.clone(),
                None => {
                    let g = adw::PreferencesGroup::builder().title(f.group).build();
                    props.add(&g);
                    groups.push((f.group, g.clone()));
                    g
                }
            };
            let value = l
                .fields
                .get(&f.key)
                .and_then(Value::as_str)
                .unwrap_or_default();
            let editor = self.editor_for(f, value, l);
            editor.row().set_sensitive(l.can_change(&f.key));
            if l.no_ipv6 {
                group.set_description((f.group == "Network").then_some(NO_IPV6));
            }
            group.add(&editor.row());
            i.editors.borrow_mut().push(FieldEditor {
                key: f.key.clone(),
                label: f.label.clone(),
                editor,
                group,
            });
        }
        if l.kind == "cable" {
            let g = adw::PreferencesGroup::builder()
                .title("Cable")
                .description(format!(
                    "From {} ({}) to {} ({}).",
                    l.fields
                        .get("leftnodename")
                        .and_then(Value::as_str)
                        .unwrap_or("?"),
                    l.fields
                        .get("leftreceptname")
                        .and_then(Value::as_str)
                        .unwrap_or("?"),
                    l.fields
                        .get("rightnodename")
                        .and_then(Value::as_str)
                        .unwrap_or("?"),
                    l.fields
                        .get("rightreceptname")
                        .and_then(Value::as_str)
                        .unwrap_or("?"),
                ))
                .build();
            let sw = adw::SwitchRow::builder()
                .title("Crossover")
                .subtitle("Chosen from the endpoints; changing it makes the cable again")
                .active(l.fields.get("crossover").and_then(Value::as_str) == Some("true"))
                .build();
            self.connect_switch(&sw, "crossover".into());
            g.add(&sw);
            props.add(&g);
            i.editors.borrow_mut().push(FieldEditor {
                key: "crossover".into(),
                label: "Crossover".into(),
                editor: Editor::Switch(sw),
                group: g,
            });
        }
        i.properties.set_child(Some(&props));

        // interfaces
        let ifc = adw::PreferencesPage::new();
        let has_ifc = self.build_interfaces(&ifc, l);
        i.interfaces.set_child(Some(&ifc));
        i.stack.page(&i.interfaces).set_visible(has_ifc);

        // link quality
        let q = adw::PreferencesPage::new();
        let has_q = self.build_quality(&q, l);
        i.quality.set_child(Some(&q));
        i.stack.page(&i.quality).set_visible(has_q);

        // journals (guests) and actions (components)
        let guest = registry::by_key(&l.kind).is_some_and(|d| d.caps.guest);
        self.build_journals(&l.name, guest);
        if let Some(p) = i.stack.child_by_name("journals") {
            i.stack.page(&p).set_visible(guest);
        }
        self.build_actions(l);
        i.stack.page(&i.actions).set_visible(l.kind != "cable");

        // the same page as before when it is still there
        let back = page_now
            .filter(|p| {
                i.stack
                    .child_by_name(p)
                    .is_some_and(|c| i.stack.page(&c).is_visible())
            })
            .unwrap_or_else(|| "properties".into());
        i.stack.set_visible_child_name(&back);
        i.loading.set(false);
        super::name_icon_buttons(i.root.upcast_ref());
    }

    fn editor_for(self: &Rc<Self>, f: &FieldSpec, value: &str, l: &Loaded) -> Editor {
        let key = f.key.clone();
        match f.ty {
            FieldType::Bool => {
                let r = adw::SwitchRow::builder()
                    .title(&f.label)
                    .subtitle(&f.help)
                    .active(value == "true")
                    .build();
                self.connect_switch(&r, key);
                Editor::Switch(r)
            }
            FieldType::Int { min, max, step } => {
                let r = adw::SpinRow::with_range(min as f64, max as f64, step as f64);
                r.set_title(&f.label);
                r.set_tooltip_text(Some(&f.help));
                r.set_value(value.parse().unwrap_or(min as f64));
                let ui = Rc::downgrade(self);
                r.connect_value_notify(move |r| {
                    let Some(ui) = ui.upgrade() else { return };
                    if ui.inspector.loading.get() {
                        return;
                    }
                    let (k, v) = (key.clone(), format!("{}", r.value() as i64));
                    glib::spawn_future_local(async move { ui.apply_edit(k, v).await });
                });
                Editor::Spin(r)
            }
            FieldType::Choice(_) => {
                let opts = l.choices.get(&f.key).cloned().unwrap_or_default();
                let shown: Vec<&str> = opts
                    .iter()
                    .map(|o| if o.is_empty() { "(none)" } else { o.as_str() })
                    .collect();
                let r = adw::ComboRow::builder()
                    .title(&f.label)
                    .model(&gtk::StringList::new(&shown))
                    .tooltip_text(&f.help)
                    .build();
                if let Some(i) = opts.iter().position(|o| o == value) {
                    r.set_selected(i as u32);
                }
                let ui = Rc::downgrade(self);
                let o2 = opts.clone();
                r.connect_selected_notify(move |r| {
                    let Some(ui) = ui.upgrade() else { return };
                    if ui.inspector.loading.get() {
                        return;
                    }
                    let v = o2.get(r.selected() as usize).cloned().unwrap_or_default();
                    let k = key.clone();
                    glib::spawn_future_local(async move { ui.apply_edit(k, v).await });
                });
                Editor::Combo(r, opts)
            }
            FieldType::Script => {
                let (enabled, content) = l.scripts.get(&f.key).cloned().unwrap_or_default();
                let lines = content.lines().count();
                let r = adw::ActionRow::builder()
                    .title(&f.label)
                    .subtitle(if enabled {
                        format!("Enabled · {lines} line(s)")
                    } else {
                        format!("Disabled · {lines} line(s)")
                    })
                    .activatable(true)
                    .build();
                r.add_suffix(&gtk::Image::from_icon_name("document-edit-symbolic"));
                let cell = Rc::new(RefCell::new((enabled, content)));
                let ui = Rc::downgrade(self);
                let (c2, title) = (cell.clone(), f.label.clone());
                r.connect_activated(move |_| {
                    if let Some(ui) = ui.upgrade() {
                        ui.edit_script(key.clone(), title.clone(), c2.clone());
                    }
                });
                Editor::Script(r, cell)
            }
            FieldType::Text
            | FieldType::Ipv4Cidr
            | FieldType::Ipv4Network
            | FieldType::Ipv6Cidr => {
                let r = adw::EntryRow::builder()
                    .title(&f.label)
                    .text(value)
                    .show_apply_button(true)
                    .tooltip_text(&f.help)
                    .build();
                self.connect_entry(&r, key);
                Editor::Entry(r)
            }
        }
    }

    fn connect_entry(self: &Rc<Self>, r: &adw::EntryRow, key: String) {
        let ui = Rc::downgrade(self);
        r.connect_apply(move |r| {
            let Some(ui) = ui.upgrade() else { return };
            let (k, v) = (key.clone(), r.text().to_string());
            glib::spawn_future_local(async move { ui.apply_edit(k, v).await });
        });
    }

    fn connect_switch(self: &Rc<Self>, r: &adw::SwitchRow, key: String) {
        let ui = Rc::downgrade(self);
        r.connect_active_notify(move |r| {
            let Some(ui) = ui.upgrade() else { return };
            if ui.inspector.loading.get() {
                return;
            }
            let (k, v) = (key.clone(), r.is_active().to_string());
            glib::spawn_future_local(async move { ui.apply_edit(k, v).await });
        });
    }

    fn entry_editor(
        self: &Rc<Self>,
        group: &adw::PreferencesGroup,
        key: String,
        label: &str,
        value: &str,
    ) {
        let r = adw::EntryRow::builder()
            .title(label)
            .text(value)
            .show_apply_button(true)
            .build();
        self.connect_entry(&r, key.clone());
        group.add(&r);
        self.inspector.editors.borrow_mut().push(FieldEditor {
            key,
            label: label.to_string(),
            editor: Editor::Entry(r),
            group: group.clone(),
        });
    }

    fn build_interfaces(self: &Rc<Self>, page: &adw::PreferencesPage, l: &Loaded) -> bool {
        let ports = l.ifconfig["rows"][0]["children"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        for p in &ports {
            let port = p["fields"]["Name"].as_str().unwrap_or_default().to_string();
            let g = adw::PreferencesGroup::builder().title(&port).build();
            let value = |column: &str| p["fields"][column].as_str().unwrap_or_default();
            for (slug, column) in SLUG_LABELS {
                self.entry_editor(&g, format!("ifconfig:{port}:{slug}"), column, value(column));
            }
            // taken, but not what a guest makes an address of: said here, where it is written
            let (address, gateway) = (value("IPv6 address"), value("IPv6 gateway"));
            let faults = marionnet_core::net::ipv6_at_fault(address, gateway, value("MTU"));
            if !faults.is_empty() {
                g.set_description(Some(&faults.join("\n")));
            }
            page.add(&g);
        }
        !ports.is_empty()
    }

    fn build_quality(self: &Rc<Self>, page: &adw::PreferencesPage, l: &Loaded) -> bool {
        let root = &l.defects["rows"][0];
        let mut any = false;
        let mut direction = |g: &adw::PreferencesGroup, port: &str, d: &Value| {
            let dir = d["fields"]["Type"].as_str().unwrap_or_default().to_string();
            for (slug, column) in DEFECT_LABELS {
                let v = d["fields"][column].as_str().unwrap_or_default();
                self.entry_editor(
                    g,
                    format!("defects:{port}:{dir}:{slug}"),
                    &format!("{dir} · {column}"),
                    v,
                );
            }
            any = true;
        };
        if l.kind == "cable" {
            let g = adw::PreferencesGroup::builder()
                .title("Both directions")
                .build();
            for d in root["children"].as_array().into_iter().flatten() {
                direction(&g, "", d);
            }
            page.add(&g);
        } else {
            for p in root["children"].as_array().into_iter().flatten() {
                let port = p["fields"]["Name"].as_str().unwrap_or_default().to_string();
                let g = adw::PreferencesGroup::builder().title(&port).build();
                for d in p["children"].as_array().into_iter().flatten() {
                    direction(&g, &port, d);
                }
                page.add(&g);
            }
        }
        any
    }

    fn build_journals(self: &Rc<Self>, name: &str, guest: bool) {
        let b = &self.inspector.journals;
        clear(b);
        if !guest {
            return;
        }
        let which = gtk::DropDown::from_strings(&JOURNALS);
        let view = gtk::TextView::builder()
            .editable(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .vexpand(true)
            .build();
        let refresh = gtk::Button::from_icon_name("view-refresh-symbolic");
        refresh.set_tooltip_text(Some("Read the journal again"));
        let row = gtk::Box::builder().spacing(6).build();
        row.append(&which);
        row.append(&refresh);
        b.append(&row);
        b.append(&view);
        let load = {
            let (ui, name, which, view) = (
                Rc::downgrade(self),
                name.to_string(),
                which.clone(),
                view.clone(),
            );
            move || {
                let Some(ui) = ui.upgrade() else { return };
                let file = JOURNALS
                    .get(which.selected() as usize)
                    .copied()
                    .unwrap_or("boot");
                let line = format!("log {name} --file={file} --tail=300");
                let view = view.clone();
                glib::spawn_future_local(async move {
                    let r = ui.link.request(line).await;
                    let text = if r["ok"] == true {
                        r["content"]
                            .as_str()
                            .or(r["text"].as_str())
                            .unwrap_or_default()
                            .to_string()
                    } else {
                        r["detail"].as_str().unwrap_or_default().to_string()
                    };
                    view.buffer().set_text(&text);
                });
            }
        };
        let l2 = load.clone();
        which.connect_selected_notify(move |_| l2());
        let l3 = load.clone();
        refresh.connect_clicked(move |_| l3());
        load();
    }

    fn build_actions(self: &Rc<Self>, l: &Loaded) {
        let b = &self.inspector.actions;
        clear(b);
        for (verb, label) in NODE_ACTIONS {
            if l.can.iter().any(|a| a == verb) {
                let btn = gtk::Button::builder()
                    .label(label)
                    .action_name("win.node-action")
                    .action_target(&format!("{verb} {}", l.name).to_variant())
                    .build();
                b.append(&btn);
            }
        }
        if l.state == "on" && matches!(l.kind.as_str(), "machine" | "router" | "switch") {
            b.append(
                &gtk::Button::builder()
                    .label("Open Terminal")
                    .action_name("win.console")
                    .action_target(&l.name.to_variant())
                    .build(),
            );
        }
        if b.first_child().is_none() {
            b.append(
                &gtk::Label::builder()
                    .label("Nothing can be done to it now.")
                    .css_classes(["dim-label"])
                    .build(),
            );
        }
    }

    fn edit_script(self: &Rc<Self>, key: String, title: String, cell: Rc<RefCell<(bool, String)>>) {
        use sourceview5::prelude::*;
        let kind = self
            .inspector
            .loaded
            .borrow()
            .as_ref()
            .map(|l| l.kind.clone())
            .unwrap_or_default();
        let buffer = sourceview5::Buffer::new(None);
        // a shell script for a guest, VDE commands or a Quagga file otherwise
        if key.starts_with("rc_config") && kind != "switch" {
            if let Some(lang) = sourceview5::LanguageManager::default().language("sh") {
                buffer.set_language(Some(&lang));
            }
        }
        let scheme = if adw::StyleManager::default().is_dark() {
            "Adwaita-dark"
        } else {
            "Adwaita"
        };
        if let Some(sc) = sourceview5::StyleSchemeManager::default().scheme(scheme) {
            buffer.set_style_scheme(Some(&sc));
        }
        buffer.set_text(&cell.borrow().1);
        let view = sourceview5::View::builder()
            .buffer(&buffer)
            .monospace(true)
            .show_line_numbers(true)
            .highlight_current_line(true)
            .auto_indent(true)
            .top_margin(6)
            .bottom_margin(6)
            .build();
        let enabled = gtk::Switch::builder()
            .active(cell.borrow().0)
            .valign(gtk::Align::Center)
            .build();
        let head = gtk::Box::builder().spacing(8).build();
        head.append(&gtk::Label::new(Some("Run it")));
        head.append(&enabled);
        // the snippets that fit this field
        let snippets = crate::snippets::for_field(&kind, &key);
        if !snippets.is_empty() {
            let list = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(2)
                .build();
            let pop = gtk::Popover::builder().child(&list).build();
            for sn in snippets {
                let b = gtk::Button::builder()
                    .label(&sn.title)
                    .css_classes(["flat"])
                    .build();
                let (buf, pop2) = (buffer.clone(), pop.clone());
                b.connect_clicked(move |_| {
                    let now = buf.text(&buf.start_iter(), &buf.end_iter(), false);
                    buf.set_text(&crate::snippets::insert(&now, &sn));
                    pop2.popdown();
                });
                list.append(&b);
            }
            let spacer = gtk::Box::builder().hexpand(true).build();
            head.append(&spacer);
            head.append(
                &gtk::MenuButton::builder()
                    .label("Insert Snippet")
                    .popover(&pop)
                    .build(),
            );
        }
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        body.append(&head);
        body.append(
            &gtk::ScrolledWindow::builder()
                .child(&view)
                .min_content_height(300)
                .min_content_width(520)
                .build(),
        );
        let d = adw::AlertDialog::new(Some(&title), None);
        d.set_extra_child(Some(&body));
        d.add_responses(&[("cancel", "Cancel"), ("save", "Save")]);
        d.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        d.set_close_response("cancel");
        let ui = self.clone();
        glib::spawn_future_local(async move {
            if d.choose_future(Some(&ui.window)).await != "save" {
                return;
            }
            let text = buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), false)
                .to_string();
            *cell.borrow_mut() = (enabled.is_active(), text.clone());
            ui.inspector.script_enabled.set(Some(enabled.is_active()));
            ui.apply_edit(key, text).await;
        });
    }

    /// Insert a snippet into a script, as the editor's menu does, and save it (tests).
    pub async fn inspector_insert_snippet(self: &Rc<Self>, key: &str, id: &str) {
        let Some(sn) = crate::snippets::by_id(id) else {
            return;
        };
        let now = self.inspector_value(key).unwrap_or_default();
        self.inspector_edit(key, &crate::snippets::insert(&now, &sn))
            .await;
    }

    /// A running (or sleeping) component takes a change of its interfaces at its next start:
    /// now, or later?
    pub(super) async fn restart_choice(&self, name: &str) -> &'static str {
        let d = adw::AlertDialog::new(
            Some(&format!("Restart {name}?")),
            Some("The change takes effect when the component restarts."),
        );
        d.add_responses(&[("later", "Later"), ("restart", "Restart Now")]);
        d.set_close_response("later");
        if self.ask(d).await == "restart" {
            " --restart"
        } else {
            " --no-restart"
        }
    }

    /// The verb an edit is.
    async fn apply_edit(self: &Rc<Self>, key: String, value: String) {
        let Some(l) = self.inspector.loaded.borrow().clone() else {
            return;
        };
        let name = l.name.clone();
        let running = l.state == "on" || l.state == "sleeping";
        let spec = l.specs.iter().find(|f| f.key == key).cloned();
        if let Some(e) = spec
            .as_ref()
            .and_then(|f| validate(&l.kind, &key, f.ty, &value))
        {
            self.show_refusal(&key, e);
            return;
        }
        let needs_choice = running
            && (key.starts_with("ifconfig:") || (key.starts_with("defects:") && l.kind != "cable"));
        let restart = if needs_choice {
            self.restart_choice(&name).await
        } else {
            ""
        };
        let reply = if let Some(rest) = key.strip_prefix("ifconfig:") {
            let (port, slug) = rest.split_once(':').unwrap_or_default();
            self.link
                .request(format!(
                    "ifconfig-set {name} {port} {slug} {value}{restart}"
                ))
                .await
        } else if let Some(rest) = key.strip_prefix("defects:") {
            let mut w = rest.splitn(3, ':');
            let (port, dir, slug) = (
                w.next().unwrap_or_default(),
                w.next().unwrap_or_default(),
                w.next().unwrap_or_default(),
            );
            let line = if l.kind == "cable" {
                format!("defects-set {name} {dir} {slug} {value}")
            } else {
                format!("defects-set {name} {port} {dir} {slug} {value}{restart}")
            };
            self.link.request(line).await
        } else if key == "crossover" {
            let (n, cross) = (name.clone(), value == "true");
            self.link
                .with_server(move |s| super::edit::recable_job(s, &n, cross))
                .await
                .unwrap_or_else(|| json!({"ok": false}))
        } else if key == "name" {
            self.canvas.expect_rename(&name, &value, true);
            let (o, n) = (name.clone(), value.clone());
            self.link
                .with_server(move |s| super::edit::rename_job(s, &o, &n))
                .await
                .unwrap_or_else(|| json!({"ok": false}))
        } else if spec.as_ref().is_some_and(|f| f.ty == FieldType::Script) {
            let enabled = self
                .inspector
                .editors
                .borrow()
                .iter()
                .find(|e| e.key == key)
                .and_then(|e| match &e.editor {
                    Editor::Script(_, c) => Some(c.borrow().0),
                    _ => None,
                })
                .unwrap_or(true);
            // the dialog's choice when it sent this edit, else the field's
            let enabled = self.inspector.script_enabled.take().unwrap_or(enabled);
            let (n, k, v) = (name.clone(), key.clone(), value.clone());
            self.link
                .with_server(move |s| crate::templates::rc_set_job(s, &n, &k, &v, enabled))
                .await
                .unwrap_or_else(|| json!({"ok": false, "detail": "the core is gone"}))
        } else {
            // not through the request line: an empty value, spaces, a leading `--` stay
            let (n, k, v) = (name.clone(), key.clone(), value.clone());
            self.link
                .with_server(move |s| s.set_field(&n, &k, &v).to_value())
                .await
                .unwrap_or_else(|| json!({"ok": false, "detail": "the core is gone"}))
        };
        let ok = reply["ok"] == true;
        let detail = reply["detail"].as_str().unwrap_or("refused").to_string();
        if ok {
            self.inspector.errors.borrow_mut().remove(&key);
            if key == "name" {
                *self.inspector.target.borrow_mut() = Some(value.clone());
                if l.kind == "cable" {
                    self.canvas.select_cable(Some(&value));
                } else {
                    self.canvas.select(&[value.as_str()]);
                }
            } else if key == "crossover" {
                self.canvas.select_cable(Some(&name));
            }
            self.reinspect();
        } else {
            if key == "name" {
                self.canvas.expect_rename(&name, &value, false);
            }
            self.show_refusal(&key, detail);
        }
    }

    /// A refused value: on its field, and in its group's description.
    fn show_refusal(&self, key: &str, detail: String) {
        let fe = self
            .inspector
            .editors
            .borrow()
            .iter()
            .find(|e| e.key == key)
            .map(|e| (e.editor.row(), e.group.clone(), e.label.clone()));
        if let Some((row, group, label)) = fe {
            row.add_css_class("error");
            // the description is markup: the refusal is text
            group.set_description(Some(&glib::markup_escape_text(&format!(
                "{label}: {detail}"
            ))));
        }
        self.inspector
            .errors
            .borrow_mut()
            .insert(key.to_string(), detail);
    }
}
