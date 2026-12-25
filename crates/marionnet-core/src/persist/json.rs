// The plumbing shared by every JSON document of a `.mar` v3 project.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The plumbing shared by every JSON document of a project.
//!
//! - **Envelope**: `{"format": <name>, "version": 3, <members…>}`, checked exactly on reading.
//! - **Byte-safe strings** ([`Text`]): a string that is valid UTF-8 is written as a JSON string,
//!   anything else as `{"b64": "<base64>"}`; both forms are accepted on reading. The OCaml
//!   data are byte strings, and a project may carry bytes in a forgotten locale.
//! - **Writing**: pretty-printed, newline-terminated, deterministic (the same model always gives
//!   the same bytes). The layout is not the oracle's byte for byte — only semantic equality is
//!   required between the two implementations — but it is ordinary JSON any tool reads.
//!
//! Error messages reproduce the oracle's (`Json_bricks`) wording.

use super::{fail, Error, Result};
use base64::Engine;
use serde_json::{Map, Value};
use std::fmt;

/// A byte string, as the OCaml side has them: usually UTF-8, not necessarily.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Text(pub Vec<u8>);

impl Text {
    pub fn as_str(&self) -> Option<&str> {
        std::str::from_utf8(&self.0).ok()
    }
    pub fn to_string_lossy(&self) -> String {
        String::from_utf8_lossy(&self.0).into_owned()
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl From<&str> for Text {
    fn from(s: &str) -> Self {
        Text(s.as_bytes().to_vec())
    }
}
impl From<String> for Text {
    fn from(s: String) -> Self {
        Text(s.into_bytes())
    }
}
impl PartialEq<str> for Text {
    fn eq(&self, other: &str) -> bool {
        self.0 == other.as_bytes()
    }
}
impl PartialEq<&str> for Text {
    fn eq(&self, other: &&str) -> bool {
        self.0 == other.as_bytes()
    }
}
impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.as_str() {
            Some(s) => write!(f, "{s:?}"),
            None => write!(
                f,
                "b64:{}",
                base64::engine::general_purpose::STANDARD.encode(&self.0)
            ),
        }
    }
}
impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_string_lossy())
    }
}

/// The oracle's way of naming the kind of a JSON value in a message.
pub fn kind_of(v: &Value) -> &'static str {
    match v {
        Value::String(_) => "a string",
        Value::Number(n) if n.is_i64() || n.is_u64() => "an integer",
        Value::Number(_) => "a float",
        Value::Bool(_) => "a boolean",
        Value::Null => "null",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

pub fn json_of_text(t: &Text) -> Value {
    match t.as_str() {
        Some(s) => Value::String(s.to_string()),
        None => {
            let mut m = Map::new();
            m.insert(
                "b64".into(),
                Value::String(base64::engine::general_purpose::STANDARD.encode(&t.0)),
            );
            Value::Object(m)
        }
    }
}

pub fn text_of_json(what: &str, v: &Value) -> Result<Text> {
    match v {
        Value::String(s) => Ok(Text::from(s.as_str())),
        Value::Object(m) if m.len() == 1 && m.get("b64").map(Value::is_string).unwrap_or(false) => {
            let b = m["b64"].as_str().unwrap_or_default();
            base64::engine::general_purpose::STANDARD
                .decode(b)
                .map(Text)
                .map_err(|e| Error(format!("{what}: invalid base64 content ({e})")))
        }
        j => fail(format!(
            "{what}: expected a string or a {{\"b64\": ...}} object, found {}",
            kind_of(j)
        )),
    }
}

/// `member "key"` of the oracle: required, with the place named in the error.
pub fn member<'a>(where_: &str, fields: &'a Map<String, Value>, key: &str) -> Result<&'a Value> {
    fields
        .get(key)
        .ok_or_else(|| Error(format!("missing member \"{key}\" in {where_}")))
}

/// Encode a document: the envelope, then the members, pretty-printed, newline-terminated.
pub fn to_text(format: &str, version: i64, members: Vec<(&str, Value)>) -> String {
    let mut m = Map::new();
    m.insert("format".into(), Value::String(format.into()));
    m.insert("version".into(), Value::from(version));
    for (k, v) in members {
        m.insert(k.into(), v);
    }
    let mut out = String::new();
    pretty(&Value::Object(m), 0, &mut out);
    out.push('\n');
    out
}

/// Decode a document: well-formed JSON, an object, the expected format and version, then
/// `decode` on the members.
pub fn of_text<T>(
    format: &str,
    version: i64,
    text: &[u8],
    decode: impl FnOnce(&Map<String, Value>) -> Result<T>,
) -> Result<T> {
    let v: Value = serde_json::from_slice(text)
        .map_err(|e| Error(format!("not a well-formed JSON text: {e}")))?;
    let fields = match &v {
        Value::Object(m) => m,
        j => return fail(format!("expected an object, found {}", kind_of(j))),
    };
    let where_ = "the toplevel object";
    match member(where_, fields, "format")? {
        Value::String(f) if f == format => {}
        Value::String(f) => {
            return fail(format!(
                "unexpected format \"{f}\" (expecting \"{format}\")"
            ))
        }
        j => {
            return fail(format!(
                "\"format\" should be a string, found {}",
                kind_of(j)
            ))
        }
    }
    match member(where_, fields, "version")? {
        Value::Number(n) if n.as_i64() == Some(version) => {}
        Value::Number(n) if n.is_i64() => {
            return fail(format!(
                "unsupported version {n} (this binary understands {version})"
            ))
        }
        j => {
            return fail(format!(
                "\"version\" should be an integer, found {}",
                kind_of(j)
            ))
        }
    }
    decode(fields)
}

const WIDTH: usize = 78;

/// Write a value that is on one line in any case.
fn scalar(v: &Value, out: &mut String) {
    match v {
        Value::String(s) => quoted(s, out),
        // (a `Value` always serializes: no map with other keys than strings can be built)
        v => out.push_str(&serde_json::to_string(v).unwrap_or_default()),
    }
}

fn quoted(s: &str, out: &mut String) {
    let as_it_is = |b: u8| b >= b' ' && b != b'"' && b != b'\\';
    if s.bytes().all(as_it_is) {
        out.extend(["\"", s, "\""]);
    } else {
        out.push_str(&serde_json::to_string(s).unwrap_or_default());
    }
}

/// Write the one-line form of a value, if `out` is no longer than `end` with it. If not, a piece
/// of it is written, and the answer is `false`.
fn inline(v: &Value, end: usize, out: &mut String) -> bool {
    match v {
        Value::Array(a) if a.is_empty() => out.push_str("[]"),
        Value::Object(m) if m.is_empty() => out.push_str("{}"),
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                out.push_str(if i == 0 { "[ " } else { ", " });
                if !inline(x, end, out) {
                    return false;
                }
            }
            out.push_str(" ]");
        }
        Value::Object(m) => {
            for (i, (k, x)) in m.iter().enumerate() {
                out.push_str(if i == 0 { "{ " } else { ", " });
                quoted(k, out);
                out.push_str(": ");
                if !inline(x, end, out) {
                    return false;
                }
            }
            out.push_str(" }");
        }
        Value::String(s) if out.len() + s.len() > end => return false,
        x => scalar(x, out),
    }
    out.len() <= end
}

fn pretty(v: &Value, indent: usize, out: &mut String) {
    let start = out.len();
    let toplevel = matches!(v, Value::Object(m) if m.len() > 1 && indent == 0);
    if !toplevel && inline(v, start + WIDTH.saturating_sub(indent), out) {
        return;
    }
    out.truncate(start);
    let pad = " ".repeat(indent + 2);
    match v {
        Value::Array(a) => {
            out.push_str("[\n");
            for (i, x) in a.iter().enumerate() {
                out.push_str(&pad);
                pretty(x, indent + 2, out);
                out.push_str(if i + 1 < a.len() { ",\n" } else { "\n" });
            }
            out.push_str(&" ".repeat(indent));
            out.push(']');
        }
        Value::Object(m) => {
            out.push_str("{\n");
            let n = m.len();
            for (i, (k, x)) in m.iter().enumerate() {
                out.push_str(&pad);
                quoted(k, out);
                out.push_str(": ");
                pretty(x, indent + 2, out);
                out.push_str(if i + 1 < n { ",\n" } else { "\n" });
            }
            out.push_str(&" ".repeat(indent));
            out.push('}');
        }
        x => scalar(x, out),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What has room on a line of 78 is on one line, wherever it begins.
    #[test]
    fn a_line_is_as_long_as_it_can_be() {
        for (indent, longest) in [(0, 78), (10, 68), (90, 0)] {
            for more in [0, 1] {
                // [ "xxx", {}, { "k": [ 1 ] } ]
                let filler = "x".repeat((longest + more as usize).saturating_sub(29));
                let v = serde_json::json!([filler, {}, {"k": [1]}]);
                let line = format!("[ \"{filler}\", {{}}, {{ \"k\": [ 1 ] }} ]");
                let mut out = "before ".to_string();
                pretty(&v, indent, &mut out);
                let on_one_line = line.len() <= longest;
                assert_eq!(
                    out == format!("before {line}"),
                    on_one_line,
                    "{indent}: {out}"
                );
                let again: Value =
                    serde_json::from_str(out.strip_prefix("before ").unwrap()).unwrap();
                assert_eq!(again, v);
            }
        }
        let mut out = String::new();
        pretty(
            &serde_json::json!({"a\"\n": "\u{1}è\\", "b": null}),
            2,
            &mut out,
        );
        assert_eq!(out, "{ \"a\\\"\\n\": \"\\u0001è\\\\\", \"b\": null }");
    }

    #[test]
    fn text_is_byte_safe() {
        let t = Text(vec![0xff, 0xfe, b'A']);
        let j = json_of_text(&t);
        assert_eq!(j, serde_json::json!({"b64": "//5B"}));
        assert_eq!(text_of_json("x", &j).unwrap(), t);
        assert_eq!(
            json_of_text(&Text::from("è ☃")),
            Value::String("è ☃".into())
        );
        assert_eq!(
            text_of_json("x", &serde_json::json!({"b64": "aHViIMOp"})).unwrap(),
            "hub é"
        );
    }

    #[test]
    fn envelope_errors_use_the_oracle_wording() {
        let e = |t: &str| {
            of_text("marionnet/xforest", 3, t.as_bytes(), |_| Ok(()))
                .unwrap_err()
                .0
        };
        assert_eq!(e("[1]"), "expected an object, found an array");
        assert_eq!(
            e(r#"{"format":"x","version":3}"#),
            "unexpected format \"x\" (expecting \"marionnet/xforest\")"
        );
        assert_eq!(
            e(r#"{"format":"marionnet/xforest","version":4}"#),
            "unsupported version 4 (this binary understands 3)"
        );
        assert_eq!(
            e(r#"{"format":"marionnet/xforest","version":"3"}"#),
            "\"version\" should be an integer, found a string"
        );
        assert_eq!(
            e(r#"{"version":3}"#),
            "missing member \"format\" in the toplevel object"
        );
        assert!(e("{").starts_with("not a well-formed JSON text:"));
    }

    #[test]
    fn writing_is_deterministic_and_rereadable() {
        let t = to_text(
            "f",
            3,
            vec![("rows", serde_json::json!([["name", "m1"], ["label", ""]]))],
        );
        assert!(t.ends_with('\n'));
        assert_eq!(
            t,
            to_text(
                "f",
                3,
                vec![("rows", serde_json::json!([["name", "m1"], ["label", ""]]))]
            )
        );
        let back: Value = serde_json::from_str(&t).unwrap();
        assert_eq!(back["rows"][0][1], "m1");
    }
}
