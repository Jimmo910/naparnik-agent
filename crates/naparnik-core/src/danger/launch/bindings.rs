//! Literal command names in the current script and its children.

use std::collections::{HashMap, HashSet};

use super::{Command, MAX_DEPTH, Word, after, is_assignment};

// The outer scan checks the commands inside a substitution separately.
fn expression(value: &str) -> bool {
    value.starts_with(['\'', '"']) || (value.starts_with("$(") && value.ends_with(')'))
}

/// Both lookups follow declaration order, including case-only reassignments.
#[derive(Clone, Default)]
struct Names<'a> {
    exact: HashMap<&'a str, &'a str>,
    folded: HashMap<String, &'a str>,
}

impl<'a> Names<'a> {
    fn insert(&mut self, key: &'a str, value: &'a str) {
        self.exact.insert(key, value);
        self.folded.insert(key.to_uppercase(), value);
    }

    fn get(&self, key: &str, powershell: bool) -> Option<&'a str> {
        if powershell && !self.folded.is_empty() {
            self.folded.get(&key.to_uppercase()).copied()
        } else {
            self.exact.get(key).copied()
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Bindings<'a> {
    variables: Names<'a>,
    aliases: Names<'a>,
    functions: HashMap<String, &'a [Word]>,
    powershell: bool,
    #[cfg(test)]
    basic_only: bool,
}

impl<'a> Bindings<'a> {
    /// Apply the literal and parser rules without additional checks,
    /// including in nested commands.
    #[cfg(test)]
    pub(super) fn basic() -> Self {
        Self {
            basic_only: true,
            ..Self::default()
        }
    }

    pub(super) fn additional_checks(&self) -> bool {
        #[cfg(test)]
        {
            !self.basic_only
        }
        #[cfg(not(test))]
        {
            true
        }
    }

    pub(super) fn for_shell(&self, powershell: bool) -> Self {
        Self {
            powershell,
            ..self.clone()
        }
    }

    pub(super) fn check_powershell(&self) -> bool {
        !self.powershell && self.additional_checks()
    }

    /// Store a simple PowerShell function body for evaluation at the call site.
    /// A leading call operator puts its command in the next pipeline.
    pub(super) fn bind_function(&mut self, words: &'a [Word], next: Option<&'a Command>) {
        let [keyword, name, body @ ..] = words else {
            return;
        };
        if !self.powershell
            || (!keyword.text.eq_ignore_ascii_case("function")
                && !keyword.text.eq_ignore_ascii_case("filter"))
        {
            return;
        }
        let body = match body {
            [open] if open.source == "{" => {
                let Some(command) = next else { return };
                command.words.as_slice()
            }
            [open, ..] if open.source.starts_with('{') => body,
            _ => return,
        };
        if body.last().is_some_and(|w| w.source.ends_with('}')) {
            self.functions.insert(name.raw.to_uppercase(), body);
        }
    }

    /// The same body sees the same bindings and depth throughout a wrapper chain.
    pub(super) fn function_once(
        &self,
        name: &str,
        checked: &mut HashSet<String>,
    ) -> Option<&'a [Word]> {
        if !self.powershell || self.functions.is_empty() {
            return None;
        }
        let key = name.to_uppercase();
        let &body = self.functions.get(&key)?;
        checked.insert(key).then_some(body)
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
        !self.aliases.exact.is_empty()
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
            let Some(value) = key.and_then(|k| self.variables.get(k, self.powershell)) else {
                break;
            };
            word = value;
        }
        word
    }

    pub(super) fn program<'b>(&'b self, word: &'b str) -> &'b str {
        self.resolve(self.aliases.get(word, self.powershell).unwrap_or(word))
    }

    /// A literal directory or extension may surround a variable in the program name.
    pub(super) fn embedded_program(&self, word: &str) -> Option<String> {
        let (prefix, rest) = word.split_once('$')?;
        let len = if let Some(key) = rest.strip_prefix('{') {
            key.find('}')? + 2
        } else if self.powershell {
            rest.find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len())
        } else {
            rest.bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count()
        };
        let (key, suffix) = rest.split_at(len);
        let value = self
            .variables
            .get(key.trim_matches(['{', '}']), self.powershell)?;
        Some(format!("{prefix}{}{suffix}", self.resolve(value)))
    }
}
