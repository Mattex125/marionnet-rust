// What the oracle's messages and files inherit from the OCaml runtime, reproduced byte for byte.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The oracle is written in OCaml, and a good part of what it publishes comes straight from
//! the OCaml standard library: `Printf "%S"` quoting, `Printexc.to_string`, `string_of_float`,
//! the lenient `int_of_string`, the `Scanf` readers its validators are built on. The control
//! channel must answer with the same bytes (Phase 3 decision 1), hence this module.
//!
//! **Byte strings.** OCaml strings are byte strings; a project may carry a label that is not
//! UTF-8. The model is written with Rust `String`s: an invalid byte `b` is carried as the
//! private-use character U+10FF00+b, and turned back into the raw byte on every way out (JSON
//! replies, project files). See [`string_of_bytes`] and [`bytes_of_str`].

use std::fmt;

const RAW_BASE: u32 = 0x10FF00;

/// Bytes → model string: valid UTF-8 sequences are kept, every other byte is carried as a
/// private-use character.
pub fn string_of_bytes(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len());
    let mut rest = b;
    loop {
        match std::str::from_utf8(rest) {
            Ok(s) => {
                out.push_str(s);
                return out;
            }
            Err(e) => {
                let (good, bad) = rest.split_at(e.valid_up_to());
                out.push_str(std::str::from_utf8(good).unwrap_or_default());
                let n = e.error_len().unwrap_or(bad.len()).max(1);
                for &x in &bad[..n] {
                    out.push(char::from_u32(RAW_BASE + x as u32).unwrap_or('\u{FFFD}'));
                }
                rest = &bad[n..];
            }
        }
    }
}

/// Model string → bytes (the inverse of [`string_of_bytes`]).
pub fn bytes_of_str(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        let u = c as u32;
        if (RAW_BASE..RAW_BASE + 256).contains(&u) {
            out.push((u - RAW_BASE) as u8);
        } else {
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    }
    out
}

/// Does this model string hold only valid UTF-8 (no carried raw byte)?
pub fn is_valid_utf8(s: &str) -> bool {
    !s.chars()
        .any(|c| (RAW_BASE..RAW_BASE + 256).contains(&(c as u32)))
}

/// OCaml's `String.escaped`, as used by `%S`: printable ASCII kept, `"` and `\` escaped, the
/// usual control escapes, every other byte as `\ddd` (decimal).
pub fn escaped(s: &str) -> String {
    let mut out = String::new();
    for b in bytes_of_str(s) {
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\t' => out.push_str("\\t"),
            b'\r' => out.push_str("\\r"),
            8 => out.push_str("\\b"),
            32..=126 => out.push(b as char),
            _ => out.push_str(&format!("\\{b:03}")),
        }
    }
    out
}

/// `Printf "%S"`.
pub fn q(s: &str) -> String {
    format!("\"{}\"", escaped(s))
}

/// An OCaml exception, as far as the oracle's messages show them.
#[derive(Debug, Clone, PartialEq)]
pub enum Exn {
    Failure(String),
    InvalidArgument(String),
    NotFound,
    /// `Assert_failure("file", line, col)`.
    AssertFailure(&'static str, u32, u32),
}

impl fmt::Display for Exn {
    /// `Printexc.to_string`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Exn::Failure(s) => write!(f, "Failure({})", q(s)),
            Exn::InvalidArgument(s) => write!(f, "Invalid_argument({})", q(s)),
            Exn::NotFound => write!(f, "Not_found"),
            Exn::AssertFailure(file, l, c) => write!(f, "Assert_failure({}, {l}, {c})", q(file)),
        }
    }
}

pub fn failwith<T>(s: impl Into<String>) -> Result<T, Exn> {
    Err(Exn::Failure(s.into()))
}

/// `int_of_string`: optional sign, `0x`/`0o`/`0b`/`0u` prefixes, `_` separators.
pub fn int_of_string(s: &str) -> Result<i64, Exn> {
    parse_int(s).ok_or_else(|| Exn::Failure("int_of_string".into()))
}

pub fn int_of_string_opt(s: &str) -> Option<i64> {
    parse_int(s)
}

fn parse_int(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut neg = false;
    if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
        neg = b[i] == b'-';
        i += 1;
    }
    let mut radix = 10;
    if i + 1 < b.len() && b[i] == b'0' {
        match b[i + 1] {
            b'x' | b'X' => radix = 16,
            b'o' | b'O' => radix = 8,
            b'b' | b'B' => radix = 2,
            b'u' | b'U' => radix = 10,
            _ => {}
        }
        if radix != 10 || matches!(b[i + 1], b'u' | b'U') {
            i += 2;
        }
    }
    let digits = &s[i..];
    if digits.is_empty() || digits.starts_with('_') {
        return None;
    }
    let mut acc: i128 = 0;
    let mut any = false;
    for c in digits.chars() {
        if c == '_' {
            continue;
        }
        let d = c.to_digit(radix)? as i128;
        acc = acc * radix as i128 + d;
        if acc > (1i128 << 63) {
            return None;
        }
        any = true;
    }
    if !any {
        return None;
    }
    // OCaml ints are 63-bit.
    let max = (1i128 << 62) - 1;
    let v = if neg { -acc } else { acc };
    if radix == 10 && (v > max || v < -(max + 1)) {
        return None;
    }
    Some(v as i64)
}

/// `bool_of_string`.
pub fn bool_of_string(s: &str) -> Result<bool, Exn> {
    match s {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(Exn::InvalidArgument("bool_of_string".into())),
    }
}

pub fn string_of_bool(b: bool) -> String {
    if b { "true" } else { "false" }.into()
}

/// `float_of_string` (decimal forms, `_` separators, nan/inf).
pub fn float_of_string(s: &str) -> Result<f64, Exn> {
    float_of_string_opt(s).ok_or_else(|| Exn::Failure("float_of_string".into()))
}

pub fn float_of_string_opt(s: &str) -> Option<f64> {
    let t: String = s.chars().filter(|&c| c != '_').collect();
    if t.is_empty() || t.trim() != t {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    match lower.trim_start_matches(['-', '+']) {
        "nan" => return Some(f64::NAN),
        "inf" | "infinity" => {
            return Some(if lower.starts_with('-') {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            })
        }
        _ => {}
    }
    if !t
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '-' | '+'))
    {
        return None;
    }
    t.parse::<f64>().ok()
}

/// `string_of_float`: `%.12g`, plus a trailing `.` when the result looks like an integer.
pub fn string_of_float(x: f64) -> String {
    let s = format_g(x, 12);
    if s.chars().all(|c| c.is_ascii_digit() || c == '-') {
        format!("{s}.")
    } else {
        s
    }
}

/// C's `%.<prec>g`.
pub fn format_g(x: f64, prec: usize) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    let p = prec.max(1);
    let sci = format!("{:.*e}", p - 1, x);
    let (mant, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if exp < -4 || exp >= p as i32 {
        let mant = strip_zeros(mant);
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{mant}e{sign}{:02}", exp.abs())
    } else {
        let decimals = (p as i32 - 1 - exp).max(0) as usize;
        strip_zeros(&format!("{:.*}", decimals, x))
    }
}

fn strip_zeros(s: &str) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s.to_string()
    }
}

/// A tiny `Scanf` over a string: the conversions the oracle's validators use.
pub struct Scan<'a> {
    s: &'a [u8],
    pub pos: usize,
}

impl<'a> Scan<'a> {
    pub fn new(s: &'a str) -> Self {
        Scan {
            s: s.as_bytes(),
            pos: 0,
        }
    }
    pub fn at_end(&self) -> bool {
        self.pos >= self.s.len()
    }
    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }
    /// A literal character.
    pub fn lit(&mut self, c: u8) -> Option<()> {
        if self.peek() == Some(c) {
            self.pos += 1;
            Some(())
        } else {
            None
        }
    }
    /// `%i`: optionally signed integer, with base prefixes.
    pub fn int_i(&mut self) -> Option<i64> {
        let start = self.pos;
        let mut neg = false;
        if let Some(c @ (b'-' | b'+')) = self.peek() {
            neg = c == b'-';
            self.pos += 1;
        }
        let mut radix = 10;
        if self.peek() == Some(b'0') {
            if let Some(n) = self.s.get(self.pos + 1) {
                radix = match n {
                    b'x' | b'X' => 16,
                    b'o' | b'O' => 8,
                    b'b' | b'B' => 2,
                    _ => 10,
                };
                if radix != 10 {
                    self.pos += 2;
                }
            }
        }
        let v = self.digits(radix, usize::MAX);
        match v {
            Some(v) => Some(if neg { -v } else { v }),
            None => {
                self.pos = start;
                None
            }
        }
    }
    /// `%<width>x`: unsigned hexadecimal, at most `width` digits.
    pub fn hex(&mut self, width: usize) -> Option<i64> {
        self.digits(16, width)
    }
    fn digits(&mut self, radix: u32, width: usize) -> Option<i64> {
        let mut acc: i64 = 0;
        let mut n = 0;
        while n < width {
            match self.peek() {
                Some(c) if (c as char).is_digit(radix) => {
                    acc = acc
                        .saturating_mul(radix as i64)
                        .saturating_add((c as char).to_digit(radix).unwrap_or(0) as i64);
                    self.pos += 1;
                    n += 1;
                }
                Some(b'_') if n > 0 => {
                    self.pos += 1;
                }
                _ => break,
            }
        }
        if n == 0 {
            None
        } else {
            Some(acc)
        }
    }
    /// `%s`: up to the next whitespace (or the end).
    pub fn word(&mut self) -> &'a str {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if matches!(c, b' ' | b'\t' | b'\n' | b'\r') {
                break;
            }
            self.pos += 1;
        }
        std::str::from_utf8(&self.s[start..self.pos]).unwrap_or("")
    }
    /// `%s@c`: up to `c` (excluded) or whitespace; the bounding character is consumed when
    /// it is `c`.
    pub fn word_until(&mut self, c: u8) -> Option<&'a str> {
        let start = self.pos;
        while let Some(x) = self.peek() {
            if x == c || matches!(x, b' ' | b'\t' | b'\n' | b'\r') {
                break;
            }
            self.pos += 1;
        }
        let w = std::str::from_utf8(&self.s[start..self.pos]).unwrap_or("");
        if self.peek() == Some(c) {
            self.pos += 1;
            Some(w)
        } else {
            None
        }
    }
    /// `%f`: a float prefix.
    pub fn float(&mut self) -> Option<f64> {
        let start = self.pos;
        if let Some(b'-' | b'+') = self.peek() {
            self.pos += 1;
        }
        let d0 = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_digit() || c == b'_') {
            self.pos += 1;
        }
        if self.pos == d0 {
            self.pos = start;
            return None;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while matches!(self.peek(), Some(c) if c.is_ascii_digit() || c == b'_') {
                self.pos += 1;
            }
        }
        if let Some(b'e' | b'E') = self.peek() {
            let save = self.pos;
            self.pos += 1;
            if let Some(b'-' | b'+') = self.peek() {
                self.pos += 1;
            }
            let e0 = self.pos;
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.pos += 1;
            }
            if self.pos == e0 {
                self.pos = save;
            }
        }
        let t: String = std::str::from_utf8(&self.s[start..self.pos])
            .unwrap_or("")
            .chars()
            .filter(|&c| c != '_')
            .collect();
        t.parse().ok()
    }
}

/// `StringExtra.strip`: blanks removed at both ends.
pub fn strip(s: &str) -> String {
    s.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
        .to_string()
}

/// `StrExtra.Class.identifierp` (without dashes: `^[a-zA-Z][a-zA-Z0-9_]*$`; with dashes the
/// tail may also hold `-`).
pub fn identifierp(s: &str, allow_dash: bool) -> bool {
    let mut cs = s.chars();
    match cs.next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    cs.all(|c| c.is_ascii_alphanumeric() || c == '_' || (allow_dash && c == '-'))
}

/// Seconds since the epoch.
pub fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// A small PRNG (xorshift), seeded from the clock and the pid: `Random.int` of the oracle.
pub struct Rng(u64);

impl Rng {
    pub fn new() -> Self {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
        let mut seed = t ^ ((std::process::id() as u64) << 32) | 1;
        if let Ok(b) = std::fs::read("/proc/sys/kernel/random/uuid") {
            for x in b {
                seed = seed.rotate_left(5) ^ x as u64;
            }
        }
        Rng(seed | 1)
    }
    pub fn int(&mut self, bound: u64) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x % bound.max(1)
    }
}

impl Default for Rng {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_print_like_ocaml() {
        assert_eq!(string_of_float(10.0), "10.");
        assert_eq!(string_of_float(0.5), "0.5");
        assert_eq!(string_of_float(1.6), "1.6");
        assert_eq!(string_of_float(0.0), "0.");
        assert_eq!(string_of_float(12.5), "12.5");
        assert_eq!(string_of_float(1e20), "1e+20");
        assert_eq!(string_of_float(0.0001), "0.0001");
        assert_eq!(string_of_float(1.0 / 3.0), "0.333333333333");
    }

    #[test]
    fn ints_parse_like_ocaml() {
        assert_eq!(int_of_string("42").unwrap(), 42);
        assert_eq!(int_of_string("-0x10").unwrap(), -16);
        assert_eq!(int_of_string("1_000").unwrap(), 1000);
        assert!(int_of_string("abc").is_err());
        assert!(int_of_string("").is_err());
        assert!(int_of_string(" 1").is_err());
    }

    #[test]
    fn quoting_and_exceptions() {
        assert_eq!(q("a\"b"), "\"a\\\"b\"");
        assert_eq!(q("è"), "\"\\195\\168\"");
        assert_eq!(
            Exn::Failure("int_of_string".into()).to_string(),
            "Failure(\"int_of_string\")"
        );
    }

    #[test]
    fn raw_bytes_round_trip() {
        let b = vec![0xff, 0xfe, b'A', 0xc3, 0xa9];
        let s = string_of_bytes(&b);
        assert_eq!(bytes_of_str(&s), b);
        assert!(!is_valid_utf8(&s));
        assert!(is_valid_utf8("é"));
    }
}
