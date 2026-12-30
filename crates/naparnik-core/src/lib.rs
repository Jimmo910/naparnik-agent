//! Agent engine: settings and key lookup ([`config`]), the Op/Event protocol ([`protocol`]), the
//! server access trait ([`backend`]), terminal-safe text ([`display`]), dangerous commands ([`danger`]), the client tool contract ([`tool`]), the permission policy
//! with the path guard ([`permissions`]), the environment preamble ([`preamble`]), files with secrets ([`private_file`]), Naparnik's server tools as shown to the user
//! ([`server_tools`]), what MCP servers offer besides tools ([`server_offers`]), 1C project detection ([`onec`]), the Windows program lookup ([`winpath`]), the slash commands of the
//! interactive front ends ([`slash`]), the `/loop` scheduler ([`loops`]), background commands ([`background`]), the `.workmate` directories of the EDT
//! Naparnik plugin ([`workmate`]), the `/context` report ([`context_report`]), the copies of a project for `--worktree` ([`copies`]), the model's questions to the user ([`user_question`]), the hooks ([`hooks`]), the rule files of a running session ([`rules`]), how much a turn took of the key's limits ([`limit_growth`]), the proxy of the system ([`proxy`]) and the turn loop ([`engine`])
//! (`docs/ARCHITECTURE.md` §3.2).

pub mod backend;
pub mod background;
pub mod budget_file;
pub mod config;
pub mod context_report;
pub mod copies;
pub mod danger;
pub mod display;
pub mod engine;
pub mod hooks;
pub mod input_history;
pub mod limit_growth;
pub mod loops;
mod model_text;
pub mod names;
pub mod onec;
pub mod permissions;
pub mod preamble;
pub mod private_file;
mod prompts;
pub mod protocol;
pub mod proxy;
pub mod queue;
pub mod refusal;
pub mod rewind;
pub mod rules;
pub mod sandbox;
pub mod server_offers;
pub mod server_tools;
pub mod session;
pub mod slash;
mod text;
pub mod time;
pub mod tool;
pub mod user_question;
pub mod winpath;
pub mod workmate;

pub use naparnik_api::VERSION;
pub use prompts::{attached_file, named_files, repair_request, schema_task};
