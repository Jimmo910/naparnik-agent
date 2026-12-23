//! The session options given before the subcommand act like those given after it.

pub(super) mod text;

use super::SessionArgs;

/// Adds `before`, the options given before the subcommand, to `after`, those of a command with a
/// session (`None`: it has none); the error is what to tell the user.
pub(super) fn merge(before: SessionArgs, after: Option<&mut SessionArgs>) -> Result<(), String> {
    match after {
        Some(after) => join(after, before).map_err(text::twice),
        None => match first_given(&before) {
            Some(option) => Err(text::without_session(option)),
            None => Ok(()),
        },
    }
}

/// The first option that is given, by its name. Every field is named, so that a new one is not
/// forgotten here.
fn first_given(args: &SessionArgs) -> Option<&'static str> {
    let SessionArgs {
        mode,
        cwd,
        trust_project,
        yolo,
        max_rounds,
        add_dir,
        worktree,
    } = args;
    [
        ("--mode", mode.is_some()),
        ("--cwd", cwd.is_some()),
        ("--trust-project", *trust_project),
        ("--yolo", *yolo),
        ("--max-rounds", max_rounds.is_some()),
        ("--add-dir", !add_dir.is_empty()),
        ("--worktree", worktree.is_some()),
    ]
    .into_iter()
    .find_map(|(option, is_given)| is_given.then_some(option))
}

/// Lists are joined, one value on either side or equal ones stand; the error is the name of an
/// option with two different values. Every field is named, so that a new one is not forgotten
/// here.
fn join(after: &mut SessionArgs, before: SessionArgs) -> Result<(), &'static str> {
    let SessionArgs {
        mode,
        cwd,
        trust_project,
        yolo,
        max_rounds,
        mut add_dir,
        worktree,
    } = before;
    one_value(&mut after.mode, mode, "--mode")?;
    one_value(&mut after.cwd, cwd, "--cwd")?;
    one_value(&mut after.max_rounds, max_rounds, "--max-rounds")?;
    one_value(&mut after.worktree, worktree, "--worktree")?;
    after.trust_project |= trust_project;
    after.yolo |= yolo;
    add_dir.append(&mut after.add_dir);
    after.add_dir = add_dir;
    Ok(())
}

/// `after` takes the value given `before` when it has none; `option`: two different ones.
fn one_value<T: PartialEq>(
    after: &mut Option<T>,
    before: Option<T>,
    option: &'static str,
) -> Result<(), &'static str> {
    if before.is_some() && after.is_some() && *after != before {
        return Err(option);
    }
    *after = after.take().or(before);
    Ok(())
}
