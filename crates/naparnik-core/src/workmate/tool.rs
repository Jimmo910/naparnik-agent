//! The client tool `skill(id, params?)`: the model reads the full instructions of a skill of
//! the catalog. Read-only; registered only when a skill exists.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{Catalog, ExpandError, Skill, agent_skills, files, model_text, parse_params};
use crate::protocol::Risk;
use crate::tool::{Tool, ToolContext, ToolOutput, ToolSpec};

/// The `skill` tool over the session's catalog.
#[derive(Debug, Clone)]
pub struct SkillTool {
    catalog: Arc<Catalog>,
}

impl SkillTool {
    pub const NAME: &'static str = "skill";

    pub fn new(catalog: Arc<Catalog>) -> Self {
        Self { catalog }
    }

    /// The expanded body for `args`, or the error text for the model. One longer than `limit`
    /// characters is cut at its end ([`Self::start_of`]): the engine would cut its middle, and the
    /// model would not learn what is gone.
    fn answer(&self, args: &Value, limit: usize) -> Result<String, String> {
        let id = args.get("id").and_then(Value::as_str).unwrap_or_default();
        let skill = self
            .catalog
            .skill(id.trim())
            .ok_or_else(|| model_text::skill_unknown(id))?;
        if !skill.for_model() {
            return Err(model_text::skill_user_only(&skill.id));
        }
        let text = self.expanded(skill, args)?;
        if text.chars().count() <= limit {
            return Ok(text);
        }
        Ok(self.start_of(skill, args, limit).unwrap_or(text))
    }

    /// The text of the most first lines of `skill` that fit into `limit` characters together with
    /// the line that says where to read on; `None` when not even one does.
    fn start_of(&self, skill: &Skill, args: &Value, limit: usize) -> Option<String> {
        let lines: Vec<&str> = skill.body.lines().collect();
        let first = body_line(skill);
        let start = |kept: usize| {
            let part = Skill {
                body: lines[..kept].join("\n"),
                ..skill.clone()
            };
            let text = self.expanded(&part, args).ok()?;
            let note = model_text::skill_cut(&skill.path, first + kept);
            let text = format!("{text}\n{note}");
            (text.chars().count() <= limit).then_some(text)
        };
        // A binary search: `fits` lines do, `over` lines do not.
        let (mut fits, mut over) = (0, lines.len());
        let mut best = None;
        while over - fits > 1 {
            let middle = fits + (over - fits) / 2;
            match start(middle) {
                Some(text) => (fits, best) = (middle, Some(text)),
                None => over = middle,
            }
        }
        best
    }

    /// `skill` with `args` filled in.
    fn expanded(&self, skill: &Skill, args: &Value) -> Result<String, String> {
        if skill.source.is_open() {
            let text = match args.get("params") {
                Some(Value::String(text)) => text.clone(),
                None | Some(Value::Null) => String::new(),
                Some(other) => other.to_string(),
            };
            return Ok(agent_skills::expand(skill, &text).text());
        }
        let params = match args.get("params") {
            Some(Value::String(s)) => {
                parse_params(&format!("{s} --"))
                    .map_err(|piece| model_text::skill_bad_params(&piece))?
                    .0
            }
            Some(Value::Object(map)) => map
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        v.as_str().map_or_else(|| v.to_string(), str::to_owned),
                    )
                })
                .collect(),
            _ => Default::default(),
        };
        match self.catalog.expand_skill(skill, &params, "", false) {
            Ok(expansion) => Ok(expansion.text()),
            Err(ExpandError::MissingVariables { names, .. }) => {
                Err(model_text::skill_missing(&names))
            }
            Err(ExpandError::Unknown(id)) => Err(model_text::skill_unknown(&id)),
            Err(ExpandError::BadParams { piece, .. }) => Err(model_text::skill_bad_params(&piece)),
        }
    }
}

#[async_trait]
impl Tool for SkillTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: Self::NAME.into(),
            description: model_text::SKILL_TOOL_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": {"type": "string"},
                    "params": {"type": "string", "description": model_text::SKILL_PARAM_PARAMS},
                },
                "required": ["id"],
            }),
        }
    }

    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn summary(&self, args: &Value, _ctx: &ToolContext) -> String {
        args.get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        match self.answer(&args, ctx.limits.max_output_chars) {
            Ok(text) => ToolOutput::ok(text),
            Err(text) => ToolOutput::error(text),
        }
    }
}

/// The line of `SKILL.md` the body of `skill` begins on, after the header and blank lines; the
/// first one when the file cannot be read any more.
fn body_line(skill: &Skill) -> usize {
    let file = files::read_text(&skill.path).unwrap_or_default();
    let lines = file.trim_end().lines().count();
    lines.saturating_sub(skill.body.lines().count()) + 1
}
