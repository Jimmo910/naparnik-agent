//! What happens around one sandboxed command after [`super::CommandSandbox::prepare`] wrapped
//! it: [`super::CommandSandbox::command_starts`] right before the spawn gives a
//! [`CommandWatch`], whose [`CommandWatch::finish`] after the command has ended gives what the
//! user and the model must know ([`SandboxNotice`]; bwrap: a git repository the command created
//! or changed whose settings run programs, [`super::bwrap::repo_watch`]).

use std::sync::Arc;

use super::CommandSandbox;

/// A message after a sandboxed command: for the model (English, appended to the tool result) and
/// for the screen (Russian, a warning).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxNotice {
    pub model: String,
    pub screen: String,
}

/// One sandboxed command between its start and its end. Dropped without [`Self::finish`] (a
/// future dropped while the command ran), it still ends the command for the backend; what it
/// would have said is lost then.
#[derive(Debug)]
pub struct CommandWatch {
    sandbox: Option<Arc<CommandSandbox>>,
}

impl CommandWatch {
    /// The command has ended: the backend's notice ([`super::SandboxBackend::command_ended`]).
    pub fn finish(mut self) -> Option<SandboxNotice> {
        let sandbox = self.sandbox.take()?;
        sandbox.command_ended()
    }
}

impl Drop for CommandWatch {
    fn drop(&mut self) {
        if let Some(sandbox) = self.sandbox.take() {
            let _ignored = sandbox.command_ended();
        }
    }
}

/// A background command, sandboxed or not, until this is dropped (after its
/// [`CommandWatch::finish`]).
#[derive(Debug)]
pub struct BackgroundWatch(Arc<CommandSandbox>);

impl Drop for BackgroundWatch {
    fn drop(&mut self) {
        self.0.backend.background(false);
    }
}

impl CommandSandbox {
    /// A command runs in the background from now on ([`super::SandboxBackend::background`]).
    pub fn background_starts(self: &Arc<Self>) -> BackgroundWatch {
        self.backend.background(true);
        BackgroundWatch(Arc::clone(self))
    }

    /// A command [`Self::prepare`] wrapped is about to start
    /// ([`super::SandboxBackend::command_starts`]); finish the watch when it has ended.
    pub fn command_starts(self: &Arc<Self>) -> CommandWatch {
        let _settled = self.settled();
        self.backend.command_starts(&self.policy());
        CommandWatch {
            sandbox: Some(Arc::clone(self)),
        }
    }

    fn command_ended(&self) -> Option<SandboxNotice> {
        let _settled = self.settled();
        self.backend.command_ended(&self.policy())
    }
}
