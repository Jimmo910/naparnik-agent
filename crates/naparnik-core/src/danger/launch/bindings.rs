//! Literal command names in the current script and its children.

use std::collections::HashMap;

use super::{MAX_DEPTH, Word, after, is_assignment};

// The outer scan checks the commands inside a substitution separately.
fn expression(value: &str) -> bool {
    value.starts_with(['\'', '"']) || (value.starts_with("$(") && value.ends_with(')'))
}

#[derive(Clone, Default)]
pub(super) struct Bindings<'a> {
    variables: HashMap<&'a str, &'a str>,
    aliases: HashMap<&'a str, &'a str>,
    #[cfg(test)]
    baseline: bool,
}

impl<'a> Bindings<'a> {
    /// Use the combined literal and parser rules of c63f6fc throughout a test,
    /// including nested commands which inherit these bindings.
    #[cfg(test)]
    pub(super) fn baseline() -> Self {
        Self {
            baseline: true,
            ..Self::default()
        }
    }

    pub(super) fn additional_checks(&self) -> bool {
        #[cfg(test)]
        {
            !self.baseline
        }
        #[cfg(not(test))]
        {
            true
        }
    }

    /// Record declarations in order. PowerShell also allows a command
    /// on the right-hand side of an assignment.
    pub(super) fn bind(&mut self, words: &'a [Word]) -> &'a [Word] {
        let Some((head, rest)) = words.split_first() else {
            return words;
        };
        if let Some(key) = head.raw.strip_prefix('$') {
            if let Some((key, value)) = key.split_once('=') {
                self.variables.insert(key, value);
                if head
                    .source
                    .split_once('=')
                    .is_some_and(|(_, v)| expression(v))
                {
                    return &[];
                }
            } else if rest.first().is_some_and(|w| w.text == "=") {
                if let Some(value) = rest.get(1) {
                    self.variables.insert(key, &value.raw);
                    if expression(&value.source) {
                        return &[];
                    }
                }
                return after(rest, 1);
            }
        }
        let name = head.text.to_ascii_lowercase();
        let (declarations, target) = match name.as_str() {
            "set" if rest.first().is_some_and(|w| w.text == "--") => {
                self.positional(rest);
                return &[];
            }
            "for" => {
                if let [key, keyword, values @ ..] = rest
                    && keyword.text == "in"
                    && let Some(value) = values
                        .iter()
                        .find(|v| super::in_arguments(self.resolve(&v.raw)))
                        .or_else(|| values.first())
                {
                    self.variables.insert(&key.text, &value.raw);
                }
                return &[];
            }
            "set-alias" | "new-alias" => {
                self.bind_alias(rest);
                return &[];
            }
            "alias" => (rest, &mut self.aliases),
            "export" | "local" | "set" | "declare" | "readonly" | "typeset" => {
                (rest, &mut self.variables)
            }
            _ => (words, &mut self.variables),
        };
        for word in declarations {
            if word.text.starts_with('-') {
                continue;
            }
            if !is_assignment(&word.text) {
                break;
            }
            if let Some((key, value)) = word.raw.split_once('=') {
                target.insert(key, value);
            }
        }
        words
    }

    fn bind_alias(&mut self, args: &'a [Word]) {
        let mut args = args.iter();
        let (mut name, mut value) = (None, None);
        while let Some(arg) = args.next() {
            match arg.text.to_ascii_lowercase().as_str() {
                "-name" => name = args.next(),
                "-value" => value = args.next(),
                _ if arg.text.starts_with('-') => {}
                _ if name.is_none() => name = Some(arg),
                _ if value.is_none() => value = Some(arg),
                _ => {}
            }
        }
        if let (Some(name), Some(value)) = (name, value) {
            self.aliases.insert(&name.text, &value.raw);
        }
    }

    pub(super) fn has_aliases(&self) -> bool {
        !self.aliases.is_empty()
    }

    /// In a shell's -c script the first operand is $0 and the next starts "$@".
    pub(super) fn positional(&mut self, args: &'a [Word]) {
        for (key, word) in ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"]
            .into_iter()
            .zip(args)
        {
            self.variables.insert(key, &word.raw);
        }
        if let Some(first) = args.get(1) {
            self.variables.insert("@", &first.raw);
            self.variables.insert("*", &first.raw);
        }
    }

    pub(super) fn resolve<'b>(&'b self, mut word: &'b str) -> &'b str {
        for _ in 0..MAX_DEPTH {
            let key = word
                .strip_prefix("${")
                .and_then(|s| s.strip_suffix('}'))
                .or_else(|| word.strip_prefix('$'))
                .or_else(|| word.strip_prefix('%')?.strip_suffix('%'));
            let Some(value) = key.and_then(|k| self.variables.get(k)) else {
                break;
            };
            word = value;
        }
        word
    }

    pub(super) fn program<'b>(&'b self, word: &'b str) -> &'b str {
        self.resolve(self.aliases.get(word).copied().unwrap_or(word))
    }

    /// A literal directory or extension may surround a variable in the program name.
    pub(super) fn embedded_program(&self, word: &str) -> Option<String> {
        let (prefix, rest) = word.split_once('$')?;
        let len = if let Some(key) = rest.strip_prefix('{') {
            key.find('}')? + 2
        } else {
            rest.bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count()
        };
        let (key, suffix) = rest.split_at(len);
        let value = self.variables.get(key.trim_matches(['{', '}']))?;
        Some(format!("{prefix}{}{suffix}", self.resolve(value)))
    }
}
