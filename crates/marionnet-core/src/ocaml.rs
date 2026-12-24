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
    // (the first byte of all that is carried: most texts have none)
    if !s.as_bytes().contains(&0xF4) {
        return s.as_bytes().to_vec();
    }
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

/// An OCaml exception, as far as the oracle's messages show them; it displays as
/// `Printexc.to_string` does.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Exn {
    #[error("Failure({})", q(.0))]
    Failure(String),
    #[error("Invalid_argument({})", q(.0))]
    InvalidArgument(String),
    #[error("Not_found")]
    NotFound,
    /// `Assert_failure("file", line, col)`.
    #[error("Assert_failure({}, {}, {})", q(.0), .1, .2)]
    AssertFailure(&'static str, u32, u32),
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
    let (negative, size) = signed(s);
    // written with a prefix, a number may take the 63 bits of an integer, the sign's included
    let (radix, digits, max) = match size.get(..2) {
        Some("0x" | "0X") => (16, &size[2..], u64::MAX >> 1),
        Some("0o" | "0O") => (8, &size[2..], u64::MAX >> 1),
        Some("0b" | "0B") => (2, &size[2..], u64::MAX >> 1),
        Some("0u" | "0U") => (10, &size[2..], u64::MAX >> 1),
        _ => (10, size, (1 << 62) - u64::from(!negative)),
    };
    let mut n: Option<u64> = None;
    for c in digits.chars() {
        n = match (c, n) {
            ('_', Some(_)) => n,
            _ => {
                let more = n.unwrap_or(0).checked_mul(radix.into())?;
                Some(more.checked_add(c.to_digit(radix)?.into())?)
            }
        };
    }
    let n = n.filter(|n| *n <= max)?;
    let n = if negative { n.wrapping_neg() } else { n };
    Some((n << 1) as i64 >> 1)
}

/// A sign that is there or not, and what follows.
fn signed(s: &str) -> (bool, &str) {
    match s.strip_prefix('-') {
        Some(size) => (true, size),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    }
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

/// `float_of_string`: that of C, after its blanks, without the `_`.
pub fn float_of_string(s: &str) -> Result<f64, Exn> {
    float_of_string_opt(s).ok_or_else(|| Exn::Failure("float_of_string".into()))
}

pub fn float_of_string_opt(s: &str) -> Option<f64> {
    let text = s.replace('_', "").to_ascii_lowercase();
    let (negative, size) = signed(text.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']));
    let value = match size.strip_prefix("0x") {
        Some(hex) => hex_float(hex)?,
        None if size.starts_with(['-', '+']) => return None,
        None => size.parse().ok()?,
    };
    Some(if negative { -value } else { value })
}

/// What follows `0x` in a float: `1.8p3` is 1.5 times 2^3.
fn hex_float(text: &str) -> Option<f64> {
    let (digits, exponent) = text.split_once('p').unwrap_or((text, "0"));
    let mut exponent = i64::from(exponent.parse::<i32>().ok()?);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let mut n: u64 = 0;
    for (i, c) in whole.chars().chain(fraction.chars()).enumerate() {
        let (digit, in_fraction) = (c.to_digit(16)?, i >= whole.len());
        if n < 1 << 56 {
            n = n << 4 | u64::from(digit);
            exponent -= if in_fraction { 4 } else { 0 };
        } else {
            // more than a float holds: all that counts is whether something follows
            n |= u64::from(digit != 0);
            exponent += if in_fraction { 0 } else { 4 };
        }
    }
    let (mut value, mut left) = (n as f64, exponent.clamp(-2200, 2200) as i32);
    while left != 0 {
        let step = left.clamp(-1000, 1000);
        value *= 2f64.powi(step);
        left -= step;
    }
    Some(value)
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
    /// `%i`: optionally signed integer, with base prefixes (`0O` and `0B` are none here).
    pub fn int_i(&mut self) -> Option<i64> {
        let start = self.pos;
        self.pos += usize::from(matches!(self.peek(), Some(b'-' | b'+')));
        let radix = match self.s.get(self.pos..self.pos + 2) {
            Some(b"0x" | b"0X") => 16,
            Some(b"0o") => 8,
            Some(b"0b") => 2,
            _ => 10,
        };
        if radix != 10 {
            self.pos += 2;
        }
        let read = self.digits(radix, usize::MAX);
        let text = std::str::from_utf8(&self.s[start..self.pos]).unwrap_or("");
        let value = read.and_then(|_| int_of_string_opt(text));
        if value.is_none() {
            self.pos = start;
        }
        value
    }
    /// `%<width>x`: unsigned hexadecimal, at most `width` characters.
    pub fn hex(&mut self, width: usize) -> Option<i64> {
        self.digits(16, width)
    }
    /// A digit, then digits and `_`: these count for the width too.
    fn digits(&mut self, radix: u32, width: usize) -> Option<i64> {
        let first = self.pos;
        let mut acc: i64 = 0;
        while self.pos - first < width {
            match self.peek().map(char::from) {
                Some('_') if self.pos > first => {}
                Some(c) => match c.to_digit(radix) {
                    Some(d) => acc = acc.saturating_mul(radix.into()).saturating_add(d.into()),
                    None => break,
                },
                None => break,
            }
            self.pos += 1;
        }
        (self.pos > first).then_some(acc)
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
    /// `%s@c`: up to `c`, which is consumed; blanks do not end it, as they do a plain `%s`.
    pub fn word_until(&mut self, c: u8) -> Option<&'a str> {
        let rest = &self.s[self.pos..];
        let n = rest.iter().position(|x| *x == c)?;
        self.pos += n + 1;
        Some(std::str::from_utf8(&rest[..n]).unwrap_or(""))
    }
    /// `%f`: a float prefix. The digits before the point may be missing, those after an `e` not.
    pub fn float(&mut self) -> Option<f64> {
        let start = self.pos;
        let sign = |c: Option<u8>| matches!(c, Some(b'-' | b'+'));
        self.pos += usize::from(sign(self.peek()));
        // (`_` may come first here: the reader of the integer part asks for no digit)
        while matches!(self.peek(), Some(b'0'..=b'9' | b'_')) {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let _ = self.digits(10, usize::MAX);
        }
        if let Some(b'e' | b'E') = self.peek() {
            self.pos += 1;
            self.pos += usize::from(sign(self.peek()));
            self.digits(10, usize::MAX)?;
        }
        let read = std::str::from_utf8(&self.s[start..self.pos]).unwrap_or("");
        read.replace('_', "").parse().ok()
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
        assert!(int_of_string("4611686018427387904").is_err());
        assert_eq!(int_of_string("-4611686018427387904").unwrap(), -(1 << 62));
        assert_eq!(int_of_string("0u4611686018427387904").unwrap(), -(1 << 62));
        assert_eq!(int_of_string("0x7fffffffffffffff").unwrap(), -1);
        assert!(int_of_string("0xffffffffffffffff").is_err());
    }

    #[test]
    fn floats_parse_like_ocaml() {
        for (text, value) in [
            ("-1_0.5", -10.5),
            (" 5", 5.0),
            ("0x10", 16.0),
            ("-0X1.8p3", -12.0),
            ("0x.1P-1", 0.03125),
            ("0x1p-1074", 5e-324),
            ("0x1.00000000000008001", 1.0 + f64::EPSILON),
            ("1e309", f64::INFINITY),
        ] {
            assert_eq!(float_of_string(text).unwrap(), value, "{text}");
        }
        for text in ["", "_", ".", "5 ", "1e", "+-5", "0x", "0x.", "0x1p", "0xg"] {
            assert!(float_of_string(text).is_err(), "{text}");
        }
    }

    #[test]
    fn floats_scan_like_ocaml() {
        let read = |s: &str| Scan::new(s).float();
        for (text, value) in [
            ("12.5", 12.5),
            (".5", 0.5),
            ("5.", 5.0),
            ("-1_0.2_5e1", -102.5),
            ("7 per cent", 7.0),
            ("0x10", 0.0),
            ("1._5", 1.0),
        ] {
            assert_eq!(read(text), Some(value), "{text}");
        }
        for text in ["", ".", "+", "x", "e5", "1e", "1e+", "nan", " 5"] {
            assert_eq!(read(text), None, "{text}");
        }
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
