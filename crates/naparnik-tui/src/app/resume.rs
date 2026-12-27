//! The `/resume` list: the sessions of the project, one per line. Typing filters them by title
//! and first message, also with the keyboard left in the other layout; Up/Down move the
//! highlight, Enter resumes the highlighted one, Esc closes the list. Del asks in the list
//! whether to delete it (only `y` does), Ctrl+A puts it into the archive: letters are the search.
//! The question takes the place of the list, so that a low screen shows it too; a session being
//! deleted is marked and takes no action (`removal.rs`).
//! `/memory` shows the rule
//! files in the same list ([`ResumeList::rules`]), without the search: its keys are those of the
//! `/rewind` list ([`move_selection`]). Like the approval dialog it has the keyboard while it is
//! open.

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::display::sanitize;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::lines::truncate;
use super::tools::ToolActivity;
use super::trust::TrustDialog;
use super::{App, AppEffect};
use crate::host::{HostReply, ResumeEntry, RuleEntry};
use crate::text;
use crate::theme::Theme;

impl App {
    pub(super) fn on_host(&mut self, reply: HostReply, fx: &mut Vec<AppEffect>) {
        self.host_answered();
        match reply {
            HostReply::Text(t) => {
                // `/mcp` may have connected a server.
                self.refresh_offers();
                self.note_text(&t, fx);
            }
            HostReply::OffersChanged => self.refresh_offers(),
            HostReply::Prompt { id, end } => self.prompt_answer(id, end, fx),
            HostReply::Config(answer) => self.config_answer(answer, fx),
            HostReply::Trust { question, current } => {
                self.trust = Some(TrustDialog::in_session(&question, current));
            }
            HostReply::FilesForMessage(reply) => self.file_reply(reply, fx),
            HostReply::Copied(copied) => self.copied(copied, fx),
            HostReply::CopiedLast { copied, warning } => {
                self.copied_last(copied, warning.as_deref(), fx);
            }
            HostReply::Files(index) => self.input.set_file_index(index),
            HostReply::SkillResults {
                id,
                results,
                warnings,
            } => self.skill_results(id, &results, &warnings, fx),
            HostReply::Error(e) => {
                self.note(&format!("{}: {e}", text::ERROR), self.theme.error(), fx);
            }
            HostReply::SignInEnded(end) => self.sign_in_ended(&end, fx),
            HostReply::SignOutEnded { server, end } => {
                self.signed_out(&server);
                self.show_sign_in_result(&end, fx);
            }
            HostReply::RewindList(entries) => self.rewind_list(entries, fx),
            HostReply::RewindOffer(offer) => self.rewind_offer(offer, fx),
            HostReply::RuleFiles { report, files } => self.rule_files(&report, files, fx),
            HostReply::Diff { patch, untracked } => self.open_diff(&patch, &untracked, fx),
            HostReply::Forked { entry, note } => self.forked(entry, &note, fx),
            HostReply::SessionGone { path, note } => self.session_gone(&path, &note, fx),
            HostReply::SessionKept { path, why } => self.session_kept(&path, &why, fx),
            HostReply::ResumeList(entries) => {
                let pick = self.resume_pick.take();
                // Asked for before a turn began: switching sessions under a turn is not offered.
                if self.is_occupied() {
                    self.note(text::BUSY, self.theme.dim(), fx);
                    return;
                }
                if entries.is_empty() {
                    self.note(text::RESUME_NONE, self.theme.dim(), fx);
                    return;
                }
                match pick {
                    None => {
                        self.resume = Some(ResumeList {
                            entries,
                            selected: 0,
                            rules: false,
                            filter: String::new(),
                            deleting: false,
                        });
                    }
                    Some(number) => {
                        let chosen = number
                            .trim()
                            .parse::<usize>()
                            .ok()
                            .and_then(|n| n.checked_sub(1))
                            .and_then(|i| entries.get(i));
                        match chosen {
                            Some(entry) => self.resume_session(entry.clone(), fx),
                            None => self.note(
                                &format!("{} {}", text::RESUME_BAD_NUMBER, number.trim()),
                                self.theme.warning(),
                                fx,
                            ),
                        }
                    }
                }
            }
        }
    }

    /// `/memory`: the report stays in the history, the list is open until a file is chosen.
    fn rule_files(&mut self, report: &str, files: Vec<RuleEntry>, fx: &mut Vec<AppEffect>) {
        self.note_text(report, fx);
        if files.is_empty() || self.turn.is_some() {
            return;
        }
        let entry = |file: RuleEntry| ResumeEntry {
            session_id: String::new(),
            path: file.path,
            label: file.label,
            search: String::new(),
        };
        self.resume = Some(ResumeList {
            entries: files.into_iter().map(entry).collect(),
            selected: 0,
            filter: String::new(),
            rules: true,
            deleting: false,
        });
    }

    /// The rule file chosen in the list opens in the external editor: the file itself, not a copy.
    pub(super) fn open_rules(&mut self, path: &Path, fx: &mut Vec<AppEffect>) {
        self.resume = None;
        let line = format!("{} {}", text::RULES_PATH, path.display());
        self.note(&line, self.theme.dim(), fx);
        fx.push(AppEffect::EditFile(path.to_path_buf()));
    }

    /// Ends the loop for `entry`: nothing of this session's turn, dialogs or conversation is
    /// left for the next one (the app is reused after the switch).
    pub(super) fn resume_session(&mut self, entry: ResumeEntry, fx: &mut Vec<AppEffect>) {
        self.stop_waiting(fx);
        self.turn = None;
        self.stream = None;
        self.tools = ToolActivity::default();
        self.plan = None;
        self.approval = None;
        self.resume = None;
        self.rewind.close();
        self.diff = None;
        self.trust = None;
        self.resume_pick = None;
        self.conversation = None;
        self.quit_armed = None;
        self.status.turn_tokens = 0;
        self.status.context_percent = None;
        fx.push(AppEffect::Resume(entry));
    }
}

/// Sessions shown at once; the window follows the highlight.
pub const RESUME_ROWS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeList {
    pub entries: Vec<ResumeEntry>,
    /// The highlighted one among those the filter leaves.
    pub selected: usize,
    /// The entries are rule files (`/memory`), not sessions.
    pub rules: bool,
    /// What was typed.
    pub filter: String,
    /// The question whether to delete the highlighted session is open.
    pub deleting: bool,
}

/// What a key did in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Picked {
    Open,
    Closed,
    Chosen(ResumeEntry),
    /// The session of this journal is to be deleted (asked and answered), or archived.
    Delete(PathBuf),
    Archive(PathBuf),
}

impl ResumeList {
    /// The entries the filter leaves, each with its number in the whole list (from 0).
    fn found(&self) -> Vec<(usize, &ResumeEntry)> {
        let numbered = self.entries.iter().enumerate();
        numbered
            .filter(|(_, entry)| matches(&entry.search, &self.filter))
            .collect()
    }

    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> Picked {
        if self.rules {
            return match move_selection(key, &mut self.selected, self.entries.len()) {
                Move::Stay => Picked::Open,
                Move::Close => Picked::Closed,
                Move::Choose => self
                    .entries
                    .get(self.selected)
                    .cloned()
                    .map_or(Picked::Closed, Picked::Chosen),
            };
        }
        if self.deleting {
            return self.answer(key);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => Picked::Closed,
            KeyCode::Enter => {
                let chosen = self.found().get(self.selected).map(|(_, e)| (*e).clone());
                chosen.map_or(Picked::Open, Picked::Chosen)
            }
            KeyCode::Delete => {
                self.deleting = self.highlighted().is_some();
                Picked::Open
            }
            KeyCode::Char('a') if ctrl => self.highlighted().map_or(Picked::Open, Picked::Archive),
            _ => {
                self.move_or_type(key);
                Picked::Open
            }
        }
    }

    /// The journal of the highlighted session. It names the row: two rows may have one id (a
    /// journal copied by hand).
    fn highlighted(&self) -> Option<PathBuf> {
        let found = self.found();
        found.get(self.selected).map(|(_, e)| e.path.clone())
    }

    /// Enter, Del and Ctrl+A do nothing on a session that is being deleted.
    pub(crate) fn held_back(&self, key: KeyEvent, removing: &[PathBuf]) -> bool {
        let acts = match key.code {
            KeyCode::Enter | KeyCode::Delete => true,
            KeyCode::Char('a') => key.modifiers.contains(KeyModifiers::CONTROL),
            _ => false,
        };
        acts && self
            .highlighted()
            .is_some_and(|path| removing.contains(&path))
    }

    /// A key while the question is open: `y` deletes, `n` and Esc do not, the rest is ignored.
    fn answer(&mut self, key: KeyEvent) -> Picked {
        match crate::input::answer_key(key).code {
            KeyCode::Char('y' | 'Y') => {
                self.deleting = false;
                self.highlighted().map_or(Picked::Open, Picked::Delete)
            }
            KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                self.deleting = false;
                Picked::Open
            }
            _ => Picked::Open,
        }
    }

    /// Takes the session out of the list; returns how many are left. The highlight stays on its
    /// session.
    pub(super) fn remove(&mut self, path: &Path) -> usize {
        let asked = self.highlighted();
        self.entries.retain(|e| e.path != path);
        let found = self.found();
        let same = found
            .iter()
            .position(|(_, e)| asked.as_ref() == Some(&e.path));
        let last = found.len().saturating_sub(1);
        self.selected = same.unwrap_or_else(|| self.selected.min(last));
        // The question was about the highlighted one: it does not pass to another session.
        self.deleting &= asked == self.highlighted();
        self.entries.len()
    }

    fn move_or_type(&mut self, key: KeyEvent) {
        let last = self.found().len().saturating_sub(1);
        let chord = key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        match key.code {
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => self.selected = (self.selected + 1).min(last),
            KeyCode::Home => self.selected = 0,
            KeyCode::End => self.selected = last,
            KeyCode::Backspace => {
                self.filter.pop();
                self.selected = 0;
            }
            KeyCode::Char(c) if !chord => {
                self.filter.push(c);
                self.selected = 0;
            }
            _ => {}
        }
    }

    /// The title, what was typed and the visible window of the list at `width`; or the open
    /// question. The sessions of `removing` are marked.
    pub(crate) fn lines(
        &self,
        width: u16,
        theme: Theme,
        removing: &[PathBuf],
    ) -> Vec<Line<'static>> {
        if self.deleting {
            let question = self.question(theme).into_iter();
            return question.map(|line| truncate(line, width)).collect();
        }
        let row = |(n, entry): &(usize, &ResumeEntry)| {
            let label = sanitize(&entry.label);
            let busy = removing.contains(&entry.path);
            let mark = if busy { text::RESUME_REMOVING } else { "" };
            format!("{}. {mark}{label}", n + 1)
        };
        let rows: Vec<String> = self.found().iter().map(row).collect();
        let (title, keys) = if self.rules {
            (text::RULES_TITLE, text::RULES_KEYS)
        } else {
            (text::RESUME_TITLE, text::RESUME_KEYS)
        };
        let mut out = vec![Line::from(Span::styled(title, theme.bold()))];
        if !self.filter.is_empty() {
            let typed = format!("{} {}", text::RESUME_SEARCH, sanitize(&self.filter));
            out.push(Line::from(Span::styled(typed, theme.accent())));
        }
        if rows.is_empty() {
            let none = Span::styled(text::RESUME_NO_MATCH, theme.dim());
            out.push(Line::from(none));
        }
        out.extend(pick_rows(&rows, self.selected, theme));
        out.extend(self.footer(keys, theme));
        out.into_iter().map(|line| truncate(line, width)).collect()
    }

    /// The keys under the list.
    fn footer(&self, keys: &'static str, theme: Theme) -> Vec<Line<'static>> {
        let dim = |line: &'static str| Line::from(Span::styled(line, theme.dim()));
        if self.rules {
            return vec![dim(keys)];
        }
        vec![dim(keys), dim(text::RESUME_MANAGE_KEYS)]
    }

    /// The question about the highlighted session, the most needed first: a low screen shows
    /// only the first lines.
    fn question(&self, theme: Theme) -> Vec<Line<'static>> {
        let found = self.found();
        let Some((n, entry)) = found.get(self.selected) else {
            return Vec::new();
        };
        let ask = format!(
            "{} {}{}",
            text::RESUME_DELETE_ASK,
            n + 1,
            text::RESUME_DELETE_ANSWERS
        );
        let label = sanitize(&entry.label).into_owned();
        vec![
            Line::from(Span::styled(ask, theme.accent())),
            Line::from(Span::styled(text::RESUME_DELETE_WITH, theme.accent())),
            Line::from(label),
            Line::from(Span::styled(text::RESUME_DELETE_HISTORY, theme.dim())),
        ]
    }
}

/// What a key means in a list with a highlight.
pub(super) enum Move {
    Stay,
    Close,
    Choose,
}

/// Moves the highlight of a list of `count` rows.
pub(super) fn move_selection(key: KeyEvent, selected: &mut usize, count: usize) -> Move {
    let last = count.saturating_sub(1);
    match crate::input::answer_key(key).code {
        KeyCode::Esc => return Move::Close,
        KeyCode::Enter => return Move::Choose,
        KeyCode::Up | KeyCode::Char('k') => *selected = selected.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => *selected = (*selected + 1).min(last),
        KeyCode::Home => *selected = 0,
        KeyCode::End => *selected = last,
        _ => {}
    }
    Move::Stay
}

/// The rows shown at once ([`RESUME_ROWS`]), the highlighted one marked.
pub(super) fn pick_rows(rows: &[String], selected: usize, theme: Theme) -> Vec<Line<'static>> {
    let start = selected
        .saturating_sub(RESUME_ROWS - 1)
        .min(rows.len().saturating_sub(RESUME_ROWS));
    let shown = rows.iter().enumerate().skip(start).take(RESUME_ROWS);
    shown
        .map(|(n, row)| {
            let (marker, style) = if n == selected {
                ("› ", theme.accent().patch(theme.bold()))
            } else {
                ("  ", Style::new())
            };
            Line::from(vec![
                Span::styled(marker, style),
                Span::styled(row.clone(), style),
            ])
        })
        .collect()
}

/// The keys of the Russian letters that carry punctuation in the Latin layout.
const PUNCTUATION_KEYS: [(char, char); 7] = [
    ('х', '['),
    ('ъ', ']'),
    ('ж', ';'),
    ('э', '\''),
    ('б', ','),
    ('ю', '.'),
    ('ё', '`'),
];

/// The character on the same key of the Latin layout.
fn latin(c: char) -> char {
    let punctuation = || PUNCTUATION_KEYS.iter().find(|(r, _)| *r == c).map(|p| p.1);
    crate::input::latin_of_russian_key(c)
        .or_else(punctuation)
        .unwrap_or(c)
}

/// The character on the same key of the Russian layout.
fn russian(c: char) -> char {
    let punctuation = || PUNCTUATION_KEYS.iter().find(|(_, l)| *l == c).map(|p| p.0);
    ('а'..='я')
        .find(|r| crate::input::latin_of_russian_key(*r) == Some(c))
        .or_else(punctuation)
        .unwrap_or(c)
}

/// `query` is in `text` (whatever the case), as typed or as the same keys of the other layout.
fn matches(text: &str, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let text = text.to_lowercase();
    let query = query.to_lowercase();
    text.contains(&query)
        || text.contains(&query.chars().map(latin).collect::<String>())
        || text.contains(&query.chars().map(russian).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filter_takes_either_layout_and_any_case() {
        let title = "Разбор формы заказа\nпочему падает push в git";
        for query in [
            "",
            "форм",
            "ФОРМЫ З",
            "push",
            "GIT",
            "gjxtve",
            "пше",
            "згыр",
        ] {
            // "gjxtve" is "почему" and "згыр" is "push" in the other layout; "пше" is "git".
            assert!(matches(title, query), "{query}");
        }
        for query in ["отчёт", "pull", "qqq"] {
            assert!(!matches(title, query), "{query}");
        }
        // The keys with punctuation: "добавь" typed with the Latin layout on.
        assert!(matches("добавь реквизит", "lj,fdm"));
        assert!(matches("bug [1]", "игп х1ъ"));
    }
}
