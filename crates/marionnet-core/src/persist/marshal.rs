// OCaml's Marshal format, read: the data files of projects older than v3.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Until August 2026 (upstream 342d792) a project's data files were `Marshal` dumps of OCaml
//! values (`Oomarshal`, default flags: sharing on): `netmodel/network.xml` and
//! `netmodel/dotoptions.marshal` hold an `Xforest.t`, `states/{states-forest,ifconfig,defects,
//! texts}` (`states/ports` before v2) an `int * Row.t Forest.t`, `states/ifconfig-counters` an
//! `int * int * Int64.t`. This module reads the format into a generic [`Value`], then decodes
//! those three shapes into the documents the v3 files give, so that the rest of the port
//! loads an old project exactly as a new one (and saves it as v3, as the oracle does).
//!
//! The format is the one of OCaml's `runtime/intern.c`: a header (magic, sizes), then a
//! prefix code per value. Shared values are back-references to an earlier object; every
//! heap object (block of size > 0, string, float, custom) gets a number, in reading order,
//! when it is allocated.

use super::json::Text;
use super::{counters, fail, treeview, xforest, Result};
use std::rc::Rc;

/// An OCaml value, as far as projects use them.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Int(i64),
    /// A string (bytes, not necessarily UTF-8).
    Str(Vec<u8>),
    Float(f64),
    /// A block: its tag and fields (a block of size 0 is an atom: `Block(tag, [])`).
    Block(u8, Vec<Rc<Value>>),
    /// A custom block: its identifier (`_j` for `Int64.t`) and its value when it is an
    /// integer.
    Custom(String, i64),
}

const MAGIC_SMALL: u32 = 0x8495_A6BE;
const MAGIC_BIG: u32 = 0x8495_A6BF;
const MAGIC_COMPRESSED: u32 = 0x8495_A6BD;
/// Deeper than any project's nesting (forests are linked lists: one level per row).
const MAX_DEPTH: usize = 200_000;

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
    objects: Vec<Option<Rc<Value>>>,
}

impl Reader<'_> {
    fn bytes(&mut self, n: usize) -> Result<&[u8]> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|e| *e <= self.b.len())
            .ok_or_else(|| super::Error("truncated Marshal data".into()))?;
        let s = &self.b[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.bytes(1)?[0])
    }
    fn be(&mut self, n: usize) -> Result<u64> {
        Ok(self
            .bytes(n)?
            .iter()
            .fold(0u64, |a, x| (a << 8) | u64::from(*x)))
    }
    fn signed(&mut self, n: usize) -> Result<i64> {
        let v = self.be(n)?;
        let shift = 64 - 8 * n as u32;
        Ok(((v << shift) as i64) >> shift)
    }
    fn len(&mut self, n: usize) -> Result<usize> {
        usize::try_from(self.be(n)?).map_err(|_| super::Error("Marshal size too large".into()))
    }

    /// A new object, numbered now (before its fields, as the runtime does).
    fn record(&mut self) -> usize {
        self.objects.push(None);
        self.objects.len() - 1
    }
    fn set(&mut self, i: usize, v: Value) -> Rc<Value> {
        let v = Rc::new(v);
        self.objects[i] = Some(v.clone());
        v
    }
    fn shared(&mut self, offset: usize) -> Result<Rc<Value>> {
        let i = self
            .objects
            .len()
            .checked_sub(offset)
            .filter(|_| offset > 0)
            .ok_or_else(|| super::Error("bad shared reference in Marshal data".into()))?;
        self.objects[i]
            .clone()
            .ok_or_else(|| super::Error("cyclic value in Marshal data".into()))
    }

    fn block(&mut self, tag: u8, size: usize, depth: usize) -> Result<Rc<Value>> {
        if size == 0 {
            return Ok(Rc::new(Value::Block(tag, vec![])));
        }
        let i = self.record();
        let mut fields = Vec::with_capacity(size.min(1 << 16));
        for _ in 0..size {
            fields.push(self.value(depth + 1)?);
        }
        Ok(self.set(i, Value::Block(tag, fields)))
    }

    fn string(&mut self, n: usize) -> Result<Rc<Value>> {
        let i = self.record();
        let s = self.bytes(n)?.to_vec();
        Ok(self.set(i, Value::Str(s)))
    }

    fn double(&mut self, big_endian: bool) -> Result<Rc<Value>> {
        let i = self.record();
        let mut b = [0u8; 8];
        b.copy_from_slice(self.bytes(8)?);
        let f = if big_endian {
            f64::from_be_bytes(b)
        } else {
            f64::from_le_bytes(b)
        };
        Ok(self.set(i, Value::Float(f)))
    }

    fn custom(&mut self, code: u8) -> Result<Rc<Value>> {
        let i = self.record();
        let mut name = vec![];
        loop {
            match self.u8()? {
                0 => break,
                c => name.push(c),
            }
        }
        let name = String::from_utf8_lossy(&name).into_owned();
        let size = match code {
            // CODE_CUSTOM_LEN: the size, as 32 then 64 bits
            0x18 => {
                let _ = self.be(4)?;
                Some(self.len(8)?)
            }
            _ => None,
        };
        match (name.as_str(), size) {
            ("_j", None | Some(8)) => {
                let v = self.signed(8)?;
                Ok(self.set(i, Value::Custom(name, v)))
            }
            ("_i", None | Some(4)) => {
                let v = self.signed(4)?;
                Ok(self.set(i, Value::Custom(name, v)))
            }
            ("_n", None | Some(8)) => {
                // nativeint: 1 byte of size (4 or 8), then the value
                let n = if size.is_some() { 8 } else { 1 + 8 };
                let b = self.bytes(n)?;
                let v = b[b.len() - 8..]
                    .iter()
                    .fold(0u64, |a, x| (a << 8) | u64::from(*x));
                Ok(self.set(i, Value::Custom(name, v as i64)))
            }
            (_, Some(n)) => {
                self.bytes(n)?;
                Ok(self.set(i, Value::Custom(name, 0)))
            }
            (n, None) => fail(format!("unknown custom block {n:?} in Marshal data")),
        }
    }

    fn value(&mut self, depth: usize) -> Result<Rc<Value>> {
        if depth > MAX_DEPTH {
            return fail("Marshal data nested too deeply");
        }
        let code = self.u8()?;
        match code {
            0x80..=0xFF => self.block(code & 0x0F, usize::from((code >> 4) & 0x07), depth),
            0x40..=0x7F => Ok(Rc::new(Value::Int(i64::from(code & 0x3F)))),
            0x20..=0x3F => self.string(usize::from(code & 0x1F)),
            0x00 => Ok(Rc::new(Value::Int(self.signed(1)?))),
            0x01 => Ok(Rc::new(Value::Int(self.signed(2)?))),
            0x02 => Ok(Rc::new(Value::Int(self.signed(4)?))),
            0x03 => Ok(Rc::new(Value::Int(self.signed(8)?))),
            0x04 => {
                let o = self.len(1)?;
                self.shared(o)
            }
            0x05 => {
                let o = self.len(2)?;
                self.shared(o)
            }
            0x06 => {
                let o = self.len(4)?;
                self.shared(o)
            }
            0x14 => {
                let o = self.len(8)?;
                self.shared(o)
            }
            0x08 => {
                let h = self.be(4)?;
                self.block((h & 0xFF) as u8, (h >> 10) as usize, depth)
            }
            0x13 => {
                let h = self.be(8)?;
                let size = usize::try_from(h >> 10)
                    .map_err(|_| super::Error("Marshal block too large".into()))?;
                self.block((h & 0xFF) as u8, size, depth)
            }
            0x09 => {
                let n = self.len(1)?;
                self.string(n)
            }
            0x0A => {
                let n = self.len(4)?;
                self.string(n)
            }
            0x15 => {
                let n = self.len(8)?;
                self.string(n)
            }
            0x0B => self.double(true),
            0x0C => self.double(false),
            0x12 | 0x18 | 0x19 => self.custom(code),
            c => fail(format!(
                "unsupported Marshal code 0x{c:02x} (float arrays, code pointers)"
            )),
        }
    }
}

/// The value marshalled in `b` (one value, header included).
pub fn read(b: &[u8]) -> Result<Rc<Value>> {
    let mut r = Reader {
        b,
        pos: 0,
        objects: vec![],
    };
    match r.be(4)? as u32 {
        MAGIC_SMALL => {
            let _data_len = r.be(4)?;
            let _objects = r.be(4)?;
            let _ = r.be(8)?; // the sizes of the value on 32 and 64-bit hosts
        }
        MAGIC_BIG => {
            let _ = r.be(4)?;
            let _data_len = r.be(8)?;
            let _objects = r.be(8)?;
            let _ = r.be(8)?;
        }
        MAGIC_COMPRESSED => return fail("compressed Marshal data is not supported"),
        m => return fail(format!("not Marshal data (magic 0x{m:08x})")),
    }
    r.value(0)
}

// ---- the three shapes of a project -----------------------------------------------------------

fn shape<T>(what: &str) -> Result<T> {
    fail(format!(
        "unexpected shape of {what} in a Marshal project file"
    ))
}

fn int(v: &Value, what: &str) -> Result<i64> {
    match v {
        Value::Int(i) => Ok(*i),
        _ => shape(what),
    }
}

fn text(v: &Value, what: &str) -> Result<Text> {
    match v {
        Value::Str(s) => Ok(Text(s.clone())),
        _ => shape(what),
    }
}

/// An OCaml list: `[]` is the integer 0, `x :: l` a block of tag 0 `[x; l]`.
fn list(v: &Value, what: &str) -> Result<Vec<Rc<Value>>> {
    let mut out = vec![];
    let mut cur = v;
    loop {
        match cur {
            Value::Int(0) => return Ok(out),
            Value::Block(0, f) if f.len() == 2 => {
                out.push(f[0].clone());
                cur = &f[1];
            }
            _ => return shape(what),
        }
    }
}

/// A `Forest.t`: `Nil` (0) or `Cons of ('a * 'a t) * 'a t`, as (node, children) pairs.
fn forest(v: &Value, what: &str) -> Result<Vec<(Rc<Value>, Rc<Value>)>> {
    let mut out = vec![];
    let mut cur = v;
    loop {
        match cur {
            Value::Int(0) => return Ok(out),
            Value::Block(0, f) if f.len() == 2 => {
                match f[0].as_ref() {
                    Value::Block(0, t) if t.len() == 2 => out.push((t[0].clone(), t[1].clone())),
                    _ => return shape(what),
                }
                cur = &f[1];
            }
            _ => return shape(what),
        }
    }
}

/// An `Xforest.t` (network.xml, dotoptions.marshal).
pub fn xforest_of(v: &Value) -> Result<xforest::Forest> {
    forest(v, "an xforest")?
        .into_iter()
        .map(|(node, children)| {
            let Value::Block(0, n) = node.as_ref() else {
                return shape("an xforest node");
            };
            let [tag, attrs] = n.as_slice() else {
                return shape("an xforest node");
            };
            let attrs = list(attrs, "attributes")?
                .iter()
                .map(|a| match a.as_ref() {
                    Value::Block(0, kv) if kv.len() == 2 => {
                        Ok((text(&kv[0], "an attribute")?, text(&kv[1], "an attribute")?))
                    }
                    _ => shape("an attribute"),
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(xforest::Tree {
                tag: text(tag, "a tag")?,
                attrs,
                children: xforest_of(&children)?,
            })
        })
        .collect()
}

fn rows_of(v: &Value) -> Result<Vec<treeview::Row>> {
    forest(v, "a treeview")?
        .into_iter()
        .map(|(row, children)| {
            let fields = list(&row, "a row")?
                .iter()
                .map(|f| {
                    let Value::Block(0, kv) = f.as_ref() else {
                        return shape("a field");
                    };
                    let [k, item] = kv.as_slice() else {
                        return shape("a field");
                    };
                    let item = match item.as_ref() {
                        Value::Block(0, x) if x.len() == 1 => {
                            treeview::Item::String(text(&x[0], "a string item")?)
                        }
                        Value::Block(1, x) if x.len() == 1 => {
                            treeview::Item::CheckBox(int(&x[0], "a checkbox")? != 0)
                        }
                        Value::Block(2, x) if x.len() == 1 => {
                            treeview::Item::Icon(text(&x[0], "an icon item")?)
                        }
                        _ => return shape("an item"),
                    };
                    Ok((text(k, "a field name")?, item))
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(treeview::Row {
                fields,
                children: rows_of(&children)?,
            })
        })
        .collect()
}

/// A treeview file: `(next_identifier, forest of rows)`.
pub fn treeview_of(v: &Value) -> Result<treeview::Document> {
    match v {
        Value::Block(0, f) if f.len() == 2 => Ok(treeview::Document {
            next_identifier: int(&f[0], "the next identifier")?,
            rows: rows_of(&f[1])?,
        }),
        _ => shape("a treeview"),
    }
}

/// `states/ifconfig-counters`: `(obsolete MAC, next IPv4, next IPv6 as Int64)`.
pub fn counters_of(v: &Value) -> Result<counters::Counters> {
    match v {
        Value::Block(0, f) if f.len() == 3 => Ok(counters::Counters {
            obsolete_mac_address_as_int: int(&f[0], "a counter")?,
            next_ipv4_address_as_int: int(&f[1], "a counter")?,
            next_ipv6_address_as_int: match f[2].as_ref() {
                Value::Custom(_, i) => *i,
                Value::Int(i) => *i,
                _ => return shape("the IPv6 counter"),
            },
        }),
        _ => shape("the ifconfig counters"),
    }
}

// ---- the attributes of v0–v2 networks that are themselves Marshal strings ------------------

fn boolean(v: &Value) -> Option<bool> {
    match v {
        Value::Int(0) => Some(false),
        Value::Int(1) => Some(true),
        _ => None,
    }
}

fn bytes(v: &Value) -> Option<Vec<u8>> {
    match v {
        Value::Str(s) => Some(s.clone()),
        _ => None,
    }
}

fn pair(v: &Value) -> Option<(bool, Vec<u8>)> {
    match v {
        Value::Block(0, f) if f.len() == 2 => Some((boolean(&f[0])?, bytes(&f[1])?)),
        _ => None,
    }
}

/// `rc_config` (machines, switches), `rc_config_unix` (routers): `(active, script)`.
pub fn rc_attribute(b: &[u8]) -> Option<(bool, Vec<u8>)> {
    pair(&*read(b).ok()?)
}

/// `quagga_selected_srvs`, `show_quagga_terminal` (routers): a list of daemon acronyms.
pub fn acronyms_attribute(b: &[u8]) -> Option<Vec<Vec<u8>>> {
    let v = read(b).ok()?;
    list(&v, "acronyms")
        .ok()?
        .iter()
        .map(|a| bytes(a))
        .collect()
}

/// One daemon of `rc_config_quagga`: its acronym, whether it is active, its configuration.
pub type QuaggaRc = (Vec<u8>, bool, Vec<u8>);

/// `rc_config_quagga` (routers): `(acronym, (active, configuration))` for each daemon.
pub fn quagga_rc_attribute(b: &[u8]) -> Option<Vec<QuaggaRc>> {
    let v = read(b).ok()?;
    list(&v, "quagga configurations")
        .ok()?
        .iter()
        .map(|e| match e.as_ref() {
            Value::Block(0, f) if f.len() == 2 => {
                let (active, conf) = pair(&f[1])?;
                Some((bytes(&f[0])?, active, conf))
            }
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(body: &[u8]) -> Vec<u8> {
        let mut v = MAGIC_SMALL.to_be_bytes().to_vec();
        v.extend((body.len() as u32).to_be_bytes());
        v.extend([0u8; 12]);
        v.extend(body);
        v
    }

    #[test]
    fn ints_strings_blocks_and_sharing() {
        // ("ab", "ab" shared, 300, -1) : a block of tag 0 and size 4
        let body = [
            0x80 | (4 << 4),
            0x22,
            b'a',
            b'b',
            0x04,
            0x01, // shared: the previous object
            0x01,
            0x01,
            0x2C, // INT16 300
            0x00,
            0xFF, // INT8 -1
        ];
        let v = read(&header(&body)).unwrap();
        let Value::Block(0, f) = v.as_ref() else {
            panic!("{v:?}")
        };
        assert_eq!(*f[0], Value::Str(b"ab".to_vec()));
        assert_eq!(*f[1], Value::Str(b"ab".to_vec()));
        assert_eq!(*f[2], Value::Int(300));
        assert_eq!(*f[3], Value::Int(-1));
    }

    #[test]
    fn an_xforest_and_counters() {
        // Cons ((("network", [("name","x")]), Nil), Nil)
        let body = [
            0x80 | (2 << 4), // Cons
            0x80 | (2 << 4), // (node, children)
            0x80 | (2 << 4), // node = (tag, attrs)
            0x27,
            b'n',
            b'e',
            b't',
            b'w',
            b'o',
            b'r',
            b'k',
            0x80 | (2 << 4), // attrs = (name, x) :: []
            0x80 | (2 << 4),
            0x24,
            b'n',
            b'a',
            b'm',
            b'e',
            0x21,
            b'x',
            0x40, // []
            0x40, // children: Nil
            0x40, // rest: Nil
        ];
        let f = xforest_of(&read(&header(&body)).unwrap()).unwrap();
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].tag, "network");
        assert_eq!(f[0].attr("name").map(|t| t.to_string()), Some("x".into()));
        // (0, 7, Int64 9)
        let mut body = vec![0x80 | (3 << 4), 0x40, 0x47, 0x19];
        body.extend(b"_j\0");
        body.extend(9i64.to_be_bytes());
        let c = counters_of(&read(&header(&body)).unwrap()).unwrap();
        assert_eq!(
            (c.next_ipv4_address_as_int, c.next_ipv6_address_as_int),
            (7, 9)
        );
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(read(b"").is_err());
        assert!(read(b"\x84\x95\xa6\xbe").is_err());
        assert!(read(&header(&[0x80 | (2 << 4), 0x40])).is_err());
        assert!(read(&header(&[0x04, 0x01])).is_err());
        assert!(read(b"{\"format\":\"x\"}").is_err());
    }
}
