//! Outputs too long for one result: the result has the head and the tail, the whole stays in the
//! [`Background`] of the session or the agent, and `command_output` gives it in parts. The text
//! that stays is the one the result was cut from, decoded and cleaned the same way.

use naparnik_core::background::{Background, Job, NewOutput, PartAt};
use naparnik_core::tool::{ToolContext, truncate_middle_with};
use serde_json::Value;

use super::process::Finished;
use super::{clixml, decode_output, model_text};

/// Characters for our marker in a cut text, besides those the cut itself leaves for one.
const MARKER: usize = 100;
/// Characters for the line in front of a part.
const PART_HEAD: usize = 250;

/// The output of `new` as text, after a line about what was lost of it.
fn whole(new: &NewOutput) -> String {
    let text = if cfg!(windows) {
        clixml::to_text(&new.text)
    } else {
        new.text.clone()
    };
    if new.dropped > 0 {
        format!("{}\n{text}", model_text::output_dropped(new.dropped))
    } else {
        text
    }
}

/// `new` within `max` characters; if that takes a cut, the whole stays in `background`.
pub(super) fn fit(new: &NewOutput, max: usize, job: &Job, background: &Background) -> String {
    let text = whole(new);
    if text.chars().count() <= max {
        return text;
    }
    truncate_middle_with(&text, max.saturating_sub(MARKER), |omitted| {
        model_text::omitted_kept(omitted, background.keep(job, text.clone()))
    })
}

/// The output of the finished command `job`, longer than `max` characters, cut to them; the whole
/// stays in `background`.
pub(super) fn cut(finished: &Finished, max: usize, job: &Job, background: &Background) -> String {
    let id = background.keep(job, whole(&job.take_output()));
    let marker = |omitted| model_text::omitted_kept(omitted, id);
    let max = max.saturating_sub(MARKER);
    finished.output.render_with(max, decode_output, marker)
}

/// The part of the kept output `args.id` names that begins `at`; `None`: it names none.
pub(super) fn part(
    background: &Background,
    args: &Value,
    at: PartAt<'_>,
    ctx: &ToolContext,
) -> Option<String> {
    let id = u32::try_from(args.get("id")?.as_u64()?).ok()?;
    let max = ctx.limits.max_output_chars.saturating_sub(PART_HEAD);
    background.kept_part_at(id, at, max)
}

/// Where `args` ask a part to begin, or what is wrong with them.
pub(super) fn place(args: &Value) -> Result<PartAt<'_>, &'static str> {
    Ok(PartAt {
        offset: offset(args)?,
        search: search(args)?,
    })
}

fn offset(args: &Value) -> Result<Option<usize>, &'static str> {
    match args.get("offset") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let number = value.as_u64().and_then(|n| usize::try_from(n).ok());
            number.map(Some).ok_or(model_text::BAD_OFFSET)
        }
    }
}

fn search(args: &Value) -> Result<Option<&str>, &'static str> {
    match args.get("search") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let text = value.as_str().filter(|text| !text.is_empty());
            text.map(Some).ok_or(model_text::BAD_SEARCH)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use naparnik_core::background::OUTPUT_BYTES;

    use super::*;

    #[test]
    fn a_long_text_is_cut_and_stays_whole() {
        let background = Background::default();
        let job = Job::new("x", Instant::now());
        let max = 1000;
        job.push(&"а".repeat(max));
        let short = fit(&job.take_output(), max, &job, &background);
        assert_eq!(short, "а".repeat(max), "within the limit: as it is");
        assert_eq!(background.kept_part(1, max), None);

        let long = "б".repeat(5000);
        job.push(&long);
        let cut = fit(&job.take_output(), max, &job, &background);
        assert!(cut.chars().count() <= max, "{}", cut.chars().count());
        assert!(cut.contains("command_output with id 1 "), "{cut}");
        let part = background.kept_part(1, 5000).unwrap();
        assert_eq!(part.split_once('\n').unwrap().1, long);
    }

    /// What even the store of the command has lost is told in the first part.
    #[test]
    fn a_lost_beginning_is_told() {
        let background = Background::default();
        let job = Job::new("x", Instant::now());
        job.push(&"а".repeat(OUTPUT_BYTES));
        fit(&job.take_output(), 1000, &job, &background);
        let part = background.kept_part(1, 100).unwrap();
        let text = part.split_once('\n').unwrap().1;
        let told = format!("[{OUTPUT_BYTES} bytes of older output were dropped]\n");
        assert_eq!(text, told);
    }
}
