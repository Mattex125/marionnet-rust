// The four treeviews of a project: ifconfig, defects, history (states-forest), documents (texts).
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! A treeview is a forest of rows; a row maps column headers to items (string, icon or
//! checkbox). Three columns are *reserved*: `_id` (the row identifier, drawn from
//! `next_identifier`), `_highlight` and `_highlight-color` (GUI state, persisted). Every row is
//! *complete*: a column the caller does not specify takes the column's default (for ifconfig,
//! a fresh random MAC address). Writes through the control channel are checked against the row
//! constraints, then against each column's predicate — the order of the oracle's
//! `constraints_verdict`.

use crate::ocaml::{self, string_of_float, Rng};
use crate::persist::json::Text;
use crate::persist::treeview as ptv;

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Str(String),
    Icon(String),
    Check(bool),
}

impl Item {
    pub fn as_str(&self) -> &str {
        match self {
            Item::Str(s) | Item::Icon(s) => s,
            Item::Check(_) => "",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: String,
    /// Every column but `_id`, reserved ones included.
    pub fields: Vec<(String, Item)>,
    pub children: Vec<Row>,
}

impl Row {
    pub fn get(&self, h: &str) -> Option<&Item> {
        self.fields.iter().find(|(k, _)| k == h).map(|(_, v)| v)
    }
    pub fn str(&self, h: &str) -> String {
        match self.get(h) {
            Some(Item::Str(s)) => s.clone(),
            _ => String::new(),
        }
    }
    pub fn icon(&self, h: &str) -> String {
        match self.get(h) {
            Some(Item::Icon(s)) => s.clone(),
            _ => String::new(),
        }
    }
    pub fn check(&self, h: &str) -> bool {
        matches!(self.get(h), Some(Item::Check(true)))
    }
    pub fn name(&self) -> Option<&str> {
        match self.get(NAME) {
            Some(Item::Str(s)) => Some(s),
            _ => None,
        }
    }
    pub fn set(&mut self, h: &str, v: Item) {
        if let Some(slot) = self.fields.iter_mut().find(|(k, _)| k == h) {
            slot.1 = v;
        } else {
            self.fields.push((h.to_string(), v));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColKind {
    Str,
    Icon,
    Check,
}

#[derive(Debug, Clone)]
pub struct Column {
    pub header: &'static str,
    pub kind: ColKind,
    pub editable: bool,
    pub reserved: bool,
}

const fn col(header: &'static str, kind: ColKind, editable: bool) -> Column {
    Column {
        header,
        kind,
        editable,
        reserved: false,
    }
}

pub const NAME: &str = "Name";
pub const TYPE: &str = "Type";
pub const UNEDITABLE: &str = "_uneditable";
pub const HIGHLIGHT: &str = "_highlight";
pub const HIGHLIGHT_COLOR: &str = "_highlight-color";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TvKind {
    Ifconfig,
    Defects,
    History,
    Documents,
}

impl TvKind {
    pub fn name(self) -> &'static str {
        match self {
            TvKind::Ifconfig => "ifconfig",
            TvKind::Defects => "defects",
            TvKind::History => "history",
            TvKind::Documents => "documents",
        }
    }
    fn columns(self) -> Vec<Column> {
        use ColKind::*;
        let mut cols = match self {
            TvKind::Ifconfig => vec![
                col(NAME, Str, false),
                col(UNEDITABLE, Check, false),
                col(TYPE, Icon, false),
                col("MAC address", Str, true),
                col("MTU", Str, true),
                col("IPv4 address", Str, true),
                col("IPv4 gateway", Str, true),
                col("IPv6 address", Str, true),
                col("IPv6 gateway", Str, true),
            ],
            TvKind::Defects => vec![
                col(NAME, Str, false),
                col(UNEDITABLE, Check, false),
                col(TYPE, Icon, false),
                col("Loss %", Str, true),
                col("Duplication %", Str, true),
                col("Flipped bits %", Str, true),
                col("Minimum delay (ms)", Str, true),
                col("Maximum delay (ms)", Str, true),
            ],
            TvKind::History => vec![
                col(NAME, Str, false),
                col(TYPE, Icon, false),
                col("Activation scenario", Str, false),
                col("Timestamp", Str, false),
                col("Comment", Str, true),
                col("File name", Str, false),
                col("Prefixed filesystem", Str, false),
            ],
            TvKind::Documents => vec![
                col("Icon", Icon, false),
                col("Title", Str, true),
                col("Author", Str, true),
                col("Type", Str, true),
                col("Comment", Str, true),
                col("FileName", Str, false),
                col("Format", Str, false),
            ],
        };
        for (h, k) in [(HIGHLIGHT, Check), (HIGHLIGHT_COLOR, Str)] {
            cols.push(Column {
                header: h,
                kind: k,
                editable: false,
                reserved: true,
            });
        }
        cols
    }
    fn highlight_color(self) -> &'static str {
        match self {
            TvKind::Defects => "Light Coral",
            _ => "Bisque",
        }
    }
}

/// `slug_of_header` of the control server: lowercase alphanumerics, runs of anything else
/// become one dash, no trailing dash.
pub fn slug_of_header(h: &str) -> String {
    let mut b = String::new();
    for c in h.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            b.push(c);
        } else if !b.is_empty() && !b.ends_with('-') {
            b.push('-');
        }
    }
    if b.ends_with('-') {
        b.pop();
    }
    b
}

#[derive(Debug, Clone)]
pub struct Treeview {
    pub kind: TvKind,
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
    pub next_identifier: i64,
    /// ifconfig only: the address generators of the GUI (off by default, persisted).
    pub next_ipv4: i64,
    pub next_ipv6: i64,
}

pub enum Verdict {
    Row(&'static str),
    Column(String),
}

impl Treeview {
    pub fn new(kind: TvKind) -> Self {
        Treeview {
            kind,
            columns: kind.columns(),
            rows: vec![],
            next_identifier: 0,
            next_ipv4: 1,
            next_ipv6: 1,
        }
    }

    pub fn clear(&mut self) {
        *self = Treeview::new(self.kind);
    }

    pub fn visible_headers(&self) -> Vec<&'static str> {
        self.columns
            .iter()
            .filter(|c| !c.reserved)
            .map(|c| c.header)
            .collect()
    }

    pub fn editable_headers(&self) -> Vec<&'static str> {
        self.columns
            .iter()
            .filter(|c| c.editable && !c.reserved)
            .map(|c| c.header)
            .collect()
    }

    fn fresh_id(&mut self) -> String {
        let id = self.next_identifier;
        self.next_identifier += 1;
        id.to_string()
    }

    // ---- traversal -------------------------------------------------------------------

    pub fn find(&self, id: &str) -> Option<&Row> {
        fn go<'a>(rows: &'a [Row], id: &str) -> Option<&'a Row> {
            for r in rows {
                if r.id == id {
                    return Some(r);
                }
                if let Some(x) = go(&r.children, id) {
                    return Some(x);
                }
            }
            None
        }
        go(&self.rows, id)
    }

    pub fn find_mut(&mut self, id: &str) -> Option<&mut Row> {
        fn go<'a>(rows: &'a mut [Row], id: &str) -> Option<&'a mut Row> {
            for r in rows.iter_mut() {
                if r.id == id {
                    return Some(r);
                }
                if let Some(x) = go(&mut r.children, id) {
                    return Some(x);
                }
            }
            None
        }
        go(&mut self.rows, id)
    }

    pub fn root_index(&self, name: &str) -> Option<usize> {
        self.rows.iter().position(|r| r.name() == Some(name))
    }

    pub fn root(&self, name: &str) -> Option<&Row> {
        self.root_index(name).map(|i| &self.rows[i])
    }

    pub fn root_mut(&mut self, name: &str) -> Option<&mut Row> {
        self.root_index(name).map(move |i| &mut self.rows[i])
    }

    /// Every row, depth first.
    pub fn all_rows(&self) -> Vec<&Row> {
        fn go<'a>(rows: &'a [Row], out: &mut Vec<&'a Row>) {
            for r in rows {
                out.push(r);
                go(&r.children, out);
            }
        }
        let mut out = vec![];
        go(&self.rows, &mut out);
        out
    }

    // ---- completion and insertion ----------------------------------------------------

    fn default_of(&mut self, header: &str, rng: &mut Rng) -> Item {
        let s = |x: &str| Item::Str(x.to_string());
        match (self.kind, header) {
            (_, HIGHLIGHT) => Item::Check(false),
            (k, HIGHLIGHT_COLOR) => s(k.highlight_color()),
            (_, UNEDITABLE) => Item::Check(false),
            (TvKind::Ifconfig, "MAC address") => Item::Str(self.generate_mac_address(rng)),
            (TvKind::Ifconfig, "MTU") => s("1500"),
            (TvKind::History, "Activation scenario") => s("[No scenario]"),
            (TvKind::History, "Timestamp") => s(&date_now()),
            (TvKind::History, "Comment") => s("[no comment]"),
            // `treeview_documents.ml`: the column defaults of a document row
            (TvKind::Documents, "Icon") => Item::Icon("text".into()),
            (TvKind::Documents, "Title" | "Author" | "Type" | "Comment") => s("Please edit this"),
            (TvKind::Documents, "Format") => s("auto"),
            _ => match self
                .columns
                .iter()
                .find(|c| c.header == header)
                .map(|c| c.kind)
            {
                Some(ColKind::Check) => Item::Check(false),
                Some(ColKind::Icon) => Item::Icon(String::new()),
                _ => s(""),
            },
        }
    }

    fn generate_mac_address(&self, rng: &mut Rng) -> String {
        let used: Vec<String> = self
            .all_rows()
            .iter()
            .map(|r| r.str("MAC address"))
            .collect();
        loop {
            let (b0, b1, b2) = (rng.int(256), rng.int(256), rng.int(256));
            let m = format!("02:04:06:{b2:02x}:{b1:02x}:{b0:02x}");
            if !used.contains(&m) {
                return m;
            }
        }
    }

    /// The fields of `given`, completed with the defaults of every other column.
    fn complete(&mut self, given: Vec<(String, Item)>, rng: &mut Rng) -> Vec<(String, Item)> {
        let mut fields = given;
        let headers: Vec<&'static str> = self.columns.iter().map(|c| c.header).collect();
        for h in headers {
            if !fields.iter().any(|(k, _)| k == h) {
                let d = self.default_of(h, rng);
                fields.push((h.to_string(), d));
            }
        }
        fields
    }

    /// Add a row (under `parent`, or as a root); returns its id.
    pub fn add_row(
        &mut self,
        parent: Option<&str>,
        given: Vec<(&str, Item)>,
        rng: &mut Rng,
    ) -> String {
        let given = given.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        let fields = self.complete(given, rng);
        let id = self.fresh_id();
        let row = Row {
            id: id.clone(),
            fields,
            children: vec![],
        };
        let mut row = Some(row);
        if let Some(p) = parent {
            if let Some(r) = self.find_mut(p) {
                if let Some(x) = row.take() {
                    r.children.push(x);
                }
            }
        }
        if let Some(x) = row {
            self.rows.push(x);
        }
        id
    }

    /// Remove the row `id`, wherever it is (with its children); `false` if there is none.
    pub fn remove_row(&mut self, id: &str) -> bool {
        fn go(rows: &mut Vec<Row>, id: &str) -> bool {
            if let Some(i) = rows.iter().position(|r| r.id == id) {
                rows.remove(i);
                return true;
            }
            rows.iter_mut().any(|r| go(&mut r.children, id))
        }
        go(&mut self.rows, id)
    }

    pub fn remove_root_by_name(&mut self, name: &str) {
        self.rows.retain(|r| r.name() != Some(name));
    }

    pub fn rename_root(&mut self, old: &str, new: &str) {
        for r in self.rows.iter_mut() {
            if r.name() == Some(old) {
                r.set(NAME, Item::Str(new.to_string()));
            }
        }
    }

    pub fn set_field(&mut self, id: &str, header: &str, v: Item) {
        if let Some(r) = self.find_mut(id) {
            r.set(header, v);
        }
    }

    pub fn field(&self, id: &str, header: &str) -> String {
        self.find(id).map(|r| r.str(header)).unwrap_or_default()
    }

    // ---- constraints -----------------------------------------------------------------

    pub fn constraints_verdict(&self, row: &Row) -> Option<Verdict> {
        let blank_except_identity = |row: &Row| {
            !row.check(UNEDITABLE)
                || row.fields.iter().all(|(k, v)| {
                    k == NAME
                        || k == TYPE
                        || k == UNEDITABLE
                        || k == HIGHLIGHT
                        || k == HIGHLIGHT_COLOR
                        || *v == Item::Str(String::new())
                })
        };
        match self.kind {
            TvKind::Ifconfig => {
                if !blank_except_identity(row) {
                    return Some(Verdict::Row(
                        "you should choose a port to define this parameter",
                    ));
                }
                if row.name() == Some("port0")
                    && row.icon(TYPE) == "router-port"
                    && !crate::net::ipv4_import_is_config(&row.str("IPv4 address"))
                {
                    return Some(Verdict::Row(
                        "the router first port must always have a valid configuration address",
                    ));
                }
            }
            TvKind::Defects if !blank_except_identity(row) => {
                return Some(Verdict::Row(
                    "you should choose a direction to define this parameter",
                ));
            }
            _ => {}
        }
        for (h, v) in &row.fields {
            if !self.can_contain(h, v) {
                return Some(Verdict::Column(h.clone()));
            }
        }
        None
    }

    fn can_contain(&self, header: &str, v: &Item) -> bool {
        let s = match v {
            Item::Str(s) => s.as_str(),
            _ => return true,
        };
        use crate::net::*;
        match (self.kind, header) {
            (TvKind::Ifconfig, "MAC address") => s.is_empty() || is_valid_mac(s),
            (TvKind::Ifconfig, "MTU") => {
                s.is_empty()
                    || ocaml::int_of_string_opt(s)
                        .map(|n| (0..=1521).contains(&n))
                        .unwrap_or(false)
            }
            (TvKind::Ifconfig, "IPv4 address") => {
                s.is_empty() || is_valid_ipv4(s) || is_valid_ipv4_config(s)
            }
            (TvKind::Ifconfig, "IPv4 gateway") => s.is_empty() || is_valid_ipv4(s),
            (TvKind::Ifconfig, "IPv6 address") => {
                s.is_empty() || is_valid_ipv6(s) || is_valid_ipv6_config(s)
            }
            (TvKind::Ifconfig, "IPv6 gateway") => s.is_empty() || is_valid_ipv6(s),
            (TvKind::Defects, "Duplication %") => number_between(s, 0.0, 99.0),
            (TvKind::Defects, "Loss %") | (TvKind::Defects, "Flipped bits %") => {
                number_between(s, 0.0, 100.0)
            }
            (TvKind::Defects, "Minimum delay (ms)") | (TvKind::Defects, "Maximum delay (ms)") => {
                number_between(s, 0.0, 100000.0)
            }
            _ => true,
        }
    }

    // ---- persistence -----------------------------------------------------------------

    pub fn to_document(&self) -> ptv::Document {
        fn conv(r: &Row) -> ptv::Row {
            let mut fields: Vec<(Text, ptv::Item)> = r
                .fields
                .iter()
                .map(|(k, v)| {
                    let t = |s: &str| Text(ocaml::bytes_of_str(s));
                    let item = match v {
                        Item::Str(s) => ptv::Item::String(t(s)),
                        Item::Icon(s) => ptv::Item::Icon(t(s)),
                        Item::Check(b) => ptv::Item::CheckBox(*b),
                    };
                    (Text::from(k.as_str()), item)
                })
                .collect();
            fields.push((
                Text::from("_id"),
                ptv::Item::String(Text::from(r.id.as_str())),
            ));
            ptv::Row {
                fields,
                children: r.children.iter().map(conv).collect(),
            }
        }
        ptv::Document {
            next_identifier: self.next_identifier,
            rows: self.rows.iter().map(conv).collect(),
        }
    }

    /// Replace the content by a document; rows are completed, unknown columns dropped.
    pub fn load_document(&mut self, d: &ptv::Document, rng: &mut Rng) {
        self.clear();
        self.next_identifier = d.next_identifier;
        let mut used: Vec<String> = vec![];
        fn conv(tv: &mut Treeview, r: &ptv::Row, used: &mut Vec<String>, rng: &mut Rng) -> Row {
            let mut id = None;
            let mut given = vec![];
            for (k, v) in &r.fields {
                let k = ocaml::string_of_bytes(&k.0);
                let s = |t: &Text| ocaml::string_of_bytes(&t.0);
                if k == "_id" {
                    if let ptv::Item::String(t) = v {
                        id = Some(s(t));
                    }
                    continue;
                }
                let Some(c) = tv.columns.iter().find(|c| c.header == k) else {
                    continue;
                };
                let item =
                    match (c.kind, v) {
                        (ColKind::Check, ptv::Item::CheckBox(b)) => Item::Check(*b),
                        (ColKind::Icon, ptv::Item::Icon(t))
                        | (ColKind::Icon, ptv::Item::String(t)) => Item::Icon(s(t)),
                        (ColKind::Str, ptv::Item::String(t))
                        | (ColKind::Str, ptv::Item::Icon(t)) => Item::Str(s(t)),
                        _ => continue,
                    };
                if !given.iter().any(|(g, _): &(String, Item)| *g == k) {
                    given.push((k, item));
                }
            }
            let fields = tv.complete(given, rng);
            let id = match id {
                Some(i) if !used.contains(&i) => i,
                _ => tv.fresh_id(),
            };
            if let Ok(n) = id.parse::<i64>() {
                if n >= tv.next_identifier {
                    tv.next_identifier = n + 1;
                }
            }
            used.push(id.clone());
            let children = r.children.iter().map(|c| conv(tv, c, used, rng)).collect();
            Row {
                id,
                fields,
                children,
            }
        }
        let rows: Vec<Row> = d
            .rows
            .iter()
            .map(|r| conv(self, r, &mut used, rng))
            .collect();
        self.rows = rows;
    }

    // ---- children by count (ports) ---------------------------------------------------

    pub fn children_no_of(&self, parent_name: &str) -> usize {
        self.root(parent_name)
            .map(|r| r.children.len())
            .unwrap_or(0)
    }

    /// Remove the last children of a root until it has `n` (adding is the caller's job).
    pub fn truncate_children(&mut self, parent_name: &str, n: usize) {
        if let Some(r) = self.root_mut(parent_name) {
            r.children.truncate(n);
        }
    }
}

fn number_between(s: &str, lo: f64, hi: f64) -> bool {
    if s.is_empty() {
        return true;
    }
    let mut sc = ocaml::Scan::new(s);
    match sc.float() {
        Some(x) => x >= lo && x <= hi,
        None => false,
    }
}

/// What a cell of the defects is worth: the number that its column has taken, "5%" included, and
/// "0,5", as half of the world writes it. The original takes these too, then does not start the
/// component that has one.
pub fn defect(s: &str) -> f64 {
    let s = &s.replace(',', ".");
    let whole = ocaml::float_of_string_opt(s);
    whole.or_else(|| ocaml::Scan::new(s).float()).unwrap_or(0.0)
}

/// The two `Scanf` shapes of the ifconfig MAC validator: six hexadecimal numbers separated by
/// colons, and two characters (any: the digits may be one) per group.
pub fn is_valid_mac(s: &str) -> bool {
    let mut sc = ocaml::Scan::new(s);
    let mut number = |g: usize| (g == 0 || sc.lit(b':').is_some()) && sc.hex(usize::MAX).is_some();
    let b = s.as_bytes();
    (0..6).all(&mut number) && b.len() >= 17 && (0..5).all(|g| b[g * 3 + 2] == b':')
}

/// `UnixExtra.date ~dot:" " ()`: the history's timestamp format.
pub fn date_now() -> String {
    crate::history::date_now()
}

// ---- the defects side effects ----------------------------------------------------------

pub const MIN_DELAY: &str = "Minimum delay (ms)";
pub const MAX_DELAY: &str = "Maximum delay (ms)";

/// `Treeview_defects#edit_side_effects`: keep MIN ≤ MAX, warn about many flipped bits,
/// update the highlight. Returns (adjusted (header, value), warning title).
pub fn defects_edit_side_effects(
    tv: &mut Treeview,
    row_id: &str,
    header: &str,
    new_content: &str,
) -> (Option<(String, String)>, Option<String>) {
    let (adjusted, warning) = if header == MIN_DELAY {
        let min = defect(new_content);
        let max = defect(&tv.field(row_id, MAX_DELAY));
        if min > max {
            let v = string_of_float(min);
            tv.set_field(row_id, MAX_DELAY, Item::Str(v.clone()));
            (Some((MAX_DELAY.to_string(), v)), None)
        } else {
            (None, None)
        }
    } else if header == MAX_DELAY {
        let max = defect(new_content);
        let min = defect(&tv.field(row_id, MIN_DELAY));
        if min > max {
            let v = string_of_float(max);
            tv.set_field(row_id, MIN_DELAY, Item::Str(v.clone()));
            (Some((MIN_DELAY.to_string(), v)), None)
        } else {
            (None, None)
        }
    } else {
        let w = (header == "Flipped bits %" && defect(new_content) > 1.0)
            .then(|| "This value may be too high".to_string());
        (None, w)
    };
    // highlight: defective when any value is > 0
    let defective = tv
        .find(row_id)
        .map(|r| {
            r.fields
                .iter()
                .any(|(k, v)| (k.ends_with(')') || k.ends_with('%')) && defect(v.as_str()) > 0.0)
        })
        .unwrap_or(false);
    tv.set_field(row_id, HIGHLIGHT, Item::Check(defective));
    (adjusted, warning)
}

#[cfg(test)]
mod tests {
    use super::{defect, is_valid_mac, number_between};

    #[test]
    fn a_defect_is_worth_what_its_column_has_taken() {
        for (text, value) in [
            ("", 0.0),
            ("12.5", 12.5),
            ("5%", 5.0),
            ("5 % ", 5.0),
            ("0,5", 0.5),
            ("12,5 %", 12.5),
            ("1_0.5", 10.5),
            ("0x10", 16.0),
            (".5", 0.5),
        ] {
            assert!(number_between(text, 0.0, 100.0));
            assert_eq!(defect(text), value, "{text}");
        }
        assert_eq!(defect("bogus"), 0.0);
    }

    #[test]
    fn mac_addresses_as_the_original_reads_them() {
        for s in [
            "02:04:06:00:00:01",
            "FF:ff:Aa:00:00:01 x",
            "2_:04:06:00:00:0g",
        ] {
            assert!(is_valid_mac(s), "{s}");
        }
        for s in [
            "",
            "2:4:6:0:0:1",
            "02:04:06:00:00:1",
            "02-04-06-00-00-01",
            "_2:04:06:00:00:01",
        ] {
            assert!(!is_valid_mac(s), "{s}");
        }
    }
}
