//! PowerShell's CLIXML in command output, turned back into text.
//!
//! Windows PowerShell 5.1 started with an encoded command, not interactive, with stderr
//! redirected, writes its error stream as serialized objects ("PowerShell to PowerShell" mode):
//! a line `#< CLIXML`, then `<Objs …>` with one `<S S="Error">…</S>` per line of an error
//! (warnings, verbose and debug lines alike, progress records as `<Obj S="progress">`), closed by
//! `</Objs>` when the process ends. stdout is the same pipe as stderr, so plain output may stand
//! between the elements. [`to_text`] replaces such a block by the text of its strings (progress
//! dropped, `_xHHHH_` escapes and XML entities decoded, interleaved plain output kept in place).
//! The format is flat, so a hand-written scan is enough; on any doubt the block stays as it is.

/// The line that announces a CLIXML document.
const HEADER: &str = "#< CLIXML";
/// The streams whose strings are text for the user (case ignored).
const TEXT_STREAMS: [&str; 5] = ["Error", "Warning", "Verbose", "Debug", "Information"];

/// `text` with every complete CLIXML block (the `#< CLIXML` line at a line start and the
/// `<Objs …>…</Objs>` document after it) replaced by its text; anything else unchanged.
pub(crate) fn to_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut search = 0;
    while let Some(found) = text[search..].find(HEADER) {
        let at = search + found;
        let after = at + HEADER.len();
        search = after;
        let line_start = at == 0 || text[..at].ends_with('\n');
        if !line_start {
            continue;
        }
        if let Some((decoded, len)) = block(&text[after..]) {
            out.push_str(&text[copied..at]);
            out.push_str(&decoded);
            copied = after + len;
            search = copied;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// The text of the document right after a `#< CLIXML` header and the length it covers (the line
/// break after the header, the document); `None` when it is not a complete document we know.
fn block(rest: &str) -> Option<(String, usize)> {
    let start = rest.len() - rest.trim_start_matches(['\r', '\n']).len();
    let doc = &rest[start..];
    let open = doc.strip_prefix("<Objs")?;
    if !open.starts_with([' ', '>']) {
        return None;
    }
    let tag_end = open.find('>')?;
    if open[..tag_end].contains('<') {
        return None;
    }
    let body_start = "<Objs".len() + tag_end + 1;
    let body_len = doc[body_start..].find("</Objs>")?;
    let text = body(&doc[body_start..body_start + body_len])?;
    Some((text, start + body_start + body_len + "</Objs>".len()))
}

/// The text of the elements between `<Objs …>` and `</Objs>`.
fn body(mut rest: &str) -> Option<String> {
    let mut out = String::new();
    while !rest.is_empty() {
        if let Some(string) = rest.strip_prefix("<S S=\"") {
            let quote = string.find('"')?;
            let stream = &string[..quote];
            if !TEXT_STREAMS.iter().any(|s| s.eq_ignore_ascii_case(stream)) {
                return None;
            }
            let content = string[quote + 1..].strip_prefix('>')?;
            let end = content.find("</S>")?;
            if content[..end].contains('<') {
                return None;
            }
            out.push_str(&unescape(&content[..end])?);
            rest = &content[end + "</S>".len()..];
        } else if rest.starts_with("<Obj ") || rest.starts_with("<Obj>") {
            let tag = &rest[..rest.find('>')?];
            if !tag.contains("S=\"progress\"") {
                return None;
            }
            rest = &rest[object_len(rest)?..];
        } else if rest.starts_with("<S ") || rest.starts_with("<S>") || rest.starts_with("</") {
            return None;
        } else {
            // Plain output written between the elements: kept up to the next element.
            let first = rest.chars().next().map_or(1, char::len_utf8);
            let next = rest[first..].find('<').map_or(rest.len(), |p| p + first);
            out.push_str(&rest[..next]);
            rest = &rest[next..];
        }
    }
    Some(out)
}

/// The length of the `<Obj …>…</Obj>` element at the start of `s` (nested objects counted).
fn object_len(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = 0;
    while let Some(p) = s[i..].find('<') {
        let at = i + p;
        let r = &s[at..];
        if r.starts_with("</Obj>") {
            depth = depth.checked_sub(1)?;
            i = at + "</Obj>".len();
            if depth == 0 {
                return Some(i);
            }
        } else if r.starts_with("<Obj ") || r.starts_with("<Obj>") {
            let end = r.find('>')?;
            if !r[..end].ends_with('/') {
                depth += 1;
            } else if depth == 0 {
                return Some(at + end + 1);
            }
            i = at + end + 1;
        } else {
            i = at + 1;
        }
    }
    None
}

/// The string of an `<S>` element: XML entities, then PowerShell's `_xHHHH_` escapes (UTF-16
/// units: `_x000D__x000A_` is a line break, `_x005F_` an underscore).
fn unescape(raw: &str) -> Option<String> {
    let xml = entities(raw)?;
    let mut out = String::with_capacity(xml.len());
    let mut units: Vec<u16> = Vec::new();
    let mut rest = xml.as_str();
    while !rest.is_empty() {
        if let Some(unit) = escape_unit(rest) {
            units.push(unit);
            rest = &rest["_x0000_".len()..];
            continue;
        }
        flush_units(&mut units, &mut out)?;
        let c = rest.chars().next()?;
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    flush_units(&mut units, &mut out)?;
    Some(out)
}

/// The UTF-16 unit of a `_xHHHH_` escape at the start of `s`.
fn escape_unit(s: &str) -> Option<u16> {
    let hex = s.strip_prefix("_x")?.get(..5)?.strip_suffix('_')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(hex, 16).ok()
}

/// Appends the collected escape units to `out`; a lone surrogate is a doubt.
fn flush_units(units: &mut Vec<u16>, out: &mut String) -> Option<()> {
    for c in char::decode_utf16(units.drain(..)) {
        out.push(c.ok()?);
    }
    Some(())
}

/// XML entities and character references decoded; an unknown one is a doubt.
fn entities(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let entity = &rest[amp + 1..];
        let semi = entity.find(';').filter(|&s| s <= 8)?;
        let name = &entity[..semi];
        let c = match name {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let number = name.strip_prefix('#')?;
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => number.parse().ok()?,
                };
                char::from_u32(code)?
            }
        };
        out.push(c);
        rest = &entity[semi + 1..];
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NS: &str =
        r#"<Objs Version="1.1.0.1" xmlns="http://schemas.microsoft.com/powershell/2004/04">"#;

    /// Real Windows 11 run of `Get-Item nope; Write-Output "EXITCODE=$LASTEXITCODE"` (the
    /// remaining lines of the error abbreviated the same way).
    #[test]
    fn an_error_record_becomes_its_text() {
        let raw = format!(
            "#< CLIXML\r\n{NS}<S S=\"Error\">Get-Item : Cannot find path 'C:\\Users\\x\\proj1\\nope' \
             because it does not exist._x000D__x000A_</S><S S=\"Error\">At line:3 char:1_x000D__x000A_\
             </S><S S=\"Error\">+ Get-Item nope; Write-Output &quot;EXITCODE=$LASTEXITCODE&quot;\
             _x000D__x000A_</S></Objs>"
        );
        assert_eq!(
            to_text(&raw),
            "Get-Item : Cannot find path 'C:\\Users\\x\\proj1\\nope' because it does not exist.\r\n\
             At line:3 char:1\r\n\
             + Get-Item nope; Write-Output \"EXITCODE=$LASTEXITCODE\"\r\n"
        );
        // Output of the command before the block, written between its elements and after it.
        let mixed = format!(
            "before\r\n#< CLIXML\r\n{NS}<S S=\"Error\">bad_x000D__x000A_</S>Готово 0\r\n\
             <S S=\"warning\">careful &lt;1&gt; &amp; _x005F_x_x000A_</S></Objs>after\n"
        );
        assert_eq!(
            to_text(&mixed),
            "before\r\nbad\r\nГотово 0\r\ncareful <1> & _x\nafter\n"
        );
    }

    /// Real Windows 11 run of `dir` before the prelude switched progress records off.
    #[test]
    fn progress_records_are_dropped() {
        let raw = format!(
            "#< CLIXML\r\n{NS}<Obj S=\"progress\" RefId=\"0\"><TN RefId=\"0\">\
             <T>System.Management.Automation.PSCustomObject</T><T>System.Object</T></TN><MS>\
             <I64 N=\"SourceId\">1</I64><PR N=\"Record\"><AV>Preparing modules for first use.</AV>\
             <AI>0</AI><Nil /><PI>-1</PI><PC>-1</PC><T>Completed</T><SR>-1</SR><SD> </SD></PR>\
             </MS></Obj><Obj S=\"progress\" RefId=\"1\"><TNRef RefId=\"0\" /><MS><Obj N=\"x\">\
             </Obj></MS></Obj></Objs>"
        );
        assert_eq!(to_text(&raw), "");
        assert_eq!(to_text(&format!("dir output\n{raw}")), "dir output\n");
    }

    #[test]
    fn unicode_escapes_and_character_references() {
        let raw = format!(
            "#< CLIXML\n{NS}<S S=\"Error\">Файл _x0444_ &#1092; &#x444; _xD83D__xDE00_</S></Objs>"
        );
        assert_eq!(to_text(&raw), "Файл ф ф ф 😀");
    }

    /// Text that only looks like CLIXML, or a block we cannot read for sure, is left as it is.
    #[test]
    fn look_alikes_and_doubtful_blocks_stay_unchanged() {
        let cases = [
            String::new(),
            "plain output\n".to_owned(),
            // Not at a line start.
            format!("echo #< CLIXML\n{NS}<S S=\"Error\">x</S></Objs>"),
            // No document, or one that never ends (cut by the output limit).
            "#< CLIXML\nno objects here\n".to_owned(),
            format!("#< CLIXML\n{NS}<S S=\"Error\">x</S>"),
            "#< CLIXML\n<Objsy>x</Objs>".to_owned(),
            // Unknown stream, unknown object, a stray element or tag inside a string.
            format!("#< CLIXML\n{NS}<S S=\"Output\">x</S></Objs>"),
            format!("#< CLIXML\n{NS}<Obj S=\"Error\" RefId=\"0\"></Obj></Objs>"),
            format!("#< CLIXML\n{NS}<S>x</S></Objs>"),
            format!("#< CLIXML\n{NS}<S S=\"Error\">a<b>c</b></S></Objs>"),
            format!("#< CLIXML\n{NS}</S></Objs>"),
            // Unknown entity, a lone surrogate.
            format!("#< CLIXML\n{NS}<S S=\"Error\">&nbsp;</S></Objs>"),
            format!("#< CLIXML\n{NS}<S S=\"Error\">_xD83D_</S></Objs>"),
            // Escapes that are not escapes stay literal text (the block itself is decoded).
        ];
        for case in cases {
            assert_eq!(to_text(&case), case, "{case}");
        }
        let literal = format!("#< CLIXML\n{NS}<S S=\"Error\">_x12_ _xZZZZ_ a_b</S></Objs>");
        assert_eq!(to_text(&literal), "_x12_ _xZZZZ_ a_b");
        // A doubtful block does not stop the next one from being decoded.
        let two = format!(
            "#< CLIXML\n{NS}<S S=\"Output\">x</S></Objs>\n#< CLIXML\n{NS}<S S=\"Error\">y</S></Objs>"
        );
        assert_eq!(
            to_text(&two),
            format!("#< CLIXML\n{NS}<S S=\"Output\">x</S></Objs>\ny")
        );
    }
}
