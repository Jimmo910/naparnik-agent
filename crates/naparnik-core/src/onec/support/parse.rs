//! A reader of `ParentConfigurations.bin`, which the Configurator and old versions of 1C:EDT write.
//! 1C does not document the format; the reader is written from the public description
//! <https://github.com/Nikolay-Shirokov/cc-1c-skills/blob/main/docs/1c-support-state-spec.md>:
//! text in one pair of braces, `{6,closed,vendors,<vendor>,0,0,<vendor>...,<tail>}`, where a vendor
//! is `id,closed,id,"version","vendor","name",count` and `count` records `rule,0,uuid[,uuid]`. The
//! tail is plain numbers of an unknown meaning, more of them with more vendors.
//!
//! The whole file is read before anything is answered: one that departs from this anywhere, or is
//! cut, is [`Support::Unknown`], whatever its start says.

use std::collections::HashMap;

/// A longer file is not read.
pub(super) const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Records of all vendors together.
pub(super) const MAX_RECORDS: u32 = 2_000_000;
const FORMAT: &str = "6";

/// The rule of one object; with several vendors the first in this order wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Rule {
    Locked,
    Editable,
    Removed,
}

/// What the file says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Support {
    /// The configuration is not on vendor support.
    Absent,
    /// The configuration may not be changed at all.
    Closed,
    Rules(HashMap<u128, Rule>),
    /// Not the format known here.
    Unknown,
}

pub(super) fn parse(text: &str) -> Support {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text).trim();
    container(text).unwrap_or(Support::Unknown)
}

fn container(text: &str) -> Option<Support> {
    let mut tokens = Tokens {
        rest: text.strip_prefix('{')?,
        ended: false,
    };
    if tokens.take()? != FORMAT {
        return None;
    }
    let closed = tokens.flag()?;
    let vendors: u32 = tokens.take()?.parse().ok()?;
    let mut rules = HashMap::new();
    let mut left = MAX_RECORDS;
    for vendor in 0..vendors {
        if vendor > 0 {
            tokens.number()?;
            tokens.number()?;
        }
        left -= tokens.vendor(&mut rules, left, closed)?;
    }
    // Without the brace the file is cut; anything but numbers is more than was counted.
    while !tokens.ended {
        tokens.number()?;
    }
    match (vendors, closed) {
        (0, false) => Some(Support::Absent),
        // Closed by nobody.
        (0, true) => None,
        (_, true) => Some(Support::Closed),
        (_, false) => Some(Support::Rules(rules)),
    }
}

/// The values between the commas; nothing may follow the closing brace.
#[derive(Clone, Copy)]
struct Tokens<'a> {
    rest: &'a str,
    /// The closing brace was met.
    ended: bool,
}

impl<'a> Tokens<'a> {
    fn take(&mut self) -> Option<&'a str> {
        let rest = self.rest.trim_start();
        let end = if rest.starts_with('"') {
            string_end(rest)?
        } else {
            rest.find([',', '}'])?
        };
        let (token, tail) = rest.split_at(end);
        let tail = tail.trim_start();
        self.rest = match tail.strip_prefix(',') {
            Some(next) => next,
            None if tail == "}" => {
                self.ended = true;
                ""
            }
            None => return None,
        };
        Some(token.trim_end())
    }

    fn number(&mut self) -> Option<()> {
        let token = self.take()?;
        let number = !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_digit());
        number.then_some(())
    }

    fn flag(&mut self) -> Option<bool> {
        match self.take()? {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        }
    }

    /// The fields of a vendor before the number of its records. One that is closed in a
    /// configuration that is not contradicts it.
    fn header(&mut self, closed: bool) -> Option<()> {
        uuid(self.take()?)?;
        if self.flag()? && !closed {
            return None;
        }
        uuid(self.take()?)?;
        for _ in 0..3 {
            // `take` finds the end of what starts with a quote.
            self.take()?.strip_prefix('"')?;
        }
        Some(())
    }

    /// Reads a vendor with at most `limit` records; returns how many it has. There is always one,
    /// of the configuration.
    fn vendor(&mut self, rules: &mut HashMap<u128, Rule>, limit: u32, closed: bool) -> Option<u32> {
        self.header(closed)?;
        let count: u32 = self.take()?.parse().ok()?;
        if count == 0 || count > limit {
            return None;
        }
        for _ in 0..count {
            let rule = match self.take()? {
                "0" => Rule::Locked,
                "1" => Rule::Editable,
                "2" => Rule::Removed,
                _ => return None,
            };
            self.number()?;
            let object = uuid(self.take()?)?;
            self.skip_uuid()?;
            add_rule(rules, object, rule);
        }
        Some(count)
    }

    /// The vendor's own uuid of the object, which the record of the configuration may lack.
    fn skip_uuid(&mut self) -> Option<()> {
        let mut ahead = *self;
        if !self.rest.is_empty() && uuid(ahead.take()?).is_some() {
            *self = ahead;
        }
        Some(())
    }
}

/// The strictest rule of an object stays.
pub(super) fn add_rule(rules: &mut HashMap<u128, Rule>, object: u128, rule: Rule) {
    rules
        .entry(object)
        .and_modify(|known| *known = rule.min(*known))
        .or_insert(rule);
}

/// Where the quoted string at the start of `text` ends; a doubled quote belongs to it.
fn string_end(text: &str) -> Option<usize> {
    let mut from = 1;
    loop {
        let quote = from + text.get(from..)?.find('"')?;
        if !text[quote + 1..].starts_with('"') {
            return Some(quote + 1);
        }
        from = quote + 2;
    }
}

/// The digits of `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`.
pub(super) fn uuid(text: &str) -> Option<u128> {
    const HYPHENS: [usize; 4] = [8, 13, 18, 23];
    if text.len() != 36 {
        return None;
    }
    let mut value: u128 = 0;
    for (at, symbol) in text.char_indices() {
        if HYPHENS.contains(&at) != (symbol == '-') {
            return None;
        }
        if symbol != '-' {
            value = (value << 4) | u128::from(symbol.to_digit(16)?);
        }
    }
    Some(value)
}
