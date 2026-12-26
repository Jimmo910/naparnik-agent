//! 1C tools: `bsl_outline`, `form_outline`, `metadata_list`, `metadata_object`.
//!
//! Registered only in a project with a 1C root ([`naparnik_core::onec::detect`]). All are
//! read-only (they run in parallel with other read-only calls); files are read with the same
//! reader as `read_file` (encodings, size limit, binary refusal) and secret files are skipped.

pub mod form;
pub mod kinds;
pub mod metadata;
mod object_file;
pub mod outline;
mod render;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use naparnik_core::onec::{DumpFormat, OnecRoot, RootKind};
use naparnik_core::permissions::PathVerdict;
use naparnik_core::protocol::Risk;
use naparnik_core::tool::{
    PathAccess, RegistryError, Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec,
    truncate_middle,
};
use serde_json::{Value, json};

use crate::fs::read::{read_decoded, read_head, read_text};
use crate::fs::{args, blocking, display_path, read_access, slash_path, summary_of};
// Everything this module returns goes to the model: `mt` is the English `model_text`.
use crate::model_text as mt;
use kinds::Kind;
use metadata::{Category, Depth, Node, ObjectScan};
use object_file::object_file;
use outline::{Method, MethodKind};
use render::render_object;

/// Most object lines `metadata_list` returns.
pub const MAX_LIST_LINES: usize = 200;
/// Initial read for `metadata_list`. Only an incomplete header needs a second read.
const HEADER_BYTES: u64 = 16 * 1024;
/// Characters kept free for the note when the outline is cut.
const NOTE_RESERVE: usize = 400;

/// Registers the 1C tools over `roots` (call only when there is at least one).
pub fn register_onec_tools(
    registry: &mut ToolRegistry,
    roots: Vec<OnecRoot>,
) -> Result<(), RegistryError> {
    let roots: Arc<[OnecRoot]> = roots.into();
    registry.register(Arc::new(BslOutline))?;
    registry.register(Arc::new(form::FormOutline))?;
    registry.register(Arc::new(MetadataList {
        roots: Arc::clone(&roots),
    }))?;
    registry.register(Arc::new(MetadataObject { roots }))
}

/// `bsl_outline(path)`.
#[derive(Debug, Clone, Copy, Default)]
pub struct BslOutline;

#[async_trait]
impl Tool for BslOutline {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "bsl_outline".into(),
            description: mt::BSL_OUTLINE_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                },
                "required": ["path"],
                "additionalProperties": false,
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn paths(&self, args: &Value, _ctx: &ToolContext) -> Vec<PathAccess> {
        read_access(args, None)
    }

    fn summary(&self, args: &Value, ctx: &ToolContext) -> String {
        summary_of(args, ctx, None)
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let path = match args::req_nonempty(&args, "path") {
            Ok(p) => p,
            Err(e) => return ToolOutput::error(e),
        };
        let ctx = ctx.clone();
        blocking(move || {
            let abs = ctx.resolve(Path::new(&path));
            if ctx.is_secret(&abs) {
                return ToolOutput::error(mt::secret_file(&path));
            }
            match read_decoded(&ctx, &abs, &path) {
                Ok((decoded, _)) => {
                    let shown = display_path(Path::new(&path), &ctx);
                    let outline = outline::outline(&decoded.text);
                    ToolOutput::ok(render_outline(
                        &shown,
                        &outline,
                        ctx.limits.max_output_chars,
                    ))
                }
                Err(failed) => failed,
            }
        })
        .await
    }
}

/// The outline as text, cut by whole methods to `budget` characters with a note how to read
/// the rest.
fn render_outline(path: &str, outline: &outline::Outline, budget: usize) -> String {
    let total = outline.methods.len();
    let mut out = mt::outline_header(path, outline.lines, total);
    if total == 0 {
        out.push('\n');
        out.push_str(mt::OUTLINE_EMPTY);
        return out;
    }
    // Room for the note about the cut.
    let budget = budget.saturating_sub(NOTE_RESERVE);
    let mut used = out.chars().count();
    for (shown, method) in outline.methods.iter().enumerate() {
        let line = method_line(method);
        let chars = line.chars().count() + 1;
        if shown > 0 && used + chars > budget {
            out.push('\n');
            out.push_str(&mt::outline_cut(shown, total, method.start));
            return out;
        }
        used += chars;
        out.push('\n');
        out.push_str(&line);
    }
    out
}

/// `12-30 Процедура Имя Экспорт | &НаСервере | область: А / Б | // комментарий`.
fn method_line(m: &Method) -> String {
    let end = match m.end {
        Some(end) => end.to_string(),
        None => mt::outline_unclosed(m.last_line),
    };
    let kind = match m.kind {
        MethodKind::Procedure => mt::OUTLINE_PROCEDURE,
        MethodKind::Function => mt::OUTLINE_FUNCTION,
    };
    let mut line = format!("{}-{end} ", m.start);
    if m.is_async {
        line.push_str(mt::OUTLINE_ASYNC);
        line.push(' ');
    }
    line.push_str(kind);
    line.push(' ');
    line.push_str(&m.name);
    if m.export {
        line.push(' ');
        line.push_str(mt::OUTLINE_EXPORT);
    }
    if !m.directives.is_empty() {
        line.push_str(" | ");
        line.push_str(&label(&m.directives.join(" ")));
    }
    if !m.regions.is_empty() {
        line.push_str(" | ");
        line.push_str(mt::OUTLINE_REGION);
        line.push_str(&label(&m.regions.join(" / ")));
    }
    if let Some(comment) = m.comment.as_deref().filter(|c| !c.is_empty()) {
        line.push_str(" | // ");
        line.push_str(&label(comment));
    }
    line
}

/// A name or text from the project files on one line: control characters replaced, cut to
/// 200 characters.
fn label(value: &str) -> String {
    let clean: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    match clean.char_indices().nth(200) {
        Some((at, _)) => format!("{}…", &clean[..at]),
        None => clean,
    }
}

/// A root's directory, absolute.
fn root_abs(ctx: &ToolContext, rel: &Path) -> PathBuf {
    ctx.project_root.join(rel)
}

fn root_paths(roots: &[OnecRoot], ctx: &ToolContext) -> Vec<PathAccess> {
    roots
        .iter()
        .map(|r| PathAccess::Read(root_abs(ctx, &r.path)))
        .collect()
}

fn is_external(root: &OnecRoot) -> bool {
    matches!(
        root.kind,
        RootKind::ExternalDataProcessor | RootKind::ExternalReport
    )
}

/// The kind of an external root's own object.
fn external_kind(root: &OnecRoot) -> Kind {
    match root.kind {
        RootKind::ExternalReport => kinds::EXTERNAL_REPORT,
        _ => kinds::EXTERNAL_DATA_PROCESSOR,
    }
}

/// Whether a file of a root may be read: not a secret and, with symbolic links followed, inside
/// the project. The error names the file relative to the project root.
fn check_readable(ctx: &ToolContext, abs: &Path) -> Result<(), String> {
    match ctx.path_guard.check(abs, &ctx.cwd, false) {
        PathVerdict::Secret => Err(mt::secret_file(&display_path(abs, ctx))),
        PathVerdict::Outside => Err(mt::onec_outside(&display_path(abs, ctx))),
        PathVerdict::Inside | PathVerdict::ProjectMeta => Ok(()),
    }
}

/// Counts the files the 1C tools read, per thread (tests check that lists stay cheap).
#[cfg(test)]
fn count_file_read() {
    tests::FILE_READS.with(|reads| reads.set(reads.get() + 1));
}

#[cfg(not(test))]
fn count_file_read() {}

/// Reads a file of a root as text (relative to the project root in messages).
fn read_root_file(ctx: &ToolContext, abs: &Path) -> Result<String, String> {
    check_readable(ctx, abs)?;
    count_file_read();
    let shown = display_path(abs, ctx);
    read_text(ctx, abs, &shown)
}

/// A metadata name: no path separators, no `..`.
fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\', ':']) && name != "." && name != ".."
}

/// The objects of `root` (in file order), with the parse error of its descriptor.
fn list_root(root: &OnecRoot, ctx: &ToolContext) -> Result<Vec<metadata::Listed>, String> {
    if is_external(root) {
        return Ok(vec![metadata::Listed::separate(
            external_kind(root),
            &root.name,
        )]);
    }
    let abs = root_abs(ctx, &root.descriptor);
    let content = read_root_file(ctx, &abs)?;
    metadata::parse_configuration(&content, root.format)
        .map_err(|e| mt::bad_xml(&display_path(&abs, ctx), &e))
}

/// The object's header (synonym, belonging) read from the start of its file; `None` when the
/// file is missing, secret or malformed (the object is still listed).
fn object_header(ctx: &ToolContext, abs: &Path, format: DumpFormat) -> Option<Node> {
    check_readable(ctx, abs).ok()?;
    count_file_read();
    let (head, complete) = read_head(abs, &display_path(abs, ctx), HEADER_BYTES).ok()?;
    match metadata::scan_object(&head, format, Depth::Header) {
        ObjectScan::Complete(node) => Some(node),
        ObjectScan::Incomplete { .. } if complete => None,
        ObjectScan::Incomplete { partial, .. } => match read_root_file(ctx, abs) {
            Ok(full) => metadata::parse_object(&full, format, Depth::Header).ok(),
            Err(_) => partial,
        },
    }
}

/// `metadata_list(kind?, pattern?)`.
#[derive(Debug, Clone)]
pub struct MetadataList {
    roots: Arc<[OnecRoot]>,
}

impl MetadataList {
    pub fn new(roots: Vec<OnecRoot>) -> Self {
        Self {
            roots: roots.into(),
        }
    }
}

#[async_trait]
impl Tool for MetadataList {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "metadata_list".into(),
            description: mt::METADATA_LIST_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "description": mt::METADATA_LIST_KIND},
                    "pattern": {"type": "string", "description": mt::METADATA_LIST_PATTERN},
                },
                "required": [],
                "additionalProperties": false,
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn paths(&self, _args: &Value, ctx: &ToolContext) -> Vec<PathAccess> {
        root_paths(&self.roots, ctx)
    }

    fn summary(&self, args: &Value, _ctx: &ToolContext) -> String {
        ["kind", "pattern"]
            .iter()
            .filter_map(|k| args.get(*k).and_then(Value::as_str))
            .filter(|v| !v.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let parsed = (|| {
            Ok::<_, String>((
                args::opt_nonempty(&args, "kind")?,
                args::opt_nonempty(&args, "pattern")?,
            ))
        })();
        let (kind, pattern) = match parsed {
            Ok(p) => p,
            Err(e) => return ToolOutput::error(e),
        };
        let kind = match kind.as_deref().map(|k| (k, kinds::find(k))) {
            None => None,
            Some((_, Some(kind))) => Some(kind),
            Some((name, None)) => return ToolOutput::error(mt::unknown_kind(name)),
        };
        let roots = Arc::clone(&self.roots);
        let ctx = ctx.clone();
        blocking(
            move || match metadata_list(&roots, kind, pattern.as_deref(), &ctx) {
                Ok(out) => ToolOutput::ok(truncate_middle(&out, ctx.limits.max_output_chars)),
                Err(e) => ToolOutput::error(e),
            },
        )
        .await
    }
}

fn metadata_list(
    roots: &[OnecRoot],
    kind: Option<Kind>,
    pattern: Option<&str>,
    ctx: &ToolContext,
) -> Result<String, String> {
    let pattern = pattern.map(kinds::fold);
    let mut out = String::new();
    let mut shown = 0usize;
    let mut rest = 0usize;
    for root in roots {
        let mut listed = list_root(root, ctx)?;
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
    if shown == 0 {
        return Ok(mt::NOTHING_FOUND.to_owned());
    }
    if rest > 0 {
        out.push_str("\n\n");
        out.push_str(&mt::list_more(rest));
    }
    Ok(out)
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

/// `metadata_object(name)`.
#[derive(Debug, Clone)]
pub struct MetadataObject {
    roots: Arc<[OnecRoot]>,
}

impl MetadataObject {
    pub fn new(roots: Vec<OnecRoot>) -> Self {
        Self {
            roots: roots.into(),
        }
    }
}

#[async_trait]
impl Tool for MetadataObject {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "metadata_object".into(),
            description: mt::METADATA_OBJECT_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": mt::METADATA_OBJECT_NAME},
                },
                "required": ["name"],
                "additionalProperties": false,
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn paths(&self, _args: &Value, ctx: &ToolContext) -> Vec<PathAccess> {
        root_paths(&self.roots, ctx)
    }

    fn summary(&self, args: &Value, _ctx: &ToolContext) -> String {
        args.get("name")
            .and_then(Value::as_str)
            .map(label)
            .unwrap_or_default()
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let full = match args::req_nonempty(&args, "name") {
            Ok(n) => n,
            Err(e) => return ToolOutput::error(e),
        };
        let Some((kind_name, name)) = full.trim().split_once('.') else {
            return ToolOutput::error(mt::bad_object_name(&full));
        };
        let Some(kind) = kinds::find(kind_name) else {
            return ToolOutput::error(mt::unknown_kind(kind_name));
        };
        let name = name.trim().to_owned();
        let roots = Arc::clone(&self.roots);
        let ctx = ctx.clone();
        blocking(move || match metadata_object(&roots, kind, &name, &ctx) {
            Ok(out) => ToolOutput::ok(truncate_middle(&out, ctx.limits.max_output_chars)),
            Err(e) => ToolOutput::error(e),
        })
        .await
    }
}

/// One object found in one root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundObject {
    pub node: Node,
    /// Module label and path relative to the project root (with `/`).
    pub modules: Vec<(String, String)>,
    /// The object file, relative to the project root.
    pub file: String,
}

/// The object `kind.name` in `root`, if it is there.
pub fn read_object(
    root: &OnecRoot,
    kind: Kind,
    name: &str,
    ctx: &ToolContext,
) -> Result<Option<FoundObject>, String> {
    if root.format == DumpFormat::Edt && kind == kinds::LANGUAGE {
        return object_file::read_language(root, name, ctx);
    }
    let Some(abs) = object_file(root, kind, name, ctx, true) else {
        return Ok(None);
    };
    let content = read_root_file(ctx, &abs)?;
    let shown = display_path(&abs, ctx);
    let mut node = metadata::parse_object(&content, root.format, Depth::Full)
        .map_err(|e| mt::bad_xml(&shown, &e))?;
    let base = if is_external(root) {
        root_abs(ctx, &root.source_dir())
    } else {
        match (root.format, abs.parent()) {
            (DumpFormat::Edt, Some(dir)) => dir.to_path_buf(),
            _ => abs.with_extension(""),
        }
    };
    if root.format == DumpFormat::Configurator {
        child_synonyms(&base, &mut node, ctx);
    }
    let modules = modules(&base, root.format, kind, &node, ctx);
    Ok(Some(FoundObject {
        node,
        modules,
        file: shown,
    }))
}

/// Configurator keeps forms and templates in files of their own (`Forms/<Имя>.xml`,
/// `Templates/<Имя>.xml`): their synonyms come from there (EDT has them inline).
fn child_synonyms(base: &Path, node: &mut Node, ctx: &ToolContext) {
    for child in &mut node.children {
        let dir = match child.category {
            Some(Category::Form) => "Forms",
            Some(Category::Template) => "Templates",
            _ => continue,
        };
        if child.synonym.is_some() || !valid_name(&child.name) {
            continue;
        }
        let file = base.join(dir).join(format!("{}.xml", child.name));
        if let Some(header) = object_header(ctx, &file, DumpFormat::Configurator) {
            child.synonym = header.synonym;
        }
    }
}

/// The module files of an object that exist: own modules, then form and command modules.
fn modules(
    base: &Path,
    format: DumpFormat,
    kind: Kind,
    node: &Node,
    ctx: &ToolContext,
) -> Vec<(String, String)> {
    let ext = |dir: PathBuf| match format {
        DumpFormat::Configurator => dir.join("Ext"),
        DumpFormat::Edt => dir,
    };
    let rel = |p: &Path| {
        let root = &ctx.project_root;
        p.strip_prefix(root)
            .map_or_else(|_| p.display().to_string(), slash_path)
    };
    let mut out = Vec::new();
    let own: &[(&str, &str)] = &[
        ("ObjectModule.bsl", mt::MODULE_OBJECT),
        ("ManagerModule.bsl", mt::MODULE_MANAGER),
        ("RecordSetModule.bsl", mt::MODULE_RECORD_SET),
        ("ValueManagerModule.bsl", mt::MODULE_VALUE_MANAGER),
        ("CommandModule.bsl", mt::MODULE_COMMAND),
    ];
    for (file, what) in own {
        let path = ext(base.to_path_buf()).join(file);
        if path.is_file() {
            out.push(((*what).to_owned(), rel(&path)));
        }
    }
    // `Module.bsl`: a common module; a common form keeps it in `Form/` in Configurator.
    let module = match (format, kind.english) {
        (DumpFormat::Configurator, "CommonForm") => {
            ext(base.to_path_buf()).join("Form").join("Module.bsl")
        }
        _ => ext(base.to_path_buf()).join("Module.bsl"),
    };
    if module.is_file() {
        let what = if kind.english == "CommonForm" {
            mt::MODULE_FORM
        } else {
            mt::MODULE_COMMON
        };
        out.push((what.to_owned(), rel(&module)));
    }
    for form in node.of(Category::Form) {
        if !valid_name(&form.name) {
            continue;
        }
        let dir = ext(base.join("Forms").join(&form.name));
        let path = match format {
            DumpFormat::Configurator => dir.join("Form").join("Module.bsl"),
            DumpFormat::Edt => dir.join("Module.bsl"),
        };
        if path.is_file() {
            out.push((format!("{} {}", mt::MODULE_FORM, form.name), rel(&path)));
        }
    }
    for command in node.of(Category::Command) {
        if !valid_name(&command.name) {
            continue;
        }
        let path = ext(base.join("Commands").join(&command.name)).join("CommandModule.bsl");
        if path.is_file() {
            out.push((
                format!("{} {}", mt::MODULE_COMMAND, command.name),
                rel(&path),
            ));
        }
    }
    out
}

fn metadata_object(
    roots: &[OnecRoot],
    kind: Kind,
    name: &str,
    ctx: &ToolContext,
) -> Result<String, String> {
    let mut sections = Vec::new();
    for root in roots {
        if let Some(found) = read_object(root, kind, name, ctx)? {
            let support = ctx.support.object(&ctx.project_root.join(&found.file));
            sections.push(render_object(root, kind, &found, support));
        }
    }
    if sections.is_empty() {
        return Err(mt::object_not_found(kind.russian, name));
    }
    Ok(sections.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;

    use super::*;

    thread_local! {
        /// Files read by the 1C tools on this thread.
        pub(super) static FILE_READS: Cell<usize> = const { Cell::new(0) };
    }

    /// A Configurator dump of `count` catalogs `Объект0000…`; every hundredth has the synonym
    /// `Особый <n>`, the rest `Синоним <n>`.
    fn generated(dir: &Path, count: usize, after_synonym: &str) -> OnecRoot {
        let head = "<MetaDataObject xmlns:v8=\"http://v8.1c.ru/8.1/data/core\">";
        let mut config = format!(
            "{head}<Configuration><Properties><Name>Большая</Name></Properties><ChildObjects>"
        );
        fs::create_dir_all(dir.join("Catalogs")).unwrap();
        for i in 0..count {
            let name = format!("Объект{i:04}");
            config.push_str(&format!("<Catalog>{name}</Catalog>"));
            let synonym = if i % 100 == 0 {
                "Особый"
            } else {
                "Синоним"
            };
            fs::write(
                dir.join("Catalogs").join(format!("{name}.xml")),
                format!(
                    "{head}<Catalog><Properties><Name>{name}</Name><Synonym><v8:item>\
                     <v8:lang>ru</v8:lang><v8:content>{synonym} {i}</v8:content></v8:item>\
                     </Synonym>{after_synonym}</Properties></Catalog></MetaDataObject>"
                ),
            )
            .unwrap();
        }
        config.push_str("</ChildObjects></Configuration></MetaDataObject>");
        fs::write(dir.join("Configuration.xml"), config).unwrap();
        OnecRoot {
            kind: RootKind::Configuration,
            format: DumpFormat::Configurator,
            path: PathBuf::new(),
            descriptor: PathBuf::from("Configuration.xml"),
            name: "Большая".into(),
            synonym: None,
            compatibility_mode: None,
            platform_version: None,
        }
    }

    /// The output of `metadata_list` and the number of files it read.
    fn list_counting(
        roots: &[OnecRoot],
        pattern: Option<&str>,
        ctx: &ToolContext,
    ) -> (String, usize) {
        FILE_READS.with(|reads| reads.set(0));
        let out = metadata_list(roots, None, pattern, ctx).unwrap();
        (out, FILE_READS.with(Cell::get))
    }

    #[test]
    fn large_properties_after_the_header_do_not_require_a_second_read() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = fs::canonicalize(tmp.path()).unwrap();
        let attributes = "<Attribute/>\n".repeat(1500);
        let tail = format!("<Comment/><StandardAttributes>{attributes}</StandardAttributes>");
        let count = 3;
        let roots = [generated(&dir, count, &tail)];
        let ctx = ToolContext::new(dir.clone(), dir);

        let (out, reads) = list_counting(&roots, Some("особый"), &ctx);
        assert!(out.contains("Справочник.Объект0000 \"Особый 0\""), "{out}");
        assert_eq!(reads, 1 + count);
    }

    #[test]
    fn a_refused_reread_keeps_the_synonym_and_belonging_from_the_head() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = fs::canonicalize(tmp.path()).unwrap();
        let comment = "x\n".repeat(9000);
        let tail =
            format!("<ObjectBelonging>Adopted</ObjectBelonging><Comment>{comment}</Comment>");
        let roots = [generated(&dir, 1, &tail)];
        let mut ctx = ToolContext::new(dir.clone(), dir);
        ctx.limits.max_read_bytes = HEADER_BYTES;

        let (out, reads) = list_counting(&roots, Some("особый"), &ctx);
        assert_eq!(reads, 3);
        assert!(
            out.contains("Справочник.Объект0000 \"Особый 0\" [adopted into the extension]"),
            "{out}"
        );
    }

    #[test]
    fn a_long_list_reads_only_the_object_files_it_needs() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = fs::canonicalize(tmp.path()).unwrap();
        let roots = [generated(&dir, 2000, "")];
        let ctx = ToolContext::new(dir.clone(), dir);
        let shown = |out: &str| out.lines().filter(|l| l.starts_with("Справочник.")).count();

        // Without a pattern: the configuration and the 200 shown objects; the rest only counted.
        let (out, reads) = list_counting(&roots, None, &ctx);
        assert_eq!(shown(&out), MAX_LIST_LINES);
        assert!(out.contains("Справочник.Объект0001 \"Синоним 1\""), "{out}");
        assert!(out.ends_with(&mt::list_more(1800)), "{out}");
        assert_eq!(reads, 1 + MAX_LIST_LINES);

        // Every name matches: the same.
        let (out, reads) = list_counting(&roots, Some("объект"), &ctx);
        assert_eq!(shown(&out), MAX_LIST_LINES);
        assert!(out.ends_with(&mt::list_more(1800)), "{out}");
        assert_eq!(reads, 1 + MAX_LIST_LINES);

        // Only synonyms match: every file is read once, the 20 hits are shown.
        let (out, reads) = list_counting(&roots, Some("особый"), &ctx);
        assert_eq!(shown(&out), 20, "{out}");
        assert!(
            out.contains("Справочник.Объект1900 \"Особый 1900\""),
            "{out}"
        );
        assert_eq!(reads, 1 + 2000);
    }
}
