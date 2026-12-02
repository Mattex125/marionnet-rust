// xforest documents: netmodel/network.json and netmodel/dotoptions.json.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The `marionnet/xforest` document: a forest of `(tag, attributes)` nodes.
//!
//! ```json
//! { "format": "marionnet/xforest", "version": 3,
//!   "roots": [ { "tag": "network", "attrs": [ [ "name", "lab" ] ], "children": [] } ] }
//! ```
//!
//! Attributes are an ordered list of pairs, never a JSON object: the oracle interprets them
//! sequentially and a hand-edited file may repeat a key (the last one wins when interpreted).
//! Both are preserved here; interpretation belongs to the model.

use super::json::{self, json_of_text, kind_of, member, text_of_json, Text};
use super::{fail, Result};
use serde_json::{Map, Value};

pub const FORMAT: &str = "marionnet/xforest";
pub const VERSION: i64 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tree {
    pub tag: Text,
    pub attrs: Vec<(Text, Text)>,
    pub children: Vec<Tree>,
}

impl Tree {
    pub fn new(tag: &str) -> Tree {
        Tree {
            tag: tag.into(),
            ..Default::default()
        }
    }
    /// The value of an attribute as the oracle reads it: the LAST occurrence wins.
    pub fn attr(&self, key: &str) -> Option<&Text> {
        self.attrs
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }
    pub fn with_attr(mut self, key: &str, value: impl Into<Text>) -> Tree {
        self.attrs.push((key.into(), value.into()));
        self
    }
}

pub type Forest = Vec<Tree>;

fn json_of_tree(t: &Tree) -> Value {
    let mut m = Map::new();
    m.insert("tag".into(), json_of_text(&t.tag));
    m.insert(
        "attrs".into(),
        Value::Array(
            t.attrs
                .iter()
                .map(|(k, v)| Value::Array(vec![json_of_text(k), json_of_text(v)]))
                .collect(),
        ),
    );
    m.insert(
        "children".into(),
        Value::Array(t.children.iter().map(json_of_tree).collect()),
    );
    Value::Object(m)
}

fn forest_of_json(v: &Value) -> Result<Forest> {
    match v {
        Value::Array(a) => a.iter().map(tree_of_json).collect(),
        j => fail(format!("expected an array of trees, found {}", kind_of(j))),
    }
}

fn tree_of_json(v: &Value) -> Result<Tree> {
    let m = match v {
        Value::Object(m) => m,
        j => {
            return fail(format!(
                "expected a tree as an object, found {}",
                kind_of(j)
            ))
        }
    };
    let w = "a tree";
    let tag = text_of_json("tag", member(w, m, "tag")?)?;
    let attrs = match member(w, m, "attrs")? {
        Value::Array(a) => a
            .iter()
            .map(|p| match p {
                Value::Array(kv) if kv.len() == 2 => Ok((
                    text_of_json("attribute name", &kv[0])?,
                    text_of_json("attribute value", &kv[1])?,
                )),
                j => fail(format!(
                    "expected an attribute as a [name, value] pair, found {}",
                    kind_of(j)
                )),
            })
            .collect::<Result<Vec<_>>>()?,
        j => {
            return fail(format!(
                "expected \"attrs\" as an array, found {}",
                kind_of(j)
            ))
        }
    };
    let children = forest_of_json(member(w, m, "children")?)?;
    Ok(Tree {
        tag,
        attrs,
        children,
    })
}

pub fn to_text(forest: &Forest) -> String {
    json::to_text(
        FORMAT,
        VERSION,
        vec![(
            "roots",
            Value::Array(forest.iter().map(json_of_tree).collect()),
        )],
    )
}

pub fn of_text(text: &[u8]) -> Result<Forest> {
    json::of_text(FORMAT, VERSION, text, |m| {
        forest_of_json(member("the toplevel object", m, "roots")?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_order_and_duplicates() {
        let t = Tree::new("network").with_attr("name", "lab");
        let mut m = Tree::new("machine")
            .with_attr("label", "a")
            .with_attr("name", "m1")
            .with_attr("label", "b");
        m.attrs.push(("raw".into(), Text(vec![0xff, 0x00])));
        let forest = vec![Tree {
            children: vec![m.clone()],
            ..t
        }];
        let back = of_text(to_text(&forest).as_bytes()).unwrap();
        assert_eq!(back, forest);
        assert_eq!(back[0].children[0].attr("label").unwrap(), "b");
    }

    #[test]
    fn reads_what_the_oracle_writes() {
        let oracle = br#"{
  "format": "marionnet/xforest",
  "version": 3,
  "roots": [
    {
      "tag": "network",
      "attrs": [],
      "children": [
        {
          "tag": "cable",
          "attrs": [ [ "name", "c1" ], [ "crossover", "false" ], [ "label", { "b64": "aHViIMOp" } ] ],
          "children": []
        }
      ]
    }
  ]
}
"#;
        let f = of_text(oracle).unwrap();
        assert_eq!(f[0].children[0].attr("name").unwrap(), "c1");
        assert_eq!(f[0].children[0].attr("label").unwrap(), "hub é");
    }

    #[test]
    fn structural_errors() {
        let e = |t: &str| of_text(t.as_bytes()).unwrap_err().0;
        assert_eq!(
            e(r#"{"format":"marionnet/xforest","version":3}"#),
            "missing member \"roots\" in the toplevel object"
        );
        assert_eq!(
            e(r#"{"format":"marionnet/xforest","version":3,"roots":{}}"#),
            "expected an array of trees, found an object"
        );
        assert_eq!(
            e(
                r#"{"format":"marionnet/xforest","version":3,"roots":[{"tag":"n","attrs":[["a"]],"children":[]}]}"#
            ),
            "expected an attribute as a [name, value] pair, found an array"
        );
    }
}
