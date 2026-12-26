//! The report about the commands of an agent and the work of a code agent, for the model and for
//! the screen.

use std::path::Path;

use naparnik_tools::worktree::{Change, Ignored};

use super::runner::Ran;
use super::workspace::{Saved, Work};
use super::{list, model_text, text};

/// Commands named in the report: the last ones.
const COMMANDS: usize = 30;

/// `src/a.rs +3 -1`.
fn change(file: &Change) -> String {
    match (file.added, file.removed) {
        (Some(added), Some(removed)) => format!("{} +{added} -{removed}", file.path),
        _ => format!("{} (binary)", file.path),
    }
}

/// The last commands as `line` puts them, after `more` with the number of those left out.
fn lines(ran: &[Ran], more: fn(usize) -> String, line: fn(&Ran) -> String) -> Vec<String> {
    let skipped = ran.len().saturating_sub(COMMANDS);
    let more = (skipped > 0).then(|| more(skipped));
    more.into_iter()
        .chain(ran.iter().skip(skipped).map(line))
        .collect()
}

pub(super) fn for_model(ran: &[Ran]) -> Vec<String> {
    lines(ran, model_text::more_commands, model_text::command)
}

pub(super) fn for_screen(ran: &[Ran]) -> Vec<String> {
    lines(ran, text::more_commands, text::command)
}

/// The same paths in the same order when the patch is made and when it is applied.
pub(super) fn ignored(
    report: &Ignored,
    moves: fn(&str) -> String,
    unchecked: fn(&str) -> String,
    copies: fn(&str) -> String,
    kept: fn(&Path) -> String,
) -> String {
    let mut lines = vec![String::new()];
    if !report.moves.is_empty() {
        let pairs = report
            .moves
            .iter()
            .map(|(from, to)| format!("{from} -> {to}"));
        lines.push(moves(&list(&pairs.collect::<Vec<_>>())));
    }
    if !report.unchecked.is_empty() {
        lines.push(unchecked(&list(&report.unchecked)));
    }
    if let Some(root) = &report.kept {
        lines.push(kept(root));
    }
    if !report.copies.is_empty() {
        lines.push(copies(&list(&report.copies)));
    }
    lines.join("\n")
}

impl Work {
    fn changes(&self) -> Vec<String> {
        self.files.iter().map(change).collect()
    }

    /// Code was changed and no command really ran.
    fn untested(&self, ran: &[Ran]) -> bool {
        !self.files.is_empty() && ran.iter().all(|ran| ran.exit.is_none())
    }

    pub(super) fn for_model(&self, ran: &[Ran]) -> String {
        let mut lines = Vec::new();
        match &self.patch {
            Saved::Empty if self.submodules.is_empty() => {
                lines.push(model_text::NO_CHANGES.to_owned());
            }
            Saved::Empty => lines.push(model_text::ONLY_SUBMODULES.to_owned()),
            Saved::Patch(record) => {
                lines.push(model_text::changed(&self.changes()));
                lines.push(model_text::patch(record));
            }
            Saved::Failed(why, copy, project) => {
                lines.push(model_text::patch_failed(&why.to_string(), copy, project));
            }
        }
        if !self.submodules.is_empty() {
            lines.push(model_text::submodules(&self.submodules));
        }
        if !self.litter.is_empty() {
            lines.push(model_text::litter(&self.litter));
        }
        lines.extend(self.overlaps.iter().map(|(a, f)| model_text::overlap(a, f)));
        lines.extend(for_model(ran));
        if self.untested(ran) {
            lines.push(model_text::NO_COMMANDS.to_owned());
        }
        if self.untracked.0 > 0 {
            lines.push(model_text::untracked(self.untracked.0, &self.untracked.1));
        }
        lines.join("\n")
    }

    /// The end of the outcome line.
    pub(super) fn outcome(&self) -> String {
        match &self.patch {
            Saved::Empty if self.submodules.is_empty() => text::NO_CHANGES.to_owned(),
            Saved::Empty => text::ONLY_SUBMODULES.to_owned(),
            Saved::Patch(record) => text::changed(self.files.len(), &record.agent),
            // For a failed call the screen shows only this line.
            Saved::Failed(why, copy, project) => {
                format!(", {}", text::patch_failed(why, copy, project))
            }
        }
    }

    pub(super) fn for_screen(&self, ran: &[Ran]) -> String {
        let mut lines = Vec::new();
        if let Saved::Patch(record) = &self.patch {
            lines.push(text::files(&self.changes()));
            lines.push(text::patch(record));
        }
        if !self.submodules.is_empty() {
            lines.push(text::submodules(&self.submodules));
        }
        if !self.litter.is_empty() {
            lines.push(text::litter(&self.litter));
        }
        lines.extend(self.overlaps.iter().map(|(a, f)| text::overlap(a, f)));
        lines.extend(for_screen(ran));
        if self.untested(ran) {
            lines.push(text::NO_COMMANDS.to_owned());
        }
        if self.untracked.0 > 0 {
            lines.push(text::untracked(self.untracked.0, &self.untracked.1));
        }
        lines.join("\n")
    }
}
