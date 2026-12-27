//! Collecting, decoding and capping the merged output of a command.

use std::collections::VecDeque;

use naparnik_core::tool::truncate_middle_with;

use super::model_text;

/// Keeps the first and the last `cap` bytes of a stream; the middle is only counted.
///
/// Memory stays bounded however much a command prints (`yes`, a runaway log).
#[derive(Debug)]
pub(crate) struct OutputBuffer {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    cap: usize,
    /// Bytes dropped between `head` and `tail`.
    dropped_bytes: usize,
    /// Characters among them (UTF-8 lead bytes; approximate for other encodings).
    dropped_chars: usize,
}

impl OutputBuffer {
    /// A buffer that keeps enough bytes for `max_chars` characters on each side.
    pub(crate) fn for_chars(max_chars: usize) -> Self {
        Self::with_cap(max_chars.saturating_mul(4).max(64))
    }

    pub(crate) fn with_cap(cap: usize) -> Self {
        Self {
            head: Vec::new(),
            tail: VecDeque::new(),
            cap,
            dropped_bytes: 0,
            dropped_chars: 0,
        }
    }

    pub(crate) fn push(&mut self, mut chunk: &[u8]) {
        if self.head.len() < self.cap {
            let take = (self.cap - self.head.len()).min(chunk.len());
            self.head.extend_from_slice(&chunk[..take]);
            chunk = &chunk[take..];
        }
        self.tail.extend(chunk);
        if self.tail.len() > self.cap {
            let excess = self.tail.len() - self.cap;
            self.dropped_bytes += excess;
            self.dropped_chars += self
                .tail
                .drain(..excess)
                .filter(|b| !is_continuation(*b))
                .count();
        }
    }

    /// Decode the whole stream, or return the buffer's byte limit if the middle was lost.
    pub(super) fn whole(&self, decode: impl FnOnce(&[u8]) -> String) -> Result<String, usize> {
        if self.dropped_bytes != 0 {
            return Err(self.cap * 2);
        }
        if self.tail.is_empty() {
            return Ok(decode(&self.head));
        }
        let all: Vec<_> = self.head.iter().chain(&self.tail).copied().collect();
        Ok(decode(&all))
    }

    /// The output decoded with `decode` and capped at `max_chars` characters (head and tail kept,
    /// the cut marked with the number of omitted characters).
    pub(crate) fn render(&self, max_chars: usize, decode: impl Fn(&[u8]) -> String) -> String {
        self.render_with(max_chars, decode, model_text::omitted_marker)
    }

    /// [`Self::render`] with the marker of a cut made by `marker` from the number of omitted
    /// characters.
    pub(crate) fn render_with(
        &self,
        max_chars: usize,
        decode: impl Fn(&[u8]) -> String,
        marker: impl FnOnce(usize) -> String,
    ) -> String {
        if let Ok(text) = self.whole(&decode) {
            return truncate_middle_with(&text, max_chars, marker);
        }
        // Only lead bytes in the gap were counted. A letter split at the head starts before it.
        let end = complete_len(&self.head);
        let split = usize::from(end < self.head.len());
        let tail: Vec<u8> = self.tail.iter().copied().collect();
        let skip = tail.iter().take_while(|b| is_continuation(**b)).count();
        compose(
            &decode(&self.head[..end]),
            &decode(&tail[skip..]),
            self.dropped_chars + split,
            max_chars,
            marker,
        )
    }
}

/// Hold back an incomplete final character only when the rest is valid UTF-8.
/// A legacy code page needs the entire chunk to choose the encoding.
pub(super) fn complete_len(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Err(error) if error.error_len().is_none() => error.valid_up_to(),
        _ => bytes.len(),
    }
}

fn is_continuation(byte: u8) -> bool {
    byte & 0xC0 == 0x80
}

/// `head` + `tail` with `dropped` characters already missing between them, cut to `max_chars`
/// the same way `truncate_middle_with` does.
fn compose(
    head: &str,
    tail: &str,
    dropped: usize,
    max_chars: usize,
    marker: impl FnOnce(usize) -> String,
) -> String {
    let marker_budget = 64.min(max_chars);
    let keep = max_chars - marker_budget;
    let head_total = head.chars().count();
    let tail_total = tail.chars().count();
    let head_keep = (keep / 2).min(head_total);
    let tail_keep = (keep - keep / 2).min(tail_total);
    let omitted = head_total - head_keep + tail_total - tail_keep + dropped;
    let head_end = head
        .char_indices()
        .nth(head_keep)
        .map_or(head.len(), |(i, _)| i);
    let tail_start = tail
        .char_indices()
        .nth(tail_total - tail_keep)
        .map_or(tail.len(), |(i, _)| i);
    format!(
        "{}\n{}\n{}",
        &head[..head_end],
        marker(omitted),
        &tail[tail_start..]
    )
}

/// Decodes command output: UTF-8, lossily.
#[cfg(not(windows))]
pub(crate) fn decode(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Decodes command output: UTF-8 if valid, otherwise the legacy Russian code page that fits.
#[cfg(windows)]
pub(crate) fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => decode_legacy(bytes),
    }
}

/// Best effort for console programs on Windows: the OEM code page (866 on Russian systems) or the
/// ANSI one (1251), whichever yields more Cyrillic letters (ties go to OEM, the console default;
/// `Ё`/`ё` are not counted because each page maps the other's letters onto them). Without `unsafe` the actual OEM code
/// page cannot be queried, and Russian systems are the target audience.
#[cfg(any(windows, test))]
pub(crate) fn decode_legacy(bytes: &[u8]) -> String {
    let (oem, _, _) = encoding_rs::IBM866.decode(bytes);
    let (ansi, _, _) = encoding_rs::WINDOWS_1251.decode(bytes);
    if cyrillic_letters(&ansi) > cyrillic_letters(&oem) {
        ansi.into_owned()
    } else {
        oem.into_owned()
    }
}

#[cfg(any(windows, test))]
fn cyrillic_letters(text: &str) -> usize {
    text.chars().filter(|c| matches!(c, 'А'..='я')).count()
}

#[cfg(test)]
mod tests {
    use naparnik_core::tool::truncate_middle;

    use super::*;

    fn lossy(b: &[u8]) -> String {
        String::from_utf8_lossy(b).into_owned()
    }

    #[test]
    fn small_output_is_kept_whole() {
        let mut buf = OutputBuffer::with_cap(100);
        buf.push(b"hello ");
        buf.push("мир".as_bytes());
        assert_eq!(buf.render(1000, lossy), "hello мир");
    }

    #[test]
    fn output_within_memory_but_over_limit_uses_truncate_middle() {
        let text: String = (0..500)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect();
        let mut buf = OutputBuffer::with_cap(10_000);
        buf.push(text.as_bytes());
        assert_eq!(buf.render(200, lossy), truncate_middle(&text, 200));
    }

    fn check_split_head(decode: impl Fn(&[u8]) -> String) {
        // Byte 400 cuts a two-byte letter in half. Compare both ends and the omitted count.
        let text = format!("!{}", "я".repeat(401));
        let mut buf = OutputBuffer::for_chars(100);
        buf.push(text.as_bytes());
        assert_eq!(buf.render(100, decode), truncate_middle(&text, 100));
    }

    #[test]
    fn a_split_letter_keeps_the_head_in_utf8() {
        check_split_head(|bytes| {
            std::str::from_utf8(bytes).map_or_else(|_| decode_legacy(bytes), str::to_owned)
        });
    }

    #[cfg(windows)]
    #[test]
    fn windows_decodes_a_head_ending_inside_a_letter() {
        check_split_head(decode);
    }

    #[test]
    fn huge_output_keeps_head_tail_and_exact_count() {
        let mut buf = OutputBuffer::with_cap(50);
        let mut all = String::new();
        for i in 0..1000 {
            let line = format!("строка {i}\n");
            all.push_str(&line);
            buf.push(line.as_bytes());
        }
        let total = all.chars().count();
        let out = buf.render(100, lossy);
        assert!(out.starts_with("строка 0\nстрока 1"), "{out}");
        assert!(out.ends_with("строка 999\n"), "{out}");
        let marker_start = out.find("[… ").unwrap();
        let rest = &out[marker_start + "[… ".len()..];
        let omitted: usize = rest[..rest.find(' ').unwrap()].parse().unwrap();
        let marker = format!("\n{}\n", model_text::omitted_marker(omitted));
        let kept = out.chars().count() - marker.chars().count();
        assert_eq!(kept + omitted, total, "{out}");
        assert!(kept <= 100);
    }

    #[test]
    fn memory_is_bounded() {
        let mut buf = OutputBuffer::with_cap(10);
        for _ in 0..1000 {
            buf.push(b"0123456789abcdef");
        }
        assert_eq!(buf.head.len(), 10);
        assert_eq!(buf.tail.len(), 10);
        assert_eq!(buf.dropped_bytes, 16_000 - 20);
        assert_eq!(buf.dropped_chars, 16_000 - 20);
    }

    #[test]
    fn legacy_decoding_picks_the_code_page_with_cyrillic() {
        let (oem, _, _) = encoding_rs::IBM866.encode("Привет, мир");
        assert_eq!(decode_legacy(&oem), "Привет, мир");
        let (ansi, _, _) = encoding_rs::WINDOWS_1251.encode("Файл не найден");
        assert_eq!(decode_legacy(&ansi), "Файл не найден");
    }
}
