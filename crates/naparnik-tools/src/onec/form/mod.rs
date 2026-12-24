//! `form_outline(path, only?)`: what a module of a managed form can name. Reads only, with the
//! reader of `read_file`: a path outside the project is the engine's question, as for that tool.

mod model;
mod model_text;
mod parse;
mod render;
mod text;

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use naparnik_core::onec::DumpFormat;
use naparnik_core::permissions::PathVerdict;
use naparnik_core::protocol::Risk;
use naparnik_core::tool::{PathAccess, Tool, ToolContext, ToolOutput, ToolSpec};
use serde_json::{Value, json};

use super::check_readable;
use crate::fs::read::read_decoded;
use crate::fs::{args, blocking, display_path, missing_file, normalize, read_access, summary_of};
// Only what is shared with other tools; the texts of this one are in `form/model_text.rs`.
use crate::model_text as shared_mt;
use model::NotRead;
use model_text as mt;
use render::Only;

/// `form_outline(path, only?)`.
#[derive(Debug, Clone, Copy, Default)]
pub struct FormOutline;

#[async_trait]
impl Tool for FormOutline {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "form_outline".into(),
            description: mt::DESCRIPTION.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": mt::PATH},
                    "only": {
                        "type": "string",
                        "enum": ["elements", "attributes", "commands", "parameters", "events"],
                    },
                },
                "required": ["path"],
                "additionalProperties": false,
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    /// The path as given and, for a directory or a module, the form file that is read.
    fn paths(&self, args: &Value, ctx: &ToolContext) -> Vec<PathAccess> {
        let mut paths = read_access(args, None);
        if let Some(PathAccess::Read(path)) = paths.first() {
            let given = ctx.resolve(path);
            if let Located::Form(file) = locate(&given)
                && file != given
            {
                paths.push(PathAccess::Read(file));
            }
        }
        paths
    }

    fn summary(&self, args: &Value, ctx: &ToolContext) -> String {
        summary_of(args, ctx, None)
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let (path, only) = match arguments(&args) {
            Ok(parsed) => parsed,
            Err(e) => return ToolOutput::error(e),
        };
        let ctx = ctx.clone();
        blocking(move || form_outline(&ctx, &path, only).unwrap_or_else(|failed| failed)).await
    }
}

fn arguments(args: &Value) -> Result<(String, Option<Only>), String> {
    let path = args::req_nonempty(args, "path")?;
    let only = match args::opt_nonempty(args, "only")? {
        Some(value) => Some(Only::parse(&value).ok_or_else(|| mt::unknown_only(&value))?),
        None => None,
    };
    Ok((path, only))
}

fn form_outline(
    ctx: &ToolContext,
    path: &str,
    only: Option<Only>,
) -> Result<ToolOutput, ToolOutput> {
    let given = ctx.resolve(Path::new(path));
    if ctx.is_secret(&given) {
        return Err(ToolOutput::error(shared_mt::secret_file(path)));
    }
    let file = match locate(&given) {
        Located::Form(file) => file,
        Located::Nothing => return Err(missing_file(ctx, path)),
        Located::Other => return Err(ToolOutput::error(mt::not_a_form(path))),
    };
    check_form(ctx, &file).map_err(ToolOutput::error)?;
    let shown = display_path(&file, ctx);
    let (decoded, _) = read_decoded(ctx, &file, &shown)?;
    let form = parse::parse(&decoded.text, format_of(&file)).map_err(|e| {
        ToolOutput::error(match e {
            NotRead::NotAForm => mt::not_a_form(&shown),
            NotRead::Broken(message) => shared_mt::bad_xml(&shown, &message),
        })
    })?;
    Ok(ToolOutput::ok(render::render(
        &form,
        &shown,
        decoded.text.lines().count(),
        only,
        ctx.limits.max_output_chars,
    )))
}

/// The guard of the 1C tools for a file written inside the project: a link does not take the
/// read out of it. A file written outside was asked about by the engine; a secret is refused.
fn check_form(ctx: &ToolContext, file: &Path) -> Result<(), String> {
    match ctx.path_guard.check(file, &ctx.cwd, false) {
        PathVerdict::Outside if !normalize(file).starts_with(&ctx.project_root) => Ok(()),
        _ => check_readable(ctx, file),
    }
}

/// What a path leads to.
enum Located {
    Form(PathBuf),
    /// There is no such file or directory.
    Nothing,
    /// Something else than a form, its directory or its module.
    Other,
}

/// The form file a path names: the file itself, the one of the directory or of the module.
fn locate(given: &Path) -> Located {
    let found = if given.is_dir() {
        form_in(given)
    } else if !given.exists() {
        return Located::Nothing;
    } else if has_name(given, "Form.xml") || is_edt(given) {
        Some(given.to_path_buf())
    } else if has_name(given, "Module.bsl") {
        given.parent().and_then(form_in)
    } else {
        None
    };
    found.map_or(Located::Other, Located::Form)
}

/// The form file of a directory: the form's own, its `Ext`, or that of its module.
fn form_in(dir: &Path) -> Option<PathBuf> {
    let mut candidates = vec![
        dir.join("Ext").join("Form.xml"),
        dir.join("Form.form"),
        dir.join("Form.xml"),
    ];
    // The module of a Configurator dump is `Ext/Form/Module.bsl`, next to `Ext/Form.xml`.
    if let Some(ext) = dir.parent()
        && has_name(dir, "Form")
        && has_name(ext, "Ext")
    {
        candidates.push(ext.join("Form.xml"));
    }
    candidates.into_iter().find(|file| file.is_file())
}

fn has_name(path: &Path, name: &str) -> bool {
    path.file_name()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|n| n.eq_ignore_ascii_case(name))
}

fn is_edt(path: &Path) -> bool {
    path.extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|e| e.eq_ignore_ascii_case("form"))
}

fn format_of(file: &Path) -> DumpFormat {
    if is_edt(file) {
        DumpFormat::Edt
    } else {
        DumpFormat::Configurator
    }
}
