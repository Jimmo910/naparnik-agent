//! Combining metadata results from the configuration roots of one project.

use super::render::render_object;
use super::{
    DumpFormat, Kind, MAX_LIST_LINES, OnecRoot, ToolContext, kinds, label, list_root, mt,
    object_file, object_header, read_object,
};

/// An EDT language is part of its root descriptor. Keep other roots' answers with the
/// file diagnostics, and report an error if there is no answer.
fn with_diagnostics(mut answer: String, errors: &[String]) -> Result<String, String> {
    if answer.is_empty() {
        return Err(errors.join("\n"));
    }
    for error in errors {
        answer.push_str("\n\n");
        answer.push_str(error);
    }
    Ok(answer)
}

pub(super) fn metadata_list(
    roots: &[OnecRoot],
    kind: Option<Kind>,
    pattern: Option<&str>,
    ctx: &ToolContext,
) -> Result<String, String> {
    let pattern = pattern.map(kinds::fold);
    let mut out = String::new();
    let mut errors = Vec::new();
    let mut shown = 0usize;
    let mut rest = 0usize;
    for root in roots {
        let mut listed = match list_root(root, ctx) {
            Ok(listed) => listed,
            Err(error)
                if root.format == DumpFormat::Edt && kind.is_none_or(|k| k == kinds::LANGUAGE) =>
            {
                errors.push(error);
                continue;
            }
            Err(error) => return Err(error),
        };
        if let Some(kind) = kind {
            listed.retain(|l| l.kind == kind);
        }
        // The order of the kinds table, then file order.
        listed.sort_by_key(|l| {
            kinds::KINDS
                .iter()
                .position(|k| *k == l.kind)
                .unwrap_or(usize::MAX)
        });
        let mut lines = Vec::new();
        for item in listed {
            if ctx.cancel.is_cancelled() {
                return Err(mt::CANCELLED.to_owned());
            }
            let name_hit = pattern
                .as_ref()
                .is_none_or(|p| kinds::fold(&item.name).contains(p.as_str()));
            // Past the cap a line is only counted: the file is read only when the pattern
            // has to be matched against the synonym.
            if name_hit && shown >= MAX_LIST_LINES {
                rest += 1;
                continue;
            }
            let header = item.inline.map(|node| *node).or_else(|| {
                let abs = object_file(root, item.kind, &item.name, ctx, false)?;
                object_header(ctx, &abs, root.format)
            });
            let synonym = header.as_ref().and_then(|h| h.synonym.clone());
            if !name_hit {
                let synonym_hit = synonym.as_deref().is_some_and(|s| {
                    pattern
                        .as_ref()
                        .is_some_and(|p| kinds::fold(s).contains(p.as_str()))
                });
                if !synonym_hit {
                    continue;
                }
            }
            if shown >= MAX_LIST_LINES {
                rest += 1;
                continue;
            }
            shown += 1;
            let adopted = header
                .as_ref()
                .and_then(|h| h.belonging.as_deref())
                .is_some_and(|b| b == "Adopted");
            lines.push(object_line(
                item.kind,
                &item.name,
                synonym.as_deref(),
                adopted,
            ));
        }
        if !lines.is_empty() {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(&mt::list_root_header(&root.describe_for_model()));
            for line in lines {
                out.push('\n');
                out.push_str(&line);
            }
        }
    }
    if shown == 0 && errors.is_empty() {
        return Ok(mt::NOTHING_FOUND.to_owned());
    }
    if rest > 0 {
        out.push_str("\n\n");
        out.push_str(&mt::list_more(rest));
    }
    with_diagnostics(out, &errors)
}

/// `Справочник.Номенклатура "Номенклатура"` (+ a mark for an adopted extension object).
fn object_line(kind: Kind, name: &str, synonym: Option<&str>, adopted: bool) -> String {
    let mut line = format!("{}.{}", kind.russian, label(name));
    if let Some(synonym) = synonym.filter(|s| *s != name) {
        line.push_str(&format!(" \"{}\"", label(synonym)));
    }
    if adopted {
        line.push(' ');
        line.push_str(mt::ADOPTED);
    }
    line
}

pub(super) fn metadata_object(
    roots: &[OnecRoot],
    kind: Kind,
    name: &str,
    ctx: &ToolContext,
) -> Result<String, String> {
    let mut sections = Vec::new();
    let mut errors = Vec::new();
    for root in roots {
        match read_object(root, kind, name, ctx) {
            Ok(Some(found)) => {
                let support = ctx.support.object(&ctx.project_root.join(&found.file));
                sections.push(render_object(root, kind, &found, support));
            }
            Ok(None) => {}
            Err(error) if root.format == DumpFormat::Edt && kind == kinds::LANGUAGE => {
                errors.push(error);
            }
            Err(error) => return Err(error),
        }
    }
    if sections.is_empty() && errors.is_empty() {
        return Err(mt::object_not_found(kind.russian, name));
    }
    with_diagnostics(sections.join("\n\n"), &errors)
}
