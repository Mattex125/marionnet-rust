// The few Python semantics Kathará's parsers rest on, reproduced exactly: Kathará reads its
// files with Python regular expressions and builtins, whose Unicode rules are not Rust's.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// Measured against CPython 3.12/3.13 (Unicode 15.x); the general categories come from the
// `unicode-general-category` crate, whose newer Unicode version only differs on characters
// assigned since (the K1 fuzzing alphabet leaves them out).

use unicode_general_category::{get_general_category, GeneralCategory as G};

/// `str.isspace()` (and the `\s` of a str pattern): the characters of bidirectional class
/// WS, B or S, or of category Zs.
pub fn is_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n'
            | '\x0b'
            | '\x0c'
            | '\r'
            | '\x1c'..='\x1f'
            | ' '
            | '\u{85}'
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
    )
}

/// `str.strip()`.
pub fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// `str.lstrip(chars)` with one character.
pub fn lstrip_char(s: &str, c: char) -> &str {
    s.trim_start_matches(c)
}

fn category(c: char) -> G {
    get_general_category(c)
}

/// `str.isdecimal()` of one character, and the `\d` of a str pattern: category Nd.
pub fn is_decimal(c: char) -> bool {
    category(c) == G::DecimalNumber
}

/// `str.isnumeric()` of one character: categories Nd, Nl, No. (CPython also counts the
/// letters that carry a numeric value, such as CJK numerals; they are left out here and
/// out of the fuzzing alphabet.)
pub fn is_numeric(c: char) -> bool {
    matches!(
        category(c),
        G::DecimalNumber | G::LetterNumber | G::OtherNumber
    )
}

/// `str.isalnum()` of one character: a letter (Lu, Ll, Lt, Lm, Lo) or a number.
pub fn is_alnum(c: char) -> bool {
    matches!(
        category(c),
        G::UppercaseLetter
            | G::LowercaseLetter
            | G::TitlecaseLetter
            | G::ModifierLetter
            | G::OtherLetter
    ) || is_numeric(c)
}

/// The `\w` of a str pattern: alphanumeric (as `isalnum`) or the underscore. Unlike Rust's
/// `\w`, no combining mark and no other connector punctuation.
pub fn is_word(c: char) -> bool {
    c == '_' || is_alnum(c)
}

/// The value of a decimal digit of any script. Unicode encodes every decimal digit in runs
/// of ten consecutive code points, 0 to 9, so the value is the offset in its run.
pub fn decimal_value(c: char) -> Option<u32> {
    if !is_decimal(c) {
        return None;
    }
    let mut start = c as u32;
    while start > 0 {
        match char::from_u32(start - 1) {
            Some(p) if is_decimal(p) => start -= 1,
            _ => break,
        }
    }
    Some((c as u32 - start) % 10)
}

/// A non-negative integer of any size, as the decimal digits of its value (no leading
/// zero; "0" for zero): Python's ints have no bound, and Kathará compares them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Nat(String);

impl Nat {
    pub fn from_u64(n: u64) -> Nat {
        Nat(n.to_string())
    }
    pub fn as_u64(&self) -> Option<u64> {
        self.0.parse().ok()
    }
}

impl std::fmt::Display for Nat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Ord for Nat {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.0.len().cmp(&o.0.len()).then_with(|| self.0.cmp(&o.0))
    }
}
impl PartialOrd for Nat {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}

/// `int(s)` (base 10) of a str: surrounding whitespace, an optional sign, then decimal
/// digits of any script with single underscores between them. `None` where Python raises
/// ValueError. The sign is returned apart.
pub fn int(s: &str) -> Option<(bool, Nat)> {
    let s = strip(s);
    let (neg, body) = match s.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    if body.is_empty() || body.starts_with('_') || body.ends_with('_') || body.contains("__") {
        return None;
    }
    let mut digits = String::new();
    for c in body.chars() {
        if c == '_' {
            continue;
        }
        digits.push(char::from_digit(decimal_value(c)?, 10).unwrap());
    }
    let trimmed = digits.trim_start_matches('0');
    let n = Nat(if trimmed.is_empty() {
        "0".into()
    } else {
        trimmed.into()
    });
    Some((neg && n.0 != "0", n))
}

/// `int(s)` where the value must be a non-negative integer.
pub fn nat(s: &str) -> Option<Nat> {
    match int(s)? {
        (false, n) => Some(n),
        _ => None,
    }
}

/// The message of `int(s)`'s ValueError.
pub fn int_error(s: &str) -> String {
    format!("invalid literal for int() with base 10: {}", repr(s))
}

/// `repr(s)` of a str: Python's choice of quotes and escapes.
pub fn repr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if is_printable(c) => out.push(c),
            c if (c as u32) < 0x100 => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) < 0x10000 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push(q);
    out
}

/// `str.isprintable()` of one character: not of category Cc, Cf, Cs, Co, Cn, Zl, Zp, Zs,
/// except the space.
fn is_printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    !matches!(
        category(c),
        G::Control
            | G::Format
            | G::Surrogate
            | G::PrivateUse
            | G::Unassigned
            | G::LineSeparator
            | G::ParagraphSeparator
            | G::SpaceSeparator
    )
}

/// `str.lower()`.
pub fn lower(s: &str) -> String {
    s.to_lowercase()
}

/// The lines of a file as Python's `mmap.readline()` gives them: split after each `\n`,
/// which each line keeps; the last one may lack it.
pub fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    let mut out = vec![];
    let mut start = 0;
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'\n' {
            out.push(&bytes[start..=i]);
            start = i + 1;
        }
    }
    if start < bytes.len() {
        out.push(&bytes[start..]);
    }
    out
}

/// `bytes.decode('utf-8')`, with the message of its UnicodeDecodeError.
pub fn decode(b: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(b).map_err(|e| {
        let at = e.valid_up_to();
        let first = b[at];
        match e.error_len() {
            None => {
                let end = b.len() - 1;
                if end > at {
                    format!(
                        "'utf-8' codec can't decode bytes in position {at}-{end}: unexpected end of data"
                    )
                } else {
                    format!(
                        "'utf-8' codec can't decode byte 0x{first:02x} in position {at}: unexpected end of data"
                    )
                }
            }
            Some(_) => {
                let why = if (0x80..=0xc1).contains(&first) || first >= 0xf5 {
                    "invalid start byte"
                } else {
                    "invalid continuation byte"
                };
                format!("'utf-8' codec can't decode byte 0x{first:02x} in position {at}: {why}")
            }
        }
    })
}

/// `strtobool` of Kathará (trdparty/strtobool).
pub fn strtobool(v: &str) -> Result<bool, String> {
    let v = lower(v);
    match v.as_str() {
        "y" | "yes" | "t" | "true" | "on" | "1" => Ok(true),
        "n" | "no" | "f" | "false" | "off" | "0" => Ok(false),
        _ => Err(format!("Invalid truth value `{v}`.")),
    }
}

/// `os.path.normpath`.
pub fn normpath(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    // POSIX: exactly two leading slashes are kept, three or more become one
    let initial = if p.starts_with('/') {
        if p.starts_with("//") && !p.starts_with("///") {
            2
        } else {
            1
        }
    } else {
        0
    };
    let mut parts: Vec<&str> = vec![];
    for comp in p.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp != ".." || (initial == 0 && parts.is_empty()) || parts.last() == Some(&"..") {
            parts.push(comp);
        } else if !parts.is_empty() {
            parts.pop();
        }
    }
    let body = parts.join("/");
    let out = format!("{}{}", "/".repeat(initial), body);
    if out.is_empty() {
        ".".into()
    } else {
        out
    }
}

/// `os.path.abspath(p)` relative to the directory `cwd`.
pub fn abspath(p: &str, cwd: &str) -> String {
    if p.starts_with('/') {
        normpath(p)
    } else {
        normpath(&format!("{cwd}/{p}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ints_as_python_reads_them() {
        let v = |s: &str| int(s).map(|(n, x)| format!("{}{x}", if n { "-" } else { "" }));
        assert_eq!(v("007"), Some("7".into()));
        assert_eq!(v("1_0"), Some("10".into()));
        assert_eq!(v("\u{663}"), Some("3".into())); // ARABIC-INDIC DIGIT THREE
        assert_eq!(v("1\u{663}"), Some("13".into()));
        assert_eq!(v(" +5 "), Some("5".into()));
        assert_eq!(v("-0"), Some("0".into()));
        assert_eq!(v("-12"), Some("-12".into()));
        for bad in [
            "", "_1", "1_", "1__0", "--5", "\u{bd}", "\u{b2}", "a", "0x10", "1.0",
        ] {
            assert_eq!(v(bad), None, "{bad:?}");
        }
        assert!(
            Nat::from_u64(30) < Nat::from_u64(3000)
                && int("99999999999999999999999").unwrap().1 > Nat::from_u64(u64::MAX)
        );
    }

    #[test]
    fn words_and_spaces_as_python_sees_them() {
        for c in [
            'a', 'Z', '_', '9', 'é', 'ß', 'Ω', '\u{663}', '\u{b2}', '\u{bd}', '中',
        ] {
            assert!(is_word(c), "{c:?}");
        }
        // a combining mark and connector punctuation are \w for Rust, not for Python
        for c in ['\u{301}', '\u{203f}', '-', '.', ' ', '\u{200d}'] {
            assert!(!is_word(c), "{c:?}");
        }
        assert_eq!(strip("\x1c\u{a0} a \u{3000}\r\n"), "a");
        assert!(
            !"\x1c".trim().is_empty(),
            "Rust's trim keeps \\x1c: the reason for strip()"
        );
    }

    #[test]
    fn decode_errors_word_like_cpython() {
        assert_eq!(
            decode(b"ab\xffc").unwrap_err(),
            "'utf-8' codec can't decode byte 0xff in position 2: invalid start byte"
        );
        assert_eq!(
            decode(b"\xe2\x28\xa1").unwrap_err(),
            "'utf-8' codec can't decode byte 0xe2 in position 0: invalid continuation byte"
        );
        assert_eq!(
            decode(b"x\xf0\x9f\x98").unwrap_err(),
            "'utf-8' codec can't decode bytes in position 1-3: unexpected end of data"
        );
        assert_eq!(
            decode(b"x\xe2").unwrap_err(),
            "'utf-8' codec can't decode byte 0xe2 in position 1: unexpected end of data"
        );
    }

    #[test]
    fn paths_and_reprs() {
        assert_eq!(abspath("a/../b/./c", "/lab"), "/lab/b/c");
        assert_eq!(abspath("/x//y/", "/lab"), "/x/y");
        assert_eq!(abspath("../..", "/lab"), "/");
        assert_eq!(repr("--5"), "'--5'");
        assert_eq!(repr("it's"), "\"it's\"");
        assert_eq!(repr("a\tb"), "'a\\tb'");
    }
}
