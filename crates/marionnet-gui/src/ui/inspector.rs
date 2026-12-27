// The inspector: the side panel of the selected component or cable.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Its pages are built from the registry and from what the core answers (`get`, `ifconfig`,
//! `defects`, `rc-get`, `can`), never from knowledge of its own: a kind with no special page
//! gets a complete form all the same. Every edit is a verb; a refusal is shown inline, on the
//! field and in its group, with the core's own words.
//!
//! The pages are made for each component, and then follow it: what an edit or a script changes
//! is shown in the fields that are there, but for those where something else is being written.
//!
//! Each editable value has a key (for the tests, `inspector_keys`): a field of the registry
//! (`memory`, `distrib`, `rc_config`…), `crossover` for a cable, `ifconfig:<port>:<slug>`,
//! `defects:<port>:<direction>:<slug>` (`defects::<direction>:<slug>` for a cable).

use super::Ui;
use crate::ui::sim::NODE_ACTIONS;
use adw::prelude::*;
use gtk::{gdk, glib};
use marionnet_core::control::{Reply, Server};
use marionnet_core::registry::{self, ChoiceSource, FieldSpec, FieldType};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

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
    /// Which component it is, whatever its name is by now.
    id: u64,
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
    fn value(&self, key: &str) -> &str {
        let v = self.fields.get(key).and_then(Value::as_str);
        v.unwrap_or_default()
    }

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

/// `known`: what is known already of the component of this name, which may have got another since:
/// which one it is, and its `no_ipv6` (to know it, a script runs).
fn load_job(s: &Server, name: &str, known: Option<(u64, bool)>) -> Option<Loaded> {
    let now = known.and_then(|(id, _)| s.lock().net.name_of(id));
    let name = now.as_deref().unwrap_or(name);
    let no_ipv6 = known.map(|(_, no_ipv6)| no_ipv6);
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
    let id = {
        let st = s.lock();
        let (nodes, cables) = (&st.net.nodes, &st.net.cables);
        let node = nodes.iter().find(|n| n.name == name).map(|n| n.id);
        node.or_else(|| cables.iter().find(|c| c.name == name).map(|c| c.id))?
    };
    let mut l = Loaded {
        id,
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
    l.no_ipv6 =
        kind == "nat_bridge" && no_ipv6.unwrap_or_else(|| !marionnet_core::host::has_ipv6_uplink());
    Some(l)
}

/// The widget that edits a value.
#[derive(Clone)]
enum Editor {
    Entry(adw::EntryRow),
    Spin(adw::SpinRow),
    Switch(adw::SwitchRow),
    Combo(adw::ComboRow, Rc<RefCell<Vec<String>>>),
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
            Editor::Combo(r, opts) => {
                let chosen = opts.borrow().get(r.selected() as usize).cloned();
                chosen.unwrap_or_default()
            }
            Editor::Script(_, c) => c.borrow().1.clone(),
        }
    }

    /// Show `v` (no edit is sent: the caller holds the loading flag).
    fn show(&self, v: &str) {
        match self {
            Editor::Entry(r) => {
                // (its button is there for what a person writes)
                r.set_show_apply_button(false);
                r.set_text(v);
                r.set_show_apply_button(true);
                if r.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {
                    r.set_position(-1);
                }
            }
            Editor::Spin(r) => {
                r.set_value(v.parse().unwrap_or(0.0));
                // (what is typed stays there, when the value was this already)
                if r.text() != v {
                    r.set_text(v);
                }
            }
            Editor::Switch(r) => r.set_active(v == "true"),
            Editor::Combo(r, opts) => {
                let at = opts.borrow().iter().position(|o| o == v);
                if let Some(i) = at {
                    r.set_selected(i as u32);
                }
            }
            Editor::Script(_, c) => c.borrow_mut().1 = v.to_string(),
        }
    }

    /// A value of the core as `value` gives it when it is what is shown.
    fn as_shown(&self, v: &str) -> String {
        match self {
            Editor::Spin(_) => format!("{}", v.parse::<f64>().unwrap_or(0.0) as i64),
            Editor::Switch(_) => (v == "true").to_string(),
            _ => v.to_string(),
        }
    }

    /// Can this value be shown? (A list has only its choices.)
    fn has(&self, v: &str) -> bool {
        match self {
            Editor::Combo(_, opts) => opts.borrow().iter().any(|o| o == v),
            _ => true,
        }
    }

    /// The choices there are now (the caller then shows one).
    fn offer(&self, choices: &[String]) {
        if let Editor::Combo(r, opts) = self {
            if *opts.borrow() != choices {
                *opts.borrow_mut() = choices.to_vec();
                r.set_model(Some(&choices_shown(choices)));
            }
        }
    }

    /// The script the core has now.
    fn show_script(&self, enabled: bool, content: &str) {
        if let Editor::Script(r, c) = self {
            r.set_subtitle(&script_summary(enabled, content));
            *c.borrow_mut() = (enabled, content.to_string());
        }
    }
}

fn choices_shown(choices: &[String]) -> gtk::StringList {
    let none_for_empty = |o: &String| if o.is_empty() { "(none)" } else { o }.to_string();
    let shown: Vec<String> = choices.iter().map(none_for_empty).collect();
    gtk::StringList::new(&shown.iter().map(String::as_str).collect::<Vec<_>>())
}

fn script_summary(enabled: bool, content: &str) -> String {
    let state = if enabled { "Enabled" } else { "Disabled" };
    format!("{state} · {} line(s)", content.lines().count())
}

struct FieldEditor {
    key: String,
    label: String,
    editor: Editor,
    group: Rc<Group>,
    /// The value the core had when it was last read: with another one here, it is a person who
    /// is writing it.
    read: RefCell<String>,
    /// The value sent to the core, until it answers.
    sent: RefCell<Option<String>>,
}

impl FieldEditor {
    /// Somebody is writing here: the text is neither what the core has nor what was just sent to
    /// it.
    fn being_written(&self) -> bool {
        let text = match &self.editor {
            Editor::Entry(r) => r.text(),
            // (what is typed in it is its value only later)
            Editor::Spin(r) => r.text(),
            _ => return false,
        };
        text != *self.read.borrow() && self.sent.borrow().as_deref() != Some(text.as_str())
    }

    /// The core has the value `v` now, among these choices.
    fn follow(&self, v: &str, choices: Option<&Vec<String>>) {
        let here = self.editor.value();
        let written = here != *self.read.borrow();
        if let Some(c) = choices {
            self.editor.offer(c);
        }
        let v = self.editor.as_shown(v);
        let shown = if written && self.editor.has(&here) {
            &here
        } else {
            &v
        };
        if self.editor.value() != *shown {
            self.editor.show(shown);
        }
        *self.read.borrow_mut() = v;
    }
}

struct Group {
    widget: adw::PreferencesGroup,
    /// What is written under its title, besides the refusals.
    note: RefCell<String>,
}

impl Group {
    fn new(title: &str) -> Rc<Group> {
        Rc::new(Group {
            widget: adw::PreferencesGroup::builder().title(title).build(),
            note: RefCell::default(),
        })
    }
}

/// A group of fields that are texts, for a page made of them.
struct Texts {
    title: String,
    note: String,
    /// Key, label, value.
    fields: Vec<(String, String, String)>,
}

/// The interfaces of a component, by port.
fn interfaces_of(l: &Loaded) -> Vec<Texts> {
    let ports = l.ifconfig["rows"][0]["children"].as_array();
    let group = |p: &Value| {
        let port = p["fields"]["Name"].as_str().unwrap_or_default();
        let value = |column: &str| p["fields"][column].as_str().unwrap_or_default();
        // taken, but not what a guest makes an address of: said here, where it is written
        let (address, gateway) = (value("IPv6 address"), value("IPv6 gateway"));
        let faults = marionnet_core::net::ipv6_at_fault(address, gateway, value("MTU"));
        let field = |(slug, column): (&str, &str)| {
            let key = format!("ifconfig:{port}:{slug}");
            (key, column.to_string(), value(column).to_string())
        };
        Texts {
            title: port.to_string(),
            note: faults.join("\n"),
            fields: SLUG_LABELS.into_iter().map(field).collect(),
        }
    };
    ports.into_iter().flatten().map(group).collect()
}

/// The defects of a component, by port, or those of a cable.
fn quality_of(l: &Loaded) -> Vec<Texts> {
    let root = &l.defects["rows"][0];
    let texts = |title: &str, port: &str, directions: &Value| {
        let mut fields = vec![];
        for d in directions.as_array().into_iter().flatten() {
            let dir = d["fields"]["Type"].as_str().unwrap_or_default();
            for (slug, column) in DEFECT_LABELS {
                let v = d["fields"][column].as_str().unwrap_or_default();
                fields.push((
                    format!("defects:{port}:{dir}:{slug}"),
                    format!("{dir} · {column}"),
                    v.to_string(),
                ));
            }
        }
        Texts {
            title: title.to_string(),
            note: String::new(),
            fields,
        }
    };
    if l.kind == "cable" {
        return vec![texts("Both directions", "", &root["children"])];
    }
    let ports = root["children"].as_array().into_iter().flatten();
    ports
        .map(|p| {
            let port = p["fields"]["Name"].as_str().unwrap_or_default();
            texts(port, port, &p["children"])
        })
        .collect()
}

/// The ends of a cable.
fn ends_of(l: &Loaded) -> String {
    let f = |k: &str| l.fields.get(k).and_then(Value::as_str).unwrap_or("?");
    format!(
        "From {} ({}) to {} ({}).",
        f("leftnodename"),
        f("leftreceptname"),
        f("rightnodename"),
        f("rightreceptname"),
    )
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
    /// The journal chosen, and where it is shown.
    journal: (gtk::DropDown, gtk::TextView),
    /// The latest reading of a journal: an older one still on its way shows nothing.
    journal_reading: Cell<u64>,
    /// What can be done to the component: its verb (`console` for its terminal), its button.
    actions: Vec<(&'static str, gtk::Button)>,
    no_action: gtk::Label,
    target: RefCell<Option<String>>,
    loaded: RefCell<Option<Loaded>>,
    editors: RefCell<Vec<FieldEditor>>,
    errors: RefCell<BTreeMap<String, String>>,
    loading: Cell<bool>,
    /// The readings of the component asked for so far, and the latest one shown.
    asked: Cell<u64>,
    shown: Cell<u64>,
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
            // (with more, the names of the pages are cut)
            .margin_start(2)
            .margin_end(2)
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
        let which = gtk::DropDown::from_strings(&JOURNALS);
        let view = gtk::TextView::builder()
            .editable(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .vexpand(true)
            .build();
        let actions = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        let no_action = gtk::Label::builder()
            .label("Nothing can be done to it now.")
            .css_classes(["dim-label"])
            .build();
        let button = |(verb, label): (&'static str, &str)| {
            let console = verb == "console";
            let b = gtk::Button::with_label(label);
            b.set_action_target_value(Some(&String::new().to_variant()));
            b.set_action_name(Some(if console {
                "win.console"
            } else {
                "win.node-action"
            }));
            actions.append(&b);
            (verb, b)
        };
        let terminal = [("console", "Open Terminal")];
        let buttons = NODE_ACTIONS.into_iter().chain(terminal).map(button);
        let buttons = buttons.collect();
        actions.append(&no_action);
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
            journal: (which, view),
            journal_reading: Cell::new(0),
            actions: buttons,
            no_action,
            target: RefCell::default(),
            loaded: RefCell::default(),
            editors: RefCell::default(),
            errors: RefCell::default(),
            loading: Cell::new(false),
            asked: Cell::new(0),
            shown: Cell::new(0),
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
            &i.journals,
            Some("journals"),
            "Journals",
            "text-x-generic-symbolic",
        );
        i.stack.add_titled_with_icon(
            &actions,
            Some("actions"),
            "Actions",
            "media-playback-start-symbolic",
        );
        i
    }

    pub fn target(&self) -> Option<String> {
        self.target.borrow().clone()
    }

    /// The panel shows this component, whatever its name is by now.
    fn shows(&self, l: &Loaded) -> bool {
        self.loaded.borrow().as_ref().is_some_and(|x| x.id == l.id)
    }

    /// The name that is known of this component by now.
    fn name_of(&self, l: &Loaded) -> String {
        let loaded = self.loaded.borrow();
        let now = loaded.as_ref().filter(|x| x.id == l.id);
        now.unwrap_or(l).name.clone()
    }

    /// This component has another name.
    fn renamed(&self, l: &Loaded, new: &str) {
        let old = self.name_of(l);
        if let Some(x) = self.loaded.borrow_mut().as_mut().filter(|x| x.id == l.id) {
            x.name = new.to_string();
        }
        if let Some(target) = self.target.borrow_mut().as_mut().filter(|t| **t == old) {
            *target = new.to_string();
        }
    }

    /// Write under the title of a group what was refused in it, then its note.
    fn describe(&self, group: &Rc<Group>) {
        let errors = self.errors.borrow();
        let mut lines = vec![];
        for e in self.editors.borrow().iter() {
            if let Some(why) = errors.get(&e.key).filter(|_| Rc::ptr_eq(&e.group, group)) {
                lines.push(format!("{}: {why}", e.label));
            }
        }
        lines.extend(Some(group.note.borrow().clone()).filter(|n| !n.is_empty()));
        // (a description is markup, and these are texts)
        let text = glib::markup_escape_text(&lines.join("\n"));
        group.widget.set_description(Some(&text));
    }

    fn note(&self, group: &Rc<Group>, note: &str) {
        *group.note.borrow_mut() = note.to_string();
        self.describe(group);
    }

    /// A value goes to the core, or the core has answered.
    fn sends(&self, key: &str, value: &str, on: bool) {
        let editors = self.editors.borrow();
        if let Some(e) = editors.iter().find(|e| e.key == key) {
            let value = Some(value.to_string());
            if on {
                *e.sent.borrow_mut() = value;
            } else if *e.sent.borrow() == value {
                *e.sent.borrow_mut() = None;
            }
        }
    }

    /// An edit went well: the field has this value now.
    fn accepted(&self, key: &str, value: &str) {
        self.errors.borrow_mut().remove(key);
        let editors = self.editors.borrow();
        let Some(e) = editors.iter().find(|e| e.key == key) else {
            return;
        };
        *e.read.borrow_mut() = value.to_string();
        e.editor.row().remove_css_class("error");
        let group = e.group.clone();
        drop(editors);
        self.describe(&group);
    }
}

/// Put `content` in a page, in the place of what is there.
fn fill(page: &adw::Bin, content: &adw::PreferencesPage) {
    super::leave(page.upcast_ref());
    page.set_child(Some(content));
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
        let (which, view) = &self.inspector.journal;
        let again = gtk::Button::from_icon_name("view-refresh-symbolic");
        again.set_tooltip_text(Some("Read the journal again"));
        let row = gtk::Box::builder().spacing(6).build();
        row.append(which);
        row.append(&again);
        self.inspector.journals.append(&row);
        // (it scrolls by itself, under what chooses it; in a page that does it for all, a text
        // that comes before the panel has its width is thousands of lines high, and stays so)
        let page = gtk::ScrolledWindow::builder()
            .child(view)
            .vexpand(true)
            .build();
        self.inspector.journals.append(&page);
        let ui = Rc::downgrade(self);
        let read = move || {
            if let Some(ui) = ui.upgrade() {
                ui.read_journal();
            }
        };
        let r = read.clone();
        which.connect_selected_notify(move |_| r());
        let r = read.clone();
        again.connect_clicked(move |_| r());
        self.inspector.journals.connect_map(move |_| read());
        // hidden, it is no stop of the keyboard either
        self.split
            .bind_property("show-sidebar", &self.inspector.root, "can-focus")
            .sync_create()
            .build();
    }

    /// Show the inspector of a component or a cable (`None`: hide it).
    pub fn inspect(self: &Rc<Self>, target: Option<String>) {
        let i = &self.inspector;
        if *i.target.borrow() != target {
            // what is still being read is of before
            i.shown.set(i.asked.get());
        }
        *i.target.borrow_mut() = target.clone();
        let Some(name) = target.clone() else {
            *i.loaded.borrow_mut() = None;
            self.split.set_show_sidebar(false);
            return;
        };
        let ui = self.clone();
        glib::spawn_future_local(async move {
            if !ui.read_inspected().await {
                return;
            }
            // What was just added is drawn first: the view goes aside for it, and comes back.
            for _ in 0..250 {
                if ui.split.shows_sidebar() || ui.canvas.draws(&name) {
                    break;
                }
                glib::timeout_future(Duration::from_millis(20)).await;
            }
            // Where it opens a second click may be coming, or a component be on its way.
            let width = ui.split.max_sidebar_width();
            if !ui.split.shows_sidebar() && ui.canvas.selected_within(width) {
                ui.canvas.let_go().await;
            }
            if ui.inspector.target() == target {
                ui.split.set_show_sidebar(true);
            }
        });
    }

    /// Read the inspected component, and show it as it is now. `false`: there is none.
    pub(super) async fn read_inspected(self: &Rc<Self>) -> bool {
        let i = &self.inspector;
        let Some(name) = i.target() else {
            return false;
        };
        let asked = i.asked.get() + 1;
        i.asked.set(asked);
        let known = {
            let loaded = i.loaded.borrow();
            let this = loaded.as_ref().filter(|l| l.name == name);
            this.map(|l| (l.id, l.no_ipv6))
        };
        let n = name.clone();
        let loaded = self
            .link
            .with_server(move |s| load_job(s, &n, known))
            .await
            .flatten();
        if i.target().as_deref() != Some(&name) {
            return false; // another selection meanwhile
        }
        if i.shown.get() < asked {
            i.shown.set(asked);
            match &loaded {
                Some(l) => {
                    *i.target.borrow_mut() = Some(l.name.clone());
                    self.show_inspected(l);
                }
                None => self.split.set_show_sidebar(false),
            }
            *i.loaded.borrow_mut() = loaded;
            self.read_journal();
        }
        i.target().is_some_and(|name| self.inspector_ready(&name))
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

    /// Is somebody writing in the field of the panel that `focus` belongs to? (`None`: to none.)
    pub(super) fn field_being_written(&self, focus: &gtk::Widget) -> Option<bool> {
        let editors = self.inspector.editors.borrow();
        let field = editors.iter().find(|e| focus.is_ancestor(&e.editor.row()));
        field.map(FieldEditor::being_written)
    }

    pub fn inspector_error(&self, key: &str) -> Option<String> {
        self.inspector.errors.borrow().get(key).cloned()
    }

    /// What is written over a field, under the title of its group (tests).
    pub fn inspector_note(&self, key: &str) -> Option<String> {
        let editors = self.inspector.editors.borrow();
        let group = &editors.iter().find(|e| e.key == key)?.group;
        let note: String = group.widget.description()?.into();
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

    /// Write in a field without sending it, as a person who has not finished (tests).
    pub fn inspector_write(&self, key: &str, text: &str) {
        let editors = self.inspector.editors.borrow();
        if let Some(e) = editors.iter().find(|e| e.key == key) {
            self.inspector.loading.set(true);
            e.editor.show(text);
            self.inspector.loading.set(false);
        }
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
        let loaded = self.inspector.loaded.borrow().clone();
        if let Some(l) = loaded {
            self.apply_edit(l, key.to_string(), value.to_string()).await;
        }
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

    /// Show what the core says of the inspected component. When it is the one already shown its
    /// fields stay, with the keyboard's focus and what is being written in them.
    fn show_inspected(self: &Rc<Self>, l: &Loaded) {
        let i = &self.inspector;
        let before = i.loaded.borrow().clone().filter(|b| b.id == l.id);
        let ledgrid = registry::by_key(&l.kind).is_some_and(|d| d.caps.ledgrid);
        i.strip.set_visible(ledgrid);
        i.strip
            .set_tooltip_text(Some("Ports: lit while their cable carries traffic"));
        i.strip.queue_draw();
        i.loading.set(true);
        i.title.set_label(&l.name);
        i.title.set_tooltip_text(Some(&l.name));
        let kind_title = registry::by_key(&l.kind)
            .map(|d| d.title)
            .unwrap_or("Cable");
        i.subtitle.set_label(&if l.state.is_empty() {
            kind_title.to_string()
        } else {
            format!("{kind_title} · {}", l.state)
        });
        let page_now = i.stack.visible_child_name();
        if before.is_none() {
            i.editors.borrow_mut().clear();
            i.errors.borrow_mut().clear();
            i.journal.1.buffer().set_text("");
            self.build_properties(l);
        }
        self.follow_properties(l);
        let ports = self.show_texts(&i.interfaces, "ifconfig:", interfaces_of(l));
        let quality = self.show_texts(&i.quality, "defects:", quality_of(l));

        // journals (guests) and actions (components)
        let guest = registry::by_key(&l.kind).is_some_and(|d| d.caps.guest);
        if let Some(p) = i.stack.child_by_name("journals") {
            i.stack.page(&p).set_visible(guest);
        }
        self.show_actions(l);
        if let Some(p) = i.stack.child_by_name("actions") {
            i.stack.page(&p).set_visible(l.kind != "cable");
        }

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
        if before.is_none() || ports || quality {
            super::name_icon_buttons(i.root.upcast_ref());
        }
    }

    /// The properties, by group of the registry.
    fn build_properties(self: &Rc<Self>, l: &Loaded) {
        let i = &self.inspector;
        let props = adw::PreferencesPage::new();
        let mut groups: Vec<(&str, Rc<Group>)> = vec![];
        for f in &l.specs {
            let known = groups.iter().find(|(g, _)| *g == f.group);
            let group = known.map(|(_, g)| g.clone()).unwrap_or_else(|| {
                let g = Group::new(f.group);
                props.add(&g.widget);
                groups.push((f.group, g.clone()));
                g
            });
            let editor = self.editor_for(f, l.value(&f.key), l);
            group.widget.add(&editor.row());
            i.editors.borrow_mut().push(FieldEditor {
                key: f.key.clone(),
                label: f.label.clone(),
                read: RefCell::new(editor.value()),
                sent: RefCell::default(),
                editor,
                group,
            });
        }
        if l.kind == "cable" {
            let g = Group::new("Cable");
            let sw = adw::SwitchRow::builder()
                .title("Crossover")
                .subtitle("Chosen from the endpoints; changing it makes the cable again")
                .active(l.value("crossover") == "true")
                .build();
            self.connect_switch(&sw, "crossover".into());
            g.widget.add(&sw);
            props.add(&g.widget);
            i.editors.borrow_mut().push(FieldEditor {
                key: "crossover".into(),
                label: "Crossover".into(),
                editor: Editor::Switch(sw),
                group: g,
                read: RefCell::new(l.value("crossover").to_string()),
                sent: RefCell::default(),
            });
        }
        fill(&i.properties, &props);
    }

    /// The properties as the core has them now, in the fields there are.
    fn follow_properties(&self, l: &Loaded) {
        let i = &self.inspector;
        let mut notes: Vec<(Rc<Group>, String)> = vec![];
        for e in i.editors.borrow().iter() {
            let spec = l.specs.iter().find(|f| f.key == e.key);
            if e.key == "crossover" {
                notes.push((e.group.clone(), ends_of(l)));
            } else if spec.is_none() {
                continue; // of another page
            }
            if l.no_ipv6 && spec.is_some_and(|f| f.group == "Network") {
                notes.push((e.group.clone(), NO_IPV6.to_string()));
            }
            if let Some((enabled, content)) = l.scripts.get(&e.key) {
                e.editor.show_script(*enabled, content);
            }
            let value = match l.scripts.get(&e.key) {
                Some((_, content)) => content,
                None => l.value(&e.key),
            };
            e.follow(value, l.choices.get(&e.key));
            e.editor.row().set_sensitive(l.can_change(&e.key));
        }
        for (group, note) in notes {
            i.note(&group, &note);
        }
    }

    /// Show a page of texts: its fields follow when they are those already there, else the page
    /// is made again (`true`).
    fn show_texts(self: &Rc<Self>, page: &adw::Bin, prefix: &str, groups: Vec<Texts>) -> bool {
        let i = &self.inspector;
        let mine = |e: &FieldEditor| e.key.starts_with(prefix);
        let fields = || groups.iter().flat_map(|g| &g.fields);
        let any = fields().next().is_some();
        i.stack.page(page).set_visible(any);
        let there = {
            let editors = i.editors.borrow();
            let keys = editors.iter().filter(|e| mine(e)).map(|e| &e.key);
            any && keys.eq(fields().map(|(key, _, _)| key))
        };
        if !there {
            i.editors.borrow_mut().retain(|e| !mine(e));
            i.errors.borrow_mut().retain(|k, _| !k.starts_with(prefix));
            let content = adw::PreferencesPage::new();
            for t in &groups {
                let group = Group::new(&t.title);
                for (key, label, value) in &t.fields {
                    let r = adw::EntryRow::builder()
                        .title(label)
                        .text(value)
                        .show_apply_button(true)
                        .build();
                    self.connect_entry(&r, key.clone());
                    group.widget.add(&r);
                    i.editors.borrow_mut().push(FieldEditor {
                        key: key.clone(),
                        label: label.clone(),
                        editor: Editor::Entry(r),
                        group: group.clone(),
                        read: RefCell::new(value.clone()),
                        sent: RefCell::default(),
                    });
                }
                content.add(&group.widget);
            }
            fill(page, &content);
        }
        let mut notes = vec![];
        {
            let editors = i.editors.borrow();
            let mut fields = editors.iter().filter(|e| mine(e));
            for t in &groups {
                for (n, (_, _, value)) in t.fields.iter().enumerate() {
                    let Some(e) = fields.next() else { break };
                    e.follow(value, None);
                    if n == 0 {
                        notes.push((e.group.clone(), &t.note));
                    }
                }
            }
        }
        for (group, note) in notes {
            i.note(&group, note);
        }
        !there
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
                    if let Some(ui) = ui.upgrade() {
                        ui.edit_field(&key, format!("{}", r.value() as i64));
                    }
                });
                self.mind_the_field(&r);
                Editor::Spin(r)
            }
            FieldType::Choice(_) => {
                let opts = l.choices.get(&f.key).cloned().unwrap_or_default();
                let r = adw::ComboRow::builder()
                    .title(&f.label)
                    .model(&choices_shown(&opts))
                    .tooltip_text(&f.help)
                    .build();
                if let Some(i) = opts.iter().position(|o| o == value) {
                    r.set_selected(i as u32);
                }
                let ui = Rc::downgrade(self);
                let opts = Rc::new(RefCell::new(opts));
                let o2 = opts.clone();
                r.connect_selected_notify(move |r| {
                    let v = o2.borrow().get(r.selected() as usize).cloned();
                    if let Some(ui) = ui.upgrade() {
                        ui.edit_field(&key, v.unwrap_or_default());
                    }
                });
                Editor::Combo(r, opts)
            }
            FieldType::Script => {
                let (enabled, content) = l.scripts.get(&f.key).cloned().unwrap_or_default();
                let r = adw::ActionRow::builder()
                    .title(&f.label)
                    .subtitle(script_summary(enabled, &content))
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
            if let Some(ui) = ui.upgrade() {
                ui.edit_field(&key, r.text().to_string());
            }
        });
        self.mind_the_field(r);
    }

    fn connect_switch(self: &Rc<Self>, r: &adw::SwitchRow, key: String) {
        let ui = Rc::downgrade(self);
        r.connect_active_notify(move |r| {
            if let Some(ui) = ui.upgrade() {
                ui.edit_field(&key, r.is_active().to_string());
            }
        });
    }

    /// What is written in a field is given when the field is left, as with Enter (a number does
    /// so by itself); Escape puts back what was there.
    fn mind_the_field(self: &Rc<Self>, row: &impl IsA<gtk::Widget>) {
        let focus = gtk::EventControllerFocus::new();
        let ui = Rc::downgrade(self);
        focus.connect_leave(move |c| {
            let (Some(ui), Some(row)) = (ui.upgrade(), c.widget()) else {
                return;
            };
            // (one who goes to another window comes back to it)
            let here = |w: gtk::Widget| w.is_ancestor(&row);
            if !GtkWindowExt::focus(&ui.window).is_some_and(here) {
                ui.give_field(&row);
            }
        });
        row.add_controller(focus);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let ui = Rc::downgrade(self);
        keys.connect_key_pressed(move |c, key, _, _| {
            let back = match (key, ui.upgrade(), c.widget()) {
                (gdk::Key::Escape, Some(ui), Some(row)) => ui.put_back(&row),
                _ => false,
            };
            glib::Propagation::from(back)
        });
        row.add_controller(keys);
    }

    /// The field of this row, if somebody is writing in it: its key, its editor, and what was
    /// there.
    fn written_in(&self, row: &gtk::Widget) -> Option<(String, Editor, String)> {
        let editors = self.inspector.editors.borrow();
        let mut written = editors.iter().filter(|e| e.being_written());
        let e = written.find(|e| e.editor.row() == *row)?;
        let before = e.read.borrow().clone();
        Some((e.key.clone(), e.editor.clone(), before))
    }

    /// Give what is written in the field of a row, as Enter does.
    pub(super) fn give_field(&self, row: &gtk::Widget) {
        match self.written_in(row) {
            Some((_, Editor::Entry(r), _)) => {
                // (the button that gives it goes away)
                r.set_show_apply_button(false);
                r.set_show_apply_button(true);
                r.emit_by_name::<()>("apply", &[]);
            }
            Some((_, Editor::Spin(r), _)) => r.update(),
            _ => {}
        }
    }

    /// Put back what was in the field of a row. `false`: nobody is writing in it.
    fn put_back(&self, row: &gtk::Widget) -> bool {
        let Some((key, editor, before)) = self.written_in(row) else {
            return false;
        };
        self.inspector.loading.set(true);
        editor.show(&before);
        self.inspector.loading.set(false);
        self.inspector.accepted(&key, &before);
        true
    }

    /// A person gives a value to a field: of what the panel shows now, for in a moment it may
    /// show another component, or none.
    fn edit_field(self: &Rc<Self>, key: &str, value: String) {
        let i = &self.inspector;
        let Some(l) = i.loaded.borrow().clone().filter(|_| !i.loading.get()) else {
            return;
        };
        let (ui, key) = (self.clone(), key.to_string());
        self.edits(async move { ui.apply_edit(l, key, value).await });
    }

    /// Read the journal chosen, while its page is the one shown. One the guest has not written
    /// yet is looked for again, until it is there.
    fn read_journal(self: &Rc<Self>) {
        let i = &self.inspector;
        let g = i.journal_reading.get() + 1;
        i.journal_reading.set(g);
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            loop {
                let Some(ui) = ui.upgrade() else { return };
                let i = &ui.inspector;
                let Some(name) = i.target().filter(|_| i.journals.is_mapped()) else {
                    return;
                };
                let (which, view) = &i.journal;
                let file = JOURNALS
                    .get(which.selected() as usize)
                    .copied()
                    .unwrap_or("boot");
                let line = format!("log {name} --file={file} --tail=300");
                let r = ui.link.read_verb(line).await;
                if i.journal_reading.get() != g {
                    return;
                }
                let there = r["ok"] == true;
                let text = if there {
                    r["content"].as_str().or(r["text"].as_str())
                } else {
                    r["detail"].as_str()
                };
                let (text, buffer) = (text.unwrap_or_default(), view.buffer());
                let now = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
                if now != text {
                    buffer.set_text(text);
                }
                if there {
                    return;
                }
                drop(ui);
                glib::timeout_future_seconds(1).await;
            }
        });
    }

    /// The buttons of what can be done to it now.
    fn show_actions(&self, l: &Loaded) {
        let i = &self.inspector;
        let terminal =
            l.state == "on" && matches!(l.kind.as_str(), "machine" | "router" | "switch");
        let mut any = false;
        for (verb, b) in &i.actions {
            let (can, target) = match *verb {
                "console" => (terminal, l.name.clone()),
                v => (l.can.iter().any(|a| a == v), format!("{v} {}", l.name)),
            };
            b.set_action_target_value(Some(&target.to_variant()));
            b.set_visible(can);
            any |= can;
        }
        i.no_action.set_visible(!any);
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
                    // (added, not set: Ctrl+Z takes it back)
                    let now = buf.text(&buf.start_iter(), &buf.end_iter(), false);
                    buf.begin_user_action();
                    buf.insert(&mut buf.end_iter(), &crate::snippets::addition(&now, &sn));
                    buf.end_user_action();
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
            let loaded = ui.inspector.loaded.borrow().clone();
            if let Some(l) = loaded {
                ui.apply_edit(l, key, text).await;
            }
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
    async fn apply_edit(self: &Rc<Self>, l: Loaded, key: String, value: String) {
        let name = l.name.clone();
        let running = l.state == "on" || l.state == "sleeping";
        let spec = l.specs.iter().find(|f| f.key == key).cloned();
        if let Some(e) = spec
            .as_ref()
            .and_then(|f| validate(&l.kind, &key, f.ty, &value))
        {
            self.refused(&l, &key, e);
            return;
        }
        if self.inspector.shows(&l) {
            self.inspector.sends(&key, &value, true);
        }
        let needs_choice = running
            && (key.starts_with("ifconfig:") || (key.starts_with("defects:") && l.kind != "cable"));
        let restart = if needs_choice {
            self.restart_choice(&name).await
        } else {
            ""
        };
        let v = value.clone();
        let reply = if let Some(rest) = key.strip_prefix("ifconfig:") {
            let (port, slug) = rest.split_once(':').unwrap_or_default();
            let edit = format!("{port} {slug} {value}{restart}");
            self.component_call(&l, move |s, n| {
                s.dispatch(&format!("ifconfig-set {n} {edit}")).0
            })
            .await
        } else if let Some(rest) = key.strip_prefix("defects:") {
            let mut w = rest.splitn(3, ':');
            let (port, dir, slug) = (
                w.next().unwrap_or_default(),
                w.next().unwrap_or_default(),
                w.next().unwrap_or_default(),
            );
            let edit = if l.kind == "cable" {
                format!("{dir} {slug} {value}")
            } else {
                format!("{port} {dir} {slug} {value}{restart}")
            };
            self.component_call(&l, move |s, n| {
                s.dispatch(&format!("defects-set {n} {edit}")).0
            })
            .await
        } else if key == "crossover" {
            self.component_call(&l, move |s, n| s.remake_cable(n, n, v == "true"))
                .await
        } else if key == "name" {
            self.canvas.expect_rename(&name, &value, true);
            let mut places = self.canvas.places();
            let known = name.clone();
            let job = move |s: &Server, n: &str| {
                for p in places.iter_mut().filter(|p| p.0 == known) {
                    p.0 = n.to_string();
                }
                super::edit::rename_job(s, n, &v, places)
            };
            self.component_call(&l, job).await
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
            let k = key.clone();
            self.component_call(&l, move |s, n| s.write_script(n, Some(&k), v, enabled))
                .await
        } else {
            // not through the request line: an empty value, spaces, a leading `--` stay
            let k = key.clone();
            self.component_call(&l, move |s, n| s.set_by_hand(n, &k, &v))
                .await
        };
        // (the panel may show another component by now, or none, or be going to)
        let shown = self.inspector.shows(&l);
        let chosen = self.inspector.target() == Some(self.inspector.name_of(&l));
        if shown {
            self.inspector.sends(&key, &value, false);
        }
        if reply["ok"] == true {
            if shown {
                self.inspector.accepted(&key, &value);
            }
            if key == "name" {
                self.inspector.renamed(&l, &value);
                if chosen && l.kind == "cable" {
                    self.canvas.select_cable(Some(&value));
                } else if chosen {
                    self.canvas.select(&[value.as_str()]);
                }
            } else if key == "crossover" && chosen {
                self.canvas.select_cable(Some(&name));
            }
            let adjusted = reply["adjusted"].as_array();
            let memory = adjusted.and_then(|all| all.iter().find(|a| a["field"] == "memory"));
            if let Some(now) = memory.and_then(|a| a["new"].as_str()) {
                let name = self.inspector.name_of(&l);
                self.toast(&format!(
                    "{name}: {now} MiB of memory, as its image suggests"
                ));
            }
            self.read_inspected().await;
        } else {
            if key == "name" {
                self.canvas.expect_rename(&name, &value, false);
            }
            let detail = reply["detail"].as_str().unwrap_or("refused");
            self.refused(&l, &key, detail.to_string());
        }
    }

    /// An operation on a component, by the name that it has when its turn comes: it may be
    /// getting another one just now.
    async fn component_call(
        &self,
        l: &Loaded,
        f: impl FnOnce(&Server, &str) -> Reply + Send + 'static,
    ) -> Value {
        let refusal = |why: &str| json!({"ok": false, "detail": why});
        let id = l.id;
        let call = move |s: &Server| {
            let now = s.lock().net.name_of(id);
            now.map(|name| f(s, &name).to_value())
        };
        match self.link.with_server(call).await {
            Some(Some(reply)) => reply,
            Some(None) => refusal("it is not there any more"),
            None => refusal(crate::link::FAILED),
        }
    }

    /// A value was refused: it is said on its field, and to whoever has gone on, to add another
    /// component perhaps, who does not look there.
    fn refused(&self, l: &Loaded, key: &str, detail: String) {
        let shown = self.inspector.shows(l);
        let in_panel = |w: gtk::Widget| w.is_ancestor(&self.inspector.root);
        if !shown || !GtkWindowExt::focus(&self.window).is_some_and(in_panel) {
            self.toast(&format!("{}: {detail}", self.inspector.name_of(l)));
        }
        if shown {
            self.show_refusal(key, detail);
        }
    }

    /// A refused value: on its field, and in its group's description.
    fn show_refusal(&self, key: &str, detail: String) {
        let i = &self.inspector;
        i.errors.borrow_mut().insert(key.to_string(), detail);
        let field = {
            let editors = i.editors.borrow();
            let e = editors.iter().find(|e| e.key == key);
            e.map(|e| (e.editor.row(), e.group.clone()))
        };
        if let Some((row, group)) = field {
            row.add_css_class("error");
            i.describe(&group);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use marionnet_core::inventory::Inventory;
    use marionnet_core::project::State;
    use std::sync::Arc;

    #[test]
    fn a_component_is_found_with_its_new_name() {
        let state = State::new(Arc::new(Inventory::default()));
        let s = Server::new(state).unwrap();
        let file = std::env::temp_dir().join(format!("mrn-named-{}.mar", std::process::id()));
        let does = |line: &str| assert_eq!(s.dispatch(line).0.to_value()["ok"], true, "{line}");
        does(&format!("new {}", file.display()));
        does("add hub H1");
        let l = load_job(&s, "H1", None).unwrap();
        does("set H1 name centre");
        does("add hub H1");
        // it is read with the name that is known, and it is not the one that has it now
        let now = load_job(&s, "H1", Some((l.id, false))).unwrap();
        assert_eq!((now.id, now.name.as_str()), (l.id, "centre"));
        assert_ne!(load_job(&s, "H1", None).unwrap().id, l.id);
        does("close --no-save");
    }
}
