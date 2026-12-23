//! The hooks of a session (`[[hooks]]`) and their list for `/hooks` and `naparnik doctor`.

use std::fmt::Write as _;
use std::sync::Arc;

use naparnik_core::config::{CheckOrigin, OnError};
use naparnik_core::display::sanitize;
use naparnik_tools::{HookState, HookTrust, Hooks};

use crate::context::Context;
use crate::text;

/// The hooks of the settings; project hooks only in a trusted project, with its pinned files.
pub fn of_session(ctx: &Context, session_id: &str) -> Arc<Hooks> {
    let config = &ctx.config;
    let trust = HookTrust {
        root: config.project_root.clone(),
        trusted: config.project_trusted,
        settings_changed: config.trust_change.is_some(),
        files: config.trusted_files.clone(),
    };
    Arc::new(Hooks::new(&config.settings.hooks, trust, session_id))
}

/// One line per hook: event, tool and command, where it is defined, whether it runs now.
pub fn status_text(hooks: &Hooks) -> String {
    let states = hooks.states();
    if states.is_empty() {
        return text::HOOKS_NONE.to_owned();
    }
    let mut out = text::HOOKS.to_owned();
    for (hook, state) in states {
        let source = match hook.origin {
            CheckOrigin::User => text::MCP_SOURCE_USER,
            CheckOrigin::Project => text::MCP_SOURCE_PROJECT,
        };
        let state = match state {
            HookState::Active => text::HOOK_ACTIVE.to_owned(),
            HookState::Untrusted => text::HOOK_UNTRUSTED.to_owned(),
            HookState::FileChanged(file) => {
                text::hook_file_changed(&file, hook.on_error == OnError::Deny)
            }
        };
        // One line whatever the settings hold.
        let line = format!("{} ({source}): {state}", hook.describe());
        let _ = write!(out, "\n  {}", sanitize(&line).replace('\n', "\\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECT: &str = "[[hooks]]\nevent = \"before_tool\"\ntool = \"edit_file\"\n\
                           command = [\"node\", \"guard.mjs\"]\non_error = \"deny\"\n";

    #[test]
    fn the_list_says_where_a_hook_is_from_and_why_it_does_not_run() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        assert_eq!(status_text(&of_session(&ctx, "s")), text::HOOKS_NONE);

        let user = ctx.dirs.user_config_file();
        std::fs::create_dir_all(user.parent().unwrap()).unwrap();
        std::fs::write(
            &user,
            "[[hooks]]\nevent = \"turn_end\"\ncommand = [\"beep\", \"a\\nb\"]\n",
        )
        .unwrap();
        let project = naparnik_core::config::project_config_file(&ctx.cwd);
        std::fs::create_dir_all(project.parent().unwrap()).unwrap();
        std::fs::write(&project, PROJECT).unwrap();
        let guard = ctx.cwd.join("guard.mjs");
        std::fs::write(&guard, "1").unwrap();
        ctx.reload().unwrap();
        let list = |state: &str| {
            format!(
                "{}\n  turn_end: beep a\\nb (настройки пользователя): работает\n  \
                 before_tool edit_file: node guard.mjs (настройки проекта): {state}",
                text::HOOKS
            )
        };
        assert_eq!(
            status_text(&of_session(&ctx, "s")),
            list(text::HOOK_UNTRUSTED)
        );

        naparnik_core::config::save_trust(
            &user,
            &ctx.config.project_root,
            &ctx.config.project_pin,
            true,
        )
        .unwrap();
        ctx.reload().unwrap();
        let hooks = of_session(&ctx, "s");
        assert_eq!(status_text(&hooks), list(text::HOOK_ACTIVE));
        // The list is of now, not of the start of the session.
        std::fs::write(&guard, "2").unwrap();
        let changed = list(&text::hook_file_changed("guard.mjs", true));
        assert_eq!(status_text(&hooks), changed);
    }
}
