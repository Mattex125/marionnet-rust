// states/ifconfig-counters.json.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The `marionnet/ifconfig-counters` document: the counters used to allocate the next
//! automatic addresses. `obsolete_mac_address_as_int` is kept for forward compatibility only:
//! the oracle draws it at random at every save, and nothing reads it.

use super::json::{self, kind_of, member};
use super::{fail, Result};
use serde_json::Value;

pub const FORMAT: &str = "marionnet/ifconfig-counters";
pub const VERSION: i64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counters {
    pub obsolete_mac_address_as_int: i64,
    pub next_ipv4_address_as_int: i64,
    /// A 64-bit counter, written as a decimal string.
    pub next_ipv6_address_as_int: i64,
}

impl Default for Counters {
    fn default() -> Self {
        Counters {
            obsolete_mac_address_as_int: 0,
            next_ipv4_address_as_int: 1,
            next_ipv6_address_as_int: 1,
        }
    }
}

pub fn to_text(c: &Counters) -> String {
    json::to_text(
        FORMAT,
        VERSION,
        vec![
            (
                "obsolete_mac_address_as_int",
                Value::from(c.obsolete_mac_address_as_int),
            ),
            (
                "next_ipv4_address_as_int",
                Value::from(c.next_ipv4_address_as_int),
            ),
            (
                "next_ipv6_address_as_int",
                Value::String(c.next_ipv6_address_as_int.to_string()),
            ),
        ],
    )
}

pub fn of_text(text: &[u8]) -> Result<Counters> {
    json::of_text(FORMAT, VERSION, text, |m| {
        let w = "the toplevel object";
        let int = |name: &str| -> Result<i64> {
            match member(w, m, name)? {
                Value::Number(n) if n.is_i64() => Ok(n.as_i64().unwrap_or_default()),
                j => fail(format!(
                    "\"{name}\" should be an integer, found {}",
                    kind_of(j)
                )),
            }
        };
        let name = "next_ipv6_address_as_int";
        let v6 = match member(w, m, name)? {
            Value::String(s) => s.parse::<i64>().map_err(|_| {
                super::Error(format!("\"{name}\": \"{s}\" is not a 64 bit integer"))
            })?,
            j => {
                return fail(format!(
                    "\"{name}\" should be a string holding a 64 bit integer, found {}",
                    kind_of(j)
                ))
            }
        };
        Ok(Counters {
            obsolete_mac_address_as_int: int("obsolete_mac_address_as_int")?,
            next_ipv4_address_as_int: int("next_ipv4_address_as_int")?,
            next_ipv6_address_as_int: v6,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_oracle_and_round_trips() {
        let oracle = br#"{
  "format": "marionnet/ifconfig-counters",
  "version": 3,
  "obsolete_mac_address_as_int": 5382609,
  "next_ipv4_address_as_int": 1,
  "next_ipv6_address_as_int": "1"
}
"#;
        let c = of_text(oracle).unwrap();
        assert_eq!(
            c,
            Counters {
                obsolete_mac_address_as_int: 5382609,
                next_ipv4_address_as_int: 1,
                next_ipv6_address_as_int: 1
            }
        );
        assert_eq!(of_text(to_text(&c).as_bytes()).unwrap(), c);
    }
}
