//! A tolerant reader of `ParentConfigurations.bin`, which the Configurator and old versions of
//! 1C:EDT write. 1C does not document the format; the reader is written from the public description
//! <https://github.com/Nikolay-Shirokov/cc-1c-skills/blob/main/docs/1c-support-state-spec.md>:
//! text in one pair of braces, `{6,closed,vendors,<vendor>,0,0,<vendor>...,<tail>}`, where a vendor
//! is `id,closed,id,"version","vendor","name",count` and `count` records `rule,0,uuid[,uuid]`. The
//! tail is plain numbers of an unknown meaning, more of them with more vendors.

use std::collections::HashMap;

/// A longer file is not read.
pub(super) const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Records of all vendors together.
pub(super) const MAX_RECORDS: u32 = 2_000_000;
const FORMAT: &str = "6";
/// The fields of a vendor before the number of its records.
const VENDOR_FIELDS: usize = 6;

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
    if text.is_empty() {
        return Support::Absent;
    }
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
    let closed = match tokens.take()? {
        "0" => false,
        "1" => true,
        _ => return None,
    };
    let vendors: u32 = tokens.take()?.parse().ok()?;
    if vendors == 0 {
        while !tokens.ended {
            tokens.take()?;
        }
        return Some(Support::Absent);
    }
    if closed {
        return Some(Support::Closed);
    }
    let mut rules = HashMap::new();
    let mut left = MAX_RECORDS;
    for vendor in 0..vendors {
        if vendor > 0 {
            tokens.skip(2)?;
        }
        left -= tokens.vendor(&mut rules, left)?;
    }
    // Without the brace the file is cut; anything but numbers is more than was counted.
    tokens.numbers()?;
    Some(Support::Rules(rules))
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

    fn skip(&mut self, count: usize) -> Option<()> {
        for _ in 0..count {
            self.take()?;
        }
        Some(())
    }

    /// Numbers up to the closing brace, however many.
    fn numbers(&mut self) -> Option<()> {
        while !self.ended {
            let token = self.take()?;
            if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
        }
        Some(())
    }

    /// Reads a vendor with at most `limit` records; returns how many it has.
    fn vendor(&mut self, rules: &mut HashMap<u128, Rule>, limit: u32) -> Option<u32> {
        self.skip(VENDOR_FIELDS)?;
        let count: u32 = self.take()?.parse().ok()?;
        if count > limit {
            return None;
        }
        for _ in 0..count {
            let rule = match self.take()? {
                "0" => Rule::Locked,
                "1" => Rule::Editable,
                "2" => Rule::Removed,
                _ => return None,
            };
            self.skip(1)?;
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

pub(super) fn uuid(text: &str) -> Option<u128> {
    let mut value: u128 = 0;
    let mut digits = 0;
    for symbol in text.chars().filter(|symbol| *symbol != '-') {
        value = (value << 4) | u128::from(symbol.to_digit(16)?);
        digits += 1;
    }
    (text.len() == 36 && digits == 32).then_some(value)
}
