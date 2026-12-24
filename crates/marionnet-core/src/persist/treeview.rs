// treeview documents: states/{ifconfig,defects,states-forest,texts}.json.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The `marionnet/treeview` document: the rows of one of the four side tables of a project
//! (addresses, defects, disk states, documents) and the counter of fresh row identifiers.
//!
//! ```json
//! { "format": "marionnet/treeview", "version": 3, "next_identifier": 42,
//!   "rows": [ { "fields": [ [ "Name", { "kind": "string", "value": "m1" } ] ], "children": [] } ] }
//! ```
//!
//! A field is a `[name, value]` pair (order and duplicates preserved); a value is
//! `{"kind": "string"|"icon"|"checkbox", "value": …}`.

use super::json::{self, json_of_text, kind_of, member, text_of_json, Text};
use super::{fail, Result};
use serde_json::{Map, Value};

pub const FORMAT: &str = "marionnet/treeview";
pub const VERSION: i64 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Item {
    String(Text),
    Icon(Text),
    CheckBox(bool),
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Hash)]
pub struct Row {
    pub fields: Vec<(Text, Item)>,
    pub children: Vec<Row>,
}

impl Row {
    pub fn get(&self, name: &str) -> Option<&Item> {
        self.fields.iter().find(|(k, _)| k == name).map(|(_, v)| v)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Hash)]
pub struct Document {
    pub next_identifier: i64,
    pub rows: Vec<Row>,
}

fn json_of_item(i: &Item) -> Value {
    let (kind, value) = match i {
        Item::String(s) => ("string", json_of_text(s)),
        Item::Icon(s) => ("icon", json_of_text(s)),
        Item::CheckBox(b) => ("checkbox", Value::Bool(*b)),
    };
    let mut m = Map::new();
    m.insert("kind".into(), Value::String(kind.into()));
    m.insert("value".into(), value);
    Value::Object(m)
}

fn item_of_json(v: &Value) -> Result<Item> {
    let m = match v {
        Value::Object(m) => m,
        j => {
            return fail(format!(
                "expected a field value as an object, found {}",
                kind_of(j)
            ))
        }
    };
    let w = "a field value";
    let value = member(w, m, "value")?;
    match member(w, m, "kind")? {
        Value::String(k) if k == "string" => {
            Ok(Item::String(text_of_json("a string value", value)?))
        }
        Value::String(k) if k == "icon" => Ok(Item::Icon(text_of_json("an icon value", value)?)),
        Value::String(k) if k == "checkbox" => match value {
            Value::Bool(b) => Ok(Item::CheckBox(*b)),
            j => fail(format!(
                "a checkbox value should be a boolean, found {}",
                kind_of(j)
            )),
        },
        Value::String(k) => fail(format!(
            "unknown field kind \"{k}\" (expecting string, checkbox or icon)"
        )),
        j => fail(format!("\"kind\" should be a string, found {}", kind_of(j))),
    }
}

fn json_of_row(r: &Row) -> Value {
    let mut m = Map::new();
    m.insert(
        "fields".into(),
        Value::Array(
            r.fields
                .iter()
                .map(|(k, v)| Value::Array(vec![json_of_text(k), json_of_item(v)]))
                .collect(),
        ),
    );
    m.insert(
        "children".into(),
        Value::Array(r.children.iter().map(json_of_row).collect()),
    );
    Value::Object(m)
}

fn rows_of_json(v: &Value) -> Result<Vec<Row>> {
    match v {
        Value::Array(a) => a.iter().map(row_of_json).collect(),
        j => fail(format!("expected an array of rows, found {}", kind_of(j))),
    }
}

fn row_of_json(v: &Value) -> Result<Row> {
    let m = match v {
        Value::Object(m) => m,
        j => return fail(format!("expected a row as an object, found {}", kind_of(j))),
    };
    let w = "a row";
    let fields = match member(w, m, "fields")? {
        Value::Array(a) => a
            .iter()
            .map(|f| match f {
                Value::Array(p) if p.len() == 2 => {
                    Ok((text_of_json("a field name", &p[0])?, item_of_json(&p[1])?))
                }
                j => fail(format!(
                    "expected a field as a [name, value] pair, found {}",
                    kind_of(j)
                )),
            })
            .collect::<Result<Vec<_>>>()?,
        j => {
            return fail(format!(
                "expected \"fields\" as an array, found {}",
                kind_of(j)
            ))
        }
    };
    let children = rows_of_json(member(w, m, "children")?)?;
    Ok(Row { fields, children })
}

pub fn to_text(d: &Document) -> String {
    json::to_text(
        FORMAT,
        VERSION,
        vec![
            ("next_identifier", Value::from(d.next_identifier)),
            (
                "rows",
                Value::Array(d.rows.iter().map(json_of_row).collect()),
            ),
        ],
    )
}

pub fn of_text(text: &[u8]) -> Result<Document> {
    json::of_text(FORMAT, VERSION, text, |m| {
        let w = "the toplevel object";
        let next_identifier = match member(w, m, "next_identifier")? {
            Value::Number(n) if n.is_i64() => n.as_i64().unwrap_or_default(),
            j => {
                return fail(format!(
                    "\"next_identifier\" should be an integer, found {}",
                    kind_of(j)
                ))
            }
        };
        Ok(Document {
            next_identifier,
            rows: rows_of_json(member(w, m, "rows")?)?,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let d = Document {
            next_identifier: 7,
            rows: vec![Row {
                fields: vec![
                    ("Name".into(), Item::String("m1".into())),
                    ("Type".into(), Item::Icon("machine".into())),
                    ("_highlight".into(), Item::CheckBox(true)),
                ],
                children: vec![Row {
                    fields: vec![("Name".into(), Item::String(Text(vec![0xe9])))],
                    children: vec![],
                }],
            }],
        };
        assert_eq!(of_text(to_text(&d).as_bytes()).unwrap(), d);
    }

    #[test]
    fn errors() {
        let base = |rows: &str| {
            format!(
                r#"{{"format":"marionnet/treeview","version":3,"next_identifier":0,"rows":{rows}}}"#
            )
        };
        let e = |t: String| of_text(t.as_bytes()).unwrap_err().0;
        assert_eq!(
            e(base(
                r#"[{"fields":[["a",{"kind":"x","value":1}]],"children":[]}]"#
            )),
            "unknown field kind \"x\" (expecting string, checkbox or icon)"
        );
        assert_eq!(
            e(base(
                r#"[{"fields":[["a",{"kind":"checkbox","value":1}]],"children":[]}]"#
            )),
            "a checkbox value should be a boolean, found an integer"
        );
        assert_eq!(
            e(base(r#"[{"fields":[]}]"#)),
            "missing member \"children\" in a row"
        );
    }
}
