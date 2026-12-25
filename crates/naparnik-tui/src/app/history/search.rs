//! Literal search of the completed transcript already loaded for this session.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{Anchor, Block, Transcript};
use crate::app::{App, AppEffect, relabel};
use crate::markdown::source_row;
use crate::text;

#[derive(Debug)]
struct Hit {
    block: usize,
    start: usize,
    len: usize,
}

#[derive(Debug, Default)]
pub(super) struct Search {
    /// The selected match still owns the viewport rather than manual paging or tail-follow.
    pub(super) pinned: bool,
    start_block: usize,
    hits: Vec<Hit>,
    selected: usize,
    status: Status,
}

#[derive(Debug, Default, PartialEq, Eq)]
enum Status {
    #[default]
    Idle,
    Results,
    Unavailable,
}

impl Transcript {
    fn find(&mut self, query: &str) {
        let query = query.trim();
        if query.is_empty() {
            self.clear_search();
            return;
        }
        self.search.hits.clear();
        self.search.pinned = false;
        if !self.active {
            self.search.status = Status::Unavailable;
            return;
        }
        for (block, value) in self.blocks.iter().enumerate().skip(self.search.start_block) {
            let displayed;
            let source = match value {
                Block::Plain(line) => {
                    displayed = line
                        .spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect::<String>();
                    displayed.as_str()
                }
                Block::Markdown(markdown) => markdown.as_str(),
                // The header is not the conversation.
                Block::Header(_) => "",
            };
            self.search
                .hits
                .extend(source.match_indices(query).map(|(start, _)| Hit {
                    block,
                    start,
                    len: query.len(),
                }));
        }
        self.search.status = Status::Results;
        self.search.selected = self.search.hits.len().saturating_sub(1);
        self.point_at_hit();
    }

    pub(super) fn point_at_hit(&mut self) {
        let Some(hit) = self.search.hits.get(self.search.selected) else {
            return;
        };
        let offset = match &self.blocks[hit.block] {
            Block::Plain(_) | Block::Header(_) => hit.start,
            Block::Markdown(source) => self.markdown_hit_offset(source, hit),
        };
        self.search.pinned = true;
        self.set_top(Some(Anchor {
            block: hit.block,
            offset,
        }));
    }

    fn markdown_hit_offset(&self, source: &str, hit: &Hit) -> usize {
        let start = self
            .rows
            .partition_point(|row| row.anchor.block < hit.block);
        let end = self
            .rows
            .partition_point(|row| row.anchor.block <= hit.block);
        let rows = &self.rows[start..end];
        let index = source_row(source, hit.start..hit.start + hit.len, self.width);
        rows.get(index.min(rows.len().saturating_sub(1)))
            .map_or(0, |row| row.anchor.offset)
    }

    fn clear_search(&mut self) {
        self.search.hits.clear();
        self.search.pinned = false;
        self.search.status = Status::Idle;
        self.set_top(None);
    }

    fn step_search(&mut self, forward: bool) {
        let len = self.search.hits.len();
        if len > 0 {
            self.search.selected = if forward {
                (self.search.selected + 1) % len
            } else if self.search.selected == 0 {
                len - 1
            } else {
                self.search.selected - 1
            };
            self.point_at_hit();
        }
    }
}

impl App {
    /// Start a fresh search scope on actual session switches without deleting replay history.
    pub fn reset_transcript_search_scope(&mut self) {
        self.transcript.clear_search();
        self.transcript.search.start_block = self.transcript.blocks.len();
    }

    /// Completion can submit the selected command without the direct Enter shortcut.
    pub(in crate::app) fn submit_or_find(&mut self, message: String, effects: &mut Vec<AppEffect>) {
        if let Some(crate::app::Command::Find(query)) = self.parse(&message) {
            self.find_transcript(&query);
        } else {
            self.submit(message, effects);
        }
    }

    pub(in crate::app) fn find_transcript(&mut self, query: &str) {
        self.transcript.find(query);
    }

    pub(in crate::app) fn handle_find_key(&mut self, key: KeyEvent) -> bool {
        if self.input.is_popup_open() {
            return false;
        }
        if key.code == KeyCode::Enter
            && key.modifiers.is_empty()
            && let Some(crate::app::Command::Find(query)) = self.parse(self.input.text())
        {
            // Take a local search command before InputState can remember it.
            self.input.clear();
            self.find_transcript(&query);
            return true;
        }
        if self.transcript.search.status == Status::Idle {
            return false;
        }
        match (key.code, key.modifiers) {
            (KeyCode::F(3), KeyModifiers::NONE) => self.transcript.step_search(true),
            (KeyCode::F(3), KeyModifiers::SHIFT) => self.transcript.step_search(false),
            (KeyCode::Esc, KeyModifiers::NONE) if !self.is_busy() => self.transcript.clear_search(),
            _ => return false,
        }
        true
    }

    pub(in crate::app) fn search_status(&self) -> Option<String> {
        let search = &self.transcript.search;
        match search.status {
            Status::Idle => None,
            Status::Unavailable => Some(naparnik_core::slash::FIND_UNAVAILABLE.to_owned()),
            Status::Results if search.hits.is_empty() => Some(text::FIND_NO_MATCHES.to_owned()),
            Status::Results => Some(format!(
                "{} {}/{} · {}",
                text::FIND_LABEL,
                search.selected + 1,
                search.hits.len(),
                relabel(&self.keys, text::FIND_KEYS)
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use naparnik_core::config::PermissionMode;
    use naparnik_core::protocol::{Event, Op};

    use super::*;
    use crate::app::lines::plain;
    use crate::app::{AppInput, AppOptions};
    use crate::input::CommandInfo;

    fn app() -> App {
        let mut app = App::new(AppOptions {
            width: 50,
            height: 12,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        app.set_adaptive_screen(true);
        app
    }

    fn press(code: KeyCode, modifiers: KeyModifiers, at: Instant) -> AppInput {
        AppInput::Key(KeyEvent::new(code, modifiers), at)
    }

    #[test]
    fn local_search_preserves_input_and_transcript_after_resize() {
        let mut app = app();
        app.append_transcript_text("первая строка Жёлтый\nещё строка\nпоследняя строка Жёлтый");
        let before = app.transcript().map(plain).collect::<Vec<_>>();
        let at = Instant::now();
        app.input.set_text("/find Жёлтый");
        assert!(
            app.handle(press(KeyCode::Enter, KeyModifiers::NONE, at))
                .is_empty()
        );
        assert_eq!(app.transcript.search.hits.len(), 2);
        assert_eq!(app.transcript.search.selected, 1);
        assert!(app.input.history().is_empty());
        assert_eq!(app.transcript().map(plain).collect::<Vec<_>>(), before);

        app.input.set_text("typed draft");
        app.handle(AppInput::Resize(19, 12));
        app.handle(press(
            KeyCode::F(3),
            KeyModifiers::SHIFT,
            at + Duration::from_millis(100),
        ));
        assert_eq!(app.transcript.search.selected, 0);
        let anchor = app.transcript.top.expect("selected match");
        assert_eq!(anchor.offset, "первая строка ".len());
        assert_eq!(anchor.block, 0);
        assert_eq!(app.input.text(), "typed draft");
        app.handle(press(
            KeyCode::Esc,
            KeyModifiers::NONE,
            at + Duration::from_millis(200),
        ));
        assert!(app.transcript.top.is_none());
        assert_eq!(app.input.text(), "typed draft");
    }

    #[test]
    fn resize_only_reanchors_when_search_still_owns_the_viewport() {
        let mut app = app();
        app.append_transcript_text(&format!(
            "prefix needle suffix\n{}",
            ["later output"; 20].join("\n")
        ));
        app.find_transcript("needle");
        let original = app.transcript.top;
        assert!(original.is_some());
        app.handle(AppInput::Resize(24, 12));
        assert_eq!(app.transcript.top, original);

        // Manual paging releases the viewport, without losing the local hit list.
        app.transcript.scroll(8, 8);
        let paged = app.transcript.top;
        assert_ne!(paged, original);
        app.handle(AppInput::Resize(32, 12));
        assert_eq!(app.transcript.top, paged);

        for _ in 0..4 {
            app.transcript.scroll(8, 8);
        }
        assert!(app.transcript.top.is_none());
        app.handle(AppInput::Resize(27, 12));
        assert!(app.transcript.top.is_none());

        // F3 can take ownership again, with no change to the input or its history.
        app.input.set_text("unsent");
        assert!(
            app.handle(press(KeyCode::F(3), KeyModifiers::NONE, Instant::now()))
                .is_empty()
        );
        assert_eq!(app.transcript.top, original);
        app.follow_transcript_tail();
        app.handle(AppInput::Resize(29, 12));
        assert!(app.transcript.top.is_none());
        assert_eq!(app.input.text(), "unsent");
        assert!(app.input.history().is_empty());
    }

    fn move_into_command(app: &mut App, cursor: usize) {
        while app.input.cursor() > cursor {
            app.input
                .handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        }
        assert_eq!(app.input.cursor(), cursor);
        assert!(app.input.is_popup_open());
    }

    #[test]
    fn completing_find_from_inside_command_never_remembers_or_sends_query() {
        let mut app = app();
        app.append_transcript_text("loaded text");
        app.handle(AppInput::Engine(Event::TurnStarted));
        let before = app.transcript().map(plain).collect::<Vec<_>>();
        app.input.set_text("/find private-query");
        move_into_command(&mut app, 4);
        let effects = app.handle(press(KeyCode::Enter, KeyModifiers::NONE, Instant::now()));
        assert!(effects.is_empty());
        assert!(app.input.history().is_empty());
        assert!(app.input.is_empty());
        assert!(app.search_status().is_some());
        assert_eq!(app.transcript().map(plain).collect::<Vec<_>>(), before);
    }

    #[test]
    fn choosing_the_neighboring_command_keeps_normal_input_history() {
        let mut app = app();
        app.input.set_commands(vec![
            CommandInfo::new("find", ""),
            CommandInfo::new("status", ""),
        ]);
        app.input.set_text("/find all");
        move_into_command(&mut app, 1);
        app.input
            .handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        let effects = app.handle(press(KeyCode::Enter, KeyModifiers::NONE, Instant::now()));
        assert_eq!(app.input.history(), ["/status all"]);
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                AppEffect::Host(crate::host::HostRequest::Status(_))
            ))
        );
    }

    #[test]
    fn prior_session_is_outside_search_and_busy_escape_still_interrupts() {
        let mut app = app();
        app.append_transcript_text("private from previous session");
        app.reset_transcript_search_scope();
        app.append_transcript_text("current session record");
        app.find_transcript("private");
        assert!(app.transcript.search.hits.is_empty());
        app.find_transcript("current");
        assert_eq!(app.transcript.search.hits.len(), 1);
        app.handle(AppInput::Engine(Event::TurnStarted));
        let effects = app.handle(press(KeyCode::Esc, KeyModifiers::NONE, Instant::now()));
        assert!(effects.contains(&AppEffect::SendOp(Op::Interrupt)));
        assert!(app.search_status().is_some());
    }

    #[test]
    fn repeated_markdown_paragraphs_stay_distinct_after_reflow() {
        repeated_paragraphs("needle\n\nneedle");
        repeated_paragraphs("**needle** then a long first paragraph\n\n*needle* at the end");
    }

    fn repeated_paragraphs(text: &str) {
        let mut app = app();
        app.handle(AppInput::Engine(Event::AssistantMessage {
            uuid: "synthetic".to_owned(),
            text: text.to_owned(),
            tool_calls: Vec::new(),
            perhaps_cut: false,
        }));
        app.find_transcript("needle");
        let at = Instant::now();
        for (index, width) in [18, 32].into_iter().enumerate() {
            app.handle(AppInput::Resize(width, 12));
            let anchors: Vec<_> = app
                .transcript
                .rows
                .iter()
                .filter(|row| plain(&row.line).contains("needle"))
                .map(|row| row.anchor)
                .collect();
            assert_eq!(anchors.len(), 2);
            assert_eq!(app.transcript.top, Some(anchors[1]));
            let step = at + Duration::from_millis(300 * index as u64);
            app.handle(press(KeyCode::F(3), KeyModifiers::NONE, step));
            assert_eq!(app.transcript.top, Some(anchors[0]));
            app.handle(press(
                KeyCode::F(3),
                KeyModifiers::SHIFT,
                step + Duration::from_millis(100),
            ));
            assert_eq!(app.transcript.top, Some(anchors[1]));
        }
        assert!(app.input.history().is_empty());
    }

    #[test]
    fn table_search_uses_source_order_even_when_columns_wrap_out_of_order() {
        let mut app = app();
        app.handle(AppInput::Engine(Event::AssistantMessage {
            uuid: "synthetic".to_owned(),
            text: "| Left | Right |\n| --- | --- |\n| one two three four five six seven needle | needle |"
                .to_owned(),
            tool_calls: Vec::new(),
            perhaps_cut: false,
        }));
        app.find_transcript("needle");
        let at = Instant::now();
        for (index, width) in [24, 32].into_iter().enumerate() {
            app.handle(AppInput::Resize(width, 12));
            let right = app.transcript.top.expect("right cell match");
            let step = at + Duration::from_millis(300 * index as u64);
            app.handle(press(KeyCode::F(3), KeyModifiers::SHIFT, step));
            let left = app.transcript.top.expect("left cell match");
            assert!(left.offset > right.offset);
            app.handle(press(
                KeyCode::F(3),
                KeyModifiers::NONE,
                step + Duration::from_millis(100),
            ));
            assert_eq!(app.transcript.top, Some(right));
        }
        assert!(app.input.history().is_empty());
    }

    #[test]
    fn literal_markdown_hit_tracks_its_reflowed_row() {
        let mut app = app();
        app.handle(AppInput::Engine(Event::AssistantMessage {
            uuid: "synthetic".to_owned(),
            text: "intro words before **Unicode 東京** match".to_owned(),
            tool_calls: Vec::new(),
            perhaps_cut: false,
        }));
        app.find_transcript("東京");
        for width in [50, 22, 32] {
            app.handle(AppInput::Resize(width, 12));
            let anchor = app.transcript.top.expect("markdown match");
            let row = app
                .transcript
                .rows
                .iter()
                .rev()
                .find(|row| row.anchor <= anchor)
                .expect("matching row");
            assert!(plain(&row.line).contains("東京"));
        }
    }
}
