//! The `.workmate` directories in a session (`naparnik_core::workmate`): where they are, what
//! `/status` and `doctor` print about them, and the `!tool(...)` calls of a skill, run by the
//! engine with its live permission policy before the message is sent
//! ([`naparnik_core::engine::SkillTools`]).

use naparnik_core::engine::{SkillToolCall, SkillTools};
use naparnik_core::preamble::InstructionFiles;
use naparnik_core::rules::{Place, Rules};
use naparnik_core::tool::ToolRegistry;
use naparnik_core::workmate::{
    Catalog, ExpandError, Expansion, Invocation, LoadOptions, Locations, home_dir,
};

use crate::context::Context;
use crate::{session, text};

/// The levels of this run: the user's home (or `NAPARNIK_WORKMATE_HOME`), the workspace of the
/// settings (relative to the working directory), the project root.
pub fn locations(ctx: &Context) -> Locations {
    let settings = &ctx.config.settings.workmate;
    Locations {
        user: settings
            .home
            .as_ref()
            .map(|dir| ctx.cwd.join(dir))
            .or_else(home_dir),
        workspace: ctx
            .config
            .settings
            .workmate
            .workspace
            .as_deref()
            .map(|dir| ctx.cwd.join(dir)),
        project: ctx.config.project_root.clone(),
    }
}

/// Reads the `.workmate` directories (nothing when `[workmate] enabled = false`). `tools`: the
/// client tools of the session (the alias table maps only to them).
pub fn load(ctx: &Context, locations: &Locations, tools: Vec<String>) -> Catalog {
    Catalog::load(
        locations,
        LoadOptions {
            enabled: ctx.config.settings.workmate.enabled,
            project_trusted: ctx.config.project_trusted,
            tools,
            cwd: ctx.cwd.clone(),
            roles: crate::agents::roles(),
            protected: session::guarded_paths(ctx),
        },
    )
}

/// Where the rule files of this run are, and what the path guard of the session keeps closed.
pub fn rules_place(ctx: &Context, locations: &Locations) -> Place {
    let enabled = ctx.config.settings.workmate.enabled;
    Place {
        project_root: ctx.config.project_root.clone(),
        cwd: ctx.cwd.clone(),
        user_config_dir: ctx.dirs.config.clone(),
        workmate: enabled.then(|| locations.clone()),
        memory: ctx.dirs.memory_file(&ctx.config.project_root),
        trusted: ctx.config.project_trusted,
        protected: session::guarded_paths(ctx),
    }
}

/// The lines of `naparnik doctor`: the rule files, the levels, commands and skills, then the
/// loading problems. The tool list is the built-in one (no session runs).
pub fn doctor_lines(ctx: &Context) -> Vec<String> {
    let locations = locations(ctx);
    let catalog = load(ctx, &locations, builtin_tool_names(ctx));
    let (_, files) = Rules::open(rules_place(ctx, &locations));
    let mut lines = naparnik_core::workmate::status_lines(&catalog, &files.files);
    lines.extend(start_warnings(&catalog, &files));
    lines
}

/// The loading problems of the rule files and of the `.workmate` directories, each once.
pub fn start_warnings(catalog: &Catalog, files: &InstructionFiles) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for warning in files.warnings.iter().chain(&catalog.warnings) {
        if !out.contains(warning) {
            out.push(warning.clone());
        }
    }
    out
}

/// The built-in tool names a session would have here (1C tools only in a 1C project).
fn builtin_tool_names(ctx: &Context) -> Vec<String> {
    let mut registry = ToolRegistry::new();
    let _ = naparnik_tools::register_session_tools(&mut registry, None, &Default::default());
    let onec = naparnik_core::onec::detect(&ctx.config.project_root);
    if onec.detection.has_roots() {
        let _ = naparnik_tools::register_onec_tools(&mut registry, onec.detection.roots().to_vec());
    }
    registry.names()
}

/// The results of the tool calls of `expansion`, run by the engine, and the warnings.
pub async fn tool_results(
    skill_tools: &SkillTools,
    expansion: &Expansion,
) -> (Vec<String>, Vec<String>) {
    let calls = expansion
        .tool_calls()
        .into_iter()
        .map(|call| SkillToolCall {
            tool: call.tool.clone(),
            arguments: call.arguments.clone(),
        })
        .collect::<Vec<_>>();
    if calls.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let answer = skill_tools.run(calls).await;
    (answer.results, answer.warnings)
}

/// A workmate invocation ready to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// The user message.
    pub text: String,
    /// The first line of the expansion, for the transcript.
    pub first_line: String,
    pub warnings: Vec<String>,
}

/// The message of a prompt of an MCP server; `None`: `call` names none.
pub async fn prompt_message(
    catalog: &Catalog,
    call: &Invocation,
) -> Option<Result<Message, String>> {
    let offers = catalog.offers()?;
    if !catalog.has_prompt(&call.name) {
        return None;
    }
    let prompt = offers.prompt(call).await;
    Some(prompt.map(|prompt| Message {
        text: call.message(&prompt.text),
        first_line: prompt.first_line,
        warnings: prompt.warnings,
    }))
}

/// Expands `/name args` and runs its `!tool(...)` calls, or asks an MCP server for its prompt; the
/// message starts with the typed line. The error is a text for the user.
pub async fn message(
    catalog: &Catalog,
    skill_tools: &SkillTools,
    call: &Invocation,
) -> Result<Message, String> {
    if let Some(prompt) = prompt_message(catalog, call).await {
        return prompt;
    }
    let expansion = catalog.expand(call).map_err(|e| e.to_string())?;
    Ok(expanded_message(skill_tools, call, &expansion).await)
}

async fn expanded_message(
    skill_tools: &SkillTools,
    call: &Invocation,
    expansion: &Expansion,
) -> Message {
    let (results, mut warnings) = tool_results(skill_tools, expansion).await;
    warnings.splice(0..0, expansion.warnings.iter().cloned());
    Message {
        text: call.message(&expansion.render(&results)),
        first_line: expansion.first_line(),
        warnings,
    }
}

/// `exec --skill id [--params params] task`. An open skill has no parameters.
fn skill_call(
    catalog: &Catalog,
    id: &str,
    params: Option<&str>,
    task: &str,
) -> Result<(Invocation, Expansion), String> {
    let Some(skill) = catalog.skill(id) else {
        return Err(ExpandError::Unknown(id.to_owned()).to_string());
    };
    if skill.source.is_open() && params.is_some() {
        return Err(text::skill_takes_no_params(id));
    }
    let call = Invocation {
        name: id.to_owned(),
        args: format!("{} -- {}", params.unwrap_or_default(), task.trim()),
    };
    // With --params only the transcript needs the combined line.
    let expansion = match params {
        Some(_) => catalog.expand_workmate_skill(skill, task, params),
        None => catalog.expand(&call),
    }
    .map_err(|e| e.to_string())?;
    Ok((call, expansion))
}

/// The task of `exec`: with `--skill ID [--params P]` the invocation `/ID P -- task`; a task
/// that starts with `/name` of a workmate command or skill is expanded, `/init`, `/review` and
/// `/commit` become their instruction; anything else is sent as it is. The error is shown and
/// nothing is sent.
pub async fn exec_task(
    catalog: &Catalog,
    skill_tools: &SkillTools,
    task: &str,
    skill: Option<(&str, Option<&str>)>,
) -> Result<(String, Vec<String>), String> {
    let message = match skill {
        Some((id, params)) => {
            let (call, expansion) = skill_call(catalog, id, params, task)?;
            expanded_message(skill_tools, &call, &expansion).await
        }
        None => match naparnik_core::slash::parse_with(task, catalog) {
            Some(naparnik_core::slash::Command::Workmate(call)) => {
                message(catalog, skill_tools, &call).await?
            }
            Some(naparnik_core::slash::Command::Prompt(message)) => {
                return Ok((message, Vec::new()));
            }
            _ => return Ok((task.to_owned(), Vec::new())),
        },
    };
    Ok((message.text, message.warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_are_refused_for_an_agent_skill() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".agents/skills/a");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "---\ndescription: d\n---\nbody").unwrap();
        let locations = Locations {
            project: tmp.path().to_owned(),
            ..Locations::default()
        };
        let options = LoadOptions {
            enabled: true,
            project_trusted: true,
            ..LoadOptions::default()
        };
        let catalog = Catalog::load(&locations, options);
        let refused = skill_call(&catalog, "a", Some("x=1"), "task");
        assert_eq!(refused, Err(text::skill_takes_no_params("a")));
        let sent = skill_call(&catalog, "a", None, "task").map(|(call, _)| call.args);
        assert_eq!(sent, Ok(" -- task".to_owned()));
    }
}
