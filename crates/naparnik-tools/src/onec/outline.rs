//! The outline of a BSL module: a hand-written line scanner (no parser).
//!
//! It knows enough of the language not to be fooled: string literals (`"…"` with `""` inside,
//! multi-line strings continued by `|` lines, comment, blank and `#` lines between them),
//! `//` comments, preprocessor lines (`#Область` / `#Region`, `#КонецОбласти` / `#EndRegion`,
//! the rest is ignored) and `&…` directives / annotations. Keywords are matched in Russian and
//! English, in any letter case. One pass, linear in the size of the module.

/// Procedure or function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MethodKind {
    Procedure,
    Function,
}

/// One procedure or function of a module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Method {
    pub kind: MethodKind,
    pub name: String,
    pub export: bool,
    pub is_async: bool,
    /// First line (1-based), the line of the keyword.
    pub start: usize,
    /// Line of `КонецПроцедуры` / `КонецФункции`; `None`: not closed before the next method or
    /// the end of the file (then [`Method::last_line`] is the line before / the last line).
    pub end: Option<usize>,
    /// The last line that belongs to the method (= `end` when closed).
    pub last_line: usize,
    /// Enclosing regions, outermost first.
    pub regions: Vec<String>,
    /// Directives and annotations right above it (`&НаСервере`, `&Вместо("Имя")`), as written.
    pub directives: Vec<String>,
    /// The first line of the comment block right above it (without `//`), if any.
    pub comment: Option<String>,
}

/// The outline of a module.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outline {
    pub methods: Vec<Method>,
    pub lines: usize,
}

/// Header keywords (lowercase).
const PROCEDURE: &[&str] = &["процедура", "procedure"];
const FUNCTION: &[&str] = &["функция", "function"];
const ASYNC: &[&str] = &["асинх", "async"];
const END_METHOD: &[&str] = &[
    "конецпроцедуры",
    "конецфункции",
    "endprocedure",
    "endfunction",
];
const EXPORT: &[&str] = &["экспорт", "export"];
const REGION: &[&str] = &["область", "region"];
const END_REGION: &[&str] = &["конецобласти", "endregion"];

/// A header seen but its parameter list not closed yet (parameters over several lines).
struct PendingHeader {
    /// Index in `methods`.
    index: usize,
    /// Parenthesis depth so far.
    depth: i32,
    /// The `(` was seen.
    opened: bool,
}

/// Builds the outline of `text` (lines separated by `\n`; a `\r` before it is ignored).
pub fn outline(text: &str) -> Outline {
    let mut methods: Vec<Method> = Vec::new();
    let mut open: Option<usize> = None;
    let mut header: Option<PendingHeader> = None;
    let mut regions: Vec<String> = Vec::new();
    let mut directives: Vec<String> = Vec::new();
    let mut comment: Option<String> = None;
    let mut in_string = false;

    for (index, raw) in text.split('\n').enumerate() {
        let number = index + 1;
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim_start();

        if in_string {
            // Comment, blank and preprocessor lines (`#Если Сервер Тогда` in a query text) may
            // stand between the continuation lines of a literal: the literal goes on.
            if trimmed.starts_with("//") || trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix('|') {
                let (code, still_open, _) = strip_code(rest, true);
                in_string = still_open;
                handle_code(
                    &code,
                    number,
                    &mut methods,
                    &mut open,
                    &mut header,
                    &regions,
                    &mut directives,
                    &mut comment,
                );
                continue;
            }
            // Not a continuation: the literal was not closed; go on with the line as code.
            in_string = false;
        }

        if trimmed.is_empty() {
            comment = None;
            continue;
        }
        if let Some(body) = trimmed.strip_prefix("//") {
            if comment.is_none() && open.is_none() {
                comment = Some(body.trim().to_owned());
            }
            continue;
        }
        if let Some(directive) = trimmed.strip_prefix('#') {
            preprocessor(directive, &mut regions);
            continue;
        }
        let (code, still_open, comment_at) = strip_code(line, false);
        in_string = still_open;
        if code.trim_start().starts_with('&') && header.is_none() {
            // Annotations keep their string arguments: `&Вместо("Имя")`.
            let directive = comment_at.map_or(line, |at| &line[..at]);
            directives.push(directive.trim().to_owned());
            continue;
        }
        handle_code(
            &code,
            number,
            &mut methods,
            &mut open,
            &mut header,
            &regions,
            &mut directives,
            &mut comment,
        );
    }
    let lines = if text.is_empty() {
        0
    } else {
        text.strip_suffix('\n').unwrap_or(text).split('\n').count()
    };
    if let Some(index) = open
        && let Some(method) = methods.get_mut(index)
    {
        method.last_line = lines.max(method.start);
    }
    Outline { methods, lines }
}

/// One code line (strings and comments already blanked out).
#[allow(clippy::too_many_arguments)]
fn handle_code(
    code: &str,
    number: usize,
    methods: &mut Vec<Method>,
    open: &mut Option<usize>,
    header: &mut Option<PendingHeader>,
    regions: &[String],
    directives: &mut Vec<String>,
    comment: &mut Option<String>,
) {
    let line_words = words(code);
    let mut rest_from = 0usize;

    // A header starts with the keyword (after `Асинх`), as the first word of the line.
    let mut first = 0usize;
    let is_async = line_words
        .first()
        .is_some_and(|w| matches(&w.lower, ASYNC) && !w.after_dot);
    if is_async {
        first = 1;
    }
    let kind = line_words.get(first).and_then(|w| {
        if w.after_dot {
            None
        } else if matches(&w.lower, PROCEDURE) {
            Some(MethodKind::Procedure)
        } else if matches(&w.lower, FUNCTION) {
            Some(MethodKind::Function)
        } else {
            None
        }
    });
    if let Some(kind) = kind
        && let Some(name) = line_words.get(first + 1)
    {
        if let Some(index) = open.take()
            && let Some(previous) = methods.get_mut(index)
        {
            // The previous method was never closed.
            previous.last_line = number.saturating_sub(1).max(previous.start);
        }
        methods.push(Method {
            kind,
            name: name.text.clone(),
            export: false,
            is_async,
            start: number,
            end: None,
            last_line: number,
            regions: regions.to_vec(),
            directives: std::mem::take(directives),
            comment: comment.take(),
        });
        let index = methods.len() - 1;
        *open = Some(index);
        *header = Some(PendingHeader {
            index,
            depth: 0,
            opened: false,
        });
        rest_from = name.end;
    } else {
        directives.clear();
        *comment = None;
    }

    // Parameters, then `Экспорт` after the closing parenthesis.
    if let Some(pending) = header.as_mut() {
        let tail = &code[rest_from..];
        let mut closed_at = None;
        for (i, c) in tail.char_indices() {
            match c {
                '(' => {
                    pending.depth += 1;
                    pending.opened = true;
                }
                ')' => {
                    pending.depth -= 1;
                    if pending.opened && pending.depth <= 0 {
                        closed_at = Some(rest_from + i + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some(at) = closed_at {
            let export = words(&code[at..])
                .first()
                .is_some_and(|w| matches(&w.lower, EXPORT));
            if let Some(method) = methods.get_mut(pending.index) {
                method.export = export;
            }
            *header = None;
            rest_from = at;
        } else {
            return;
        }
    }

    // `КонецПроцедуры` / `КонецФункции` anywhere in the rest of the line.
    if words(&code[rest_from..])
        .iter()
        .any(|w| !w.after_dot && matches(&w.lower, END_METHOD))
        && let Some(index) = open.take()
        && let Some(method) = methods.get_mut(index)
    {
        method.end = Some(number);
        method.last_line = number;
    }
}

/// `#Область Имя` / `#КонецОбласти` (other preprocessor lines change nothing).
fn preprocessor(directive: &str, regions: &mut Vec<String>) {
    let code = match directive.find("//") {
        Some(at) => &directive[..at],
        None => directive,
    };
    let words = words(code);
    let Some(first) = words.first() else {
        return;
    };
    if matches(&first.lower, REGION) {
        let name = words.get(1).map_or_else(String::new, |w| w.text.clone());
        regions.push(name);
    } else if matches(&first.lower, END_REGION) {
        regions.pop();
    }
}

/// The line with string contents and the comment removed (string delimiters kept, so the
/// columns of code characters do not matter). `in_string`: the line starts inside a literal.
/// Returns the code, whether a literal is still open at the end of the line and the byte
/// position of the `//` comment, if any.
fn strip_code(line: &str, mut in_string: bool) -> (String, bool, Option<usize>) {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if in_string {
            if c == '"' {
                if chars.peek().is_some_and(|&(_, next)| next == '"') {
                    chars.next();
                } else {
                    in_string = false;
                    out.push('"');
                }
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push('"');
            }
            '/' if chars.peek().is_some_and(|&(_, next)| next == '/') => {
                return (out, false, Some(i));
            }
            _ => out.push(c),
        }
    }
    (out, in_string, None)
}

/// A word of code: its text, lowercase form, byte end in the line, and whether a `.` comes
/// right before it (a property, not a keyword).
struct Word {
    text: String,
    lower: String,
    end: usize,
    after_dot: bool,
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn words(code: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut last_non_space: Option<char> = None;
    let mut before_word: Option<char> = None;
    for (i, c) in code.char_indices() {
        if is_word_char(c) {
            if start.is_none() {
                start = Some(i);
                before_word = last_non_space;
            }
        } else if let Some(s) = start.take() {
            out.push(word(&code[s..i], i, before_word));
        }
        if !c.is_whitespace() {
            last_non_space = Some(c);
        }
    }
    if let Some(s) = start {
        out.push(word(&code[s..], code.len(), before_word));
    }
    out
}

fn word(text: &str, end: usize, before: Option<char>) -> Word {
    Word {
        text: text.to_owned(),
        lower: text.to_lowercase(),
        end,
        after_dot: before == Some('.'),
    }
}

fn matches(lower: &str, keywords: &[&str]) -> bool {
    keywords.contains(&lower)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(outline: &Outline) -> Vec<&str> {
        outline.methods.iter().map(|m| m.name.as_str()).collect()
    }

    #[test]
    fn procedures_functions_export_and_ranges() {
        let text = "Процедура Первая() Экспорт\n\tА = 1;\nКонецПроцедуры\n\n\
                    Функция Вторая(Знач Х, У = 1)\n\tВозврат Х;\nКонецФункции\n";
        let o = outline(text);
        assert_eq!(names(&o), ["Первая", "Вторая"]);
        assert_eq!(o.lines, 7);
        let first = &o.methods[0];
        assert_eq!(
            (first.kind, first.export, first.start, first.end),
            (MethodKind::Procedure, true, 1, Some(3))
        );
        let second = &o.methods[1];
        assert_eq!(
            (second.kind, second.export, second.start, second.end),
            (MethodKind::Function, false, 5, Some(7))
        );
    }

    #[test]
    fn keywords_in_strings_and_comments_do_not_count() {
        let text = "\
Процедура А()
\tТекст = \"Процедура Ложная() КонецПроцедуры\";
\t// Функция ВКомментарии()
\tЗапрос = \"ВЫБРАТЬ
\t|Процедура Ложная2()
\t// КонецПроцедуры в комментарии между строками
\t|КонецПроцедуры \"\"кавычки\"\" КонецФункции\";
\tБ = \"\"\"\"; // КонецПроцедуры
КонецПроцедуры
";
        let o = outline(text);
        assert_eq!(names(&o), ["А"]);
        assert_eq!(o.methods[0].end, Some(9));
    }

    #[test]
    fn english_any_case_async_directives_and_comments() {
        let text = "\
// Обрабатывает событие.
// Вторая строка.
&AtServer
&After(\"Original\")
ASYNC FUNCTION Handler(Param) EXPORT
ENDFUNCTION

procedure Small()
endProcedure
";
        let o = outline(text);
        assert_eq!(names(&o), ["Handler", "Small"]);
        let handler = &o.methods[0];
        assert!(handler.is_async && handler.export);
        assert_eq!(handler.kind, MethodKind::Function);
        assert_eq!(handler.directives, ["&AtServer", "&After(\"Original\")"]);
        assert_eq!(handler.comment.as_deref(), Some("Обрабатывает событие."));
        assert_eq!(handler.end, Some(6));
        assert_eq!(o.methods[1].comment, None);
        assert!(o.methods[1].directives.is_empty());
    }

    #[test]
    fn nested_regions() {
        let text = "\
#Область ПрограммныйИнтерфейс
#Область Служебные // с комментарием
Процедура Вложенная() Экспорт
КонецПроцедуры
#КонецОбласти
#Если Сервер Тогда
Процедура ВВнешней()
КонецПроцедуры
#КонецЕсли
#EndRegion
#Region Other
Procedure Outer()
EndProcedure
#EndRegion
Процедура БезОбласти()
КонецПроцедуры
";
        let o = outline(text);
        let regions: Vec<Vec<String>> = o.methods.iter().map(|m| m.regions.clone()).collect();
        assert_eq!(
            regions,
            [
                vec!["ПрограммныйИнтерфейс".to_owned(), "Служебные".to_owned()],
                vec!["ПрограммныйИнтерфейс".to_owned()],
                vec!["Other".to_owned()],
                vec![],
            ]
        );
    }

    #[test]
    fn parameters_over_several_lines_then_export() {
        let text = "Функция Длинная(Знач Первый,\n\tВторой = \")\",\n\tТретий) Экспорт\n\
                    КонецФункции\n";
        let o = outline(text);
        assert_eq!(names(&o), ["Длинная"]);
        assert!(o.methods[0].export);
        assert_eq!(o.methods[0].end, Some(4));
    }

    #[test]
    fn unclosed_methods_are_reported() {
        let text = "Процедура Первая()\n\tА = 1;\n\nПроцедура Вторая()\n\tБ = 2;\n";
        let o = outline(text);
        assert_eq!(names(&o), ["Первая", "Вторая"]);
        assert_eq!((o.methods[0].end, o.methods[0].last_line), (None, 3));
        assert_eq!((o.methods[1].end, o.methods[1].last_line), (None, 5));
        // A header cut off in the middle of its parameters.
        let o = outline("Функция Обрыв(А,");
        assert_eq!(names(&o), ["Обрыв"]);
        assert_eq!(o.methods[0].end, None);
    }

    #[test]
    fn blank_and_preprocessor_lines_inside_a_literal_do_not_end_it() {
        let text = "\
Процедура А()
\tЗапрос.Текст = \"ВЫБРАТЬ
\t|\tТовары.Ссылка
#Если Сервер Тогда

\t|КонецПроцедуры
#КонецЕсли
\t|ИЗ Справочник.Товары КАК Товары\";
КонецПроцедуры

Процедура Б()
КонецПроцедуры
";
        let o = outline(text);
        assert_eq!(names(&o), ["А", "Б"]);
        assert_eq!(o.methods[0].end, Some(9));
        assert_eq!(o.methods[1].end, Some(12));
    }

    #[test]
    fn property_named_like_a_keyword_is_not_a_header() {
        let text = "Процедура А()\n\tОбъект.КонецПроцедуры = 1;\nКонецПроцедуры\n";
        let o = outline(text);
        assert_eq!(o.methods[0].end, Some(3));
    }
}
