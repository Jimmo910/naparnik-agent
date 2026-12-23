//! Server-sent events decoder: bytes in any split -> packets.

use crate::packet::Packet;
use crate::text;

/// A packet that could not be decoded. Decoding continues with the next packet.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    /// A line of the stream is not valid UTF-8; its packet is dropped.
    #[error("{}", text::SSE_INVALID_UTF8)]
    InvalidUtf8,
    /// The joined `data:` lines are not a JSON packet.
    #[error("{}: {message}", text::SSE_BAD_JSON)]
    Json { message: String },
}

impl From<DecodeError> for crate::ApiError {
    fn from(e: DecodeError) -> Self {
        Self::Decode {
            message: e.to_string(),
        }
    }
}

/// Incremental SSE decoder.
///
/// Lines end with `\n`, `\r\n` or `\r`; the input may be cut anywhere, including inside a UTF-8
/// sequence and between `\r` and `\n`. `data:` lines of one event are joined with `\n` (a single
/// space after the colon is dropped); comment lines (`:`) and other fields are ignored; an empty
/// line ends the event. [`SseDecoder::finish`] flushes an event that had no closing empty line.
#[derive(Debug, Default)]
pub struct SseDecoder {
    line: Vec<u8>,
    /// The previous byte was `\r`: a following `\n` belongs to the same line ending.
    after_cr: bool,
    data: Vec<String>,
    has_data: bool,
    /// The current event had a broken line; drop it at dispatch.
    poisoned: bool,
}

impl SseDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds the next piece of the stream; returns the packets completed by it.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Result<Packet, DecodeError>> {
        let mut out = Vec::new();
        let mut rest = bytes;
        while !rest.is_empty() {
            if self.after_cr {
                self.after_cr = false;
                if rest[0] == b'\n' {
                    rest = &rest[1..];
                    continue;
                }
            }
            match rest.iter().position(|&b| b == b'\n' || b == b'\r') {
                Some(pos) => {
                    self.line.extend_from_slice(&rest[..pos]);
                    self.after_cr = rest[pos] == b'\r';
                    rest = &rest[pos + 1..];
                    self.end_line(&mut out);
                }
                None => {
                    self.line.extend_from_slice(rest);
                    rest = &[];
                }
            }
        }
        out
    }

    /// Ends the stream: an unterminated last line and an event without the closing empty line
    /// are decoded too.
    pub fn finish(&mut self) -> Vec<Result<Packet, DecodeError>> {
        let mut out = Vec::new();
        if !self.line.is_empty() {
            self.end_line(&mut out);
        }
        self.dispatch(&mut out);
        self.after_cr = false;
        out
    }

    fn end_line(&mut self, out: &mut Vec<Result<Packet, DecodeError>>) {
        let raw = std::mem::take(&mut self.line);
        if raw.is_empty() {
            self.dispatch(out);
            return;
        }
        let Ok(line) = String::from_utf8(raw) else {
            if !self.poisoned {
                out.push(Err(DecodeError::InvalidUtf8));
            }
            self.poisoned = true;
            return;
        };
        if line.starts_with(':') {
            return; // comment
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line.as_str(), ""),
        };
        if field == "data" {
            self.data.push(value.to_owned());
            self.has_data = true;
        }
    }

    fn dispatch(&mut self, out: &mut Vec<Result<Packet, DecodeError>>) {
        let data = std::mem::take(&mut self.data);
        let has_data = std::mem::replace(&mut self.has_data, false);
        if std::mem::replace(&mut self.poisoned, false) || !has_data {
            return;
        }
        let joined = data.join("\n");
        if joined.trim().is_empty() {
            return;
        }
        out.push(
            serde_json::from_str::<Packet>(&joined).map_err(|e| DecodeError::Json {
                message: e.to_string(),
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uuids(results: &[Result<Packet, DecodeError>]) -> Vec<String> {
        results
            .iter()
            .map(|r| match r {
                Ok(p) => p.uuid.clone().unwrap_or_default(),
                Err(e) => format!("ERR:{e:?}"),
            })
            .collect()
    }

    fn decode_all(chunks: &[&[u8]]) -> Vec<Result<Packet, DecodeError>> {
        let mut d = SseDecoder::new();
        let mut out = Vec::new();
        for c in chunks {
            out.extend(d.feed(c));
        }
        out.extend(d.finish());
        out
    }

    #[test]
    fn two_packets_lf() {
        let out = decode_all(&[b"data: {\"uuid\":\"a\"}\n\ndata: {\"uuid\":\"b\"}\n\n"]);
        assert_eq!(uuids(&out), ["a", "b"]);
    }

    #[test]
    fn crlf_and_lone_cr_line_endings() {
        let out = decode_all(&[
            b"data: {\"uuid\":\"a\"}\r\n\r\ndata: {\"uuid\":\"b\"}\r\rdata: {\"uuid\":\"c\"}\n\n",
        ]);
        assert_eq!(uuids(&out), ["a", "b", "c"]);
    }

    #[test]
    fn split_between_cr_and_lf_does_not_end_the_event_early() {
        // If "\r" + "\n" were two line endings, the empty line would end the event between the
        // two data lines and both halves would fail to parse.
        let out = decode_all(&[b"data: {\"uuid\":\r", b"\ndata: \"a\"}\r", b"\n\r", b"\n"]);
        assert_eq!(uuids(&out), ["a"]);
    }

    #[test]
    fn split_inside_utf8_sequence() {
        let text = "data: {\"uuid\":\"Ё\",\"content_delta\":{\"content\":\"Готово — ок\"}}\n\n";
        let bytes = text.as_bytes();
        let mut d = SseDecoder::new();
        let mut out = Vec::new();
        for b in bytes {
            out.extend(d.feed(std::slice::from_ref(b)));
        }
        out.extend(d.finish());
        assert_eq!(out.len(), 1);
        let p = out[0].as_ref().unwrap();
        assert_eq!(p.uuid.as_deref(), Some("Ё"));
        assert_eq!(
            p.content_delta.as_ref().unwrap().content.as_deref(),
            Some("Готово — ок")
        );
    }

    #[test]
    fn multi_line_data_is_joined_with_newline() {
        let out =
            decode_all(&[b"data: {\"uuid\":\ndata:  \"a\\nb\",\ndata: \"role\":\"user\"}\n\n"]);
        assert_eq!(uuids(&out), ["a\nb"]);
        assert_eq!(out[0].as_ref().unwrap().role.as_deref(), Some("user"));
    }

    #[test]
    fn data_without_space_comments_and_other_fields() {
        let out = decode_all(&[
            b": keep-alive\n",
            b"event: message\nid: 7\nretry: 100\n",
            b"data:{\"uuid\":\"a\"}\n\n",
            b": only a comment\n\n",
        ]);
        assert_eq!(uuids(&out), ["a"]);
    }

    #[test]
    fn trailing_packet_without_blank_line_comes_at_finish() {
        let mut d = SseDecoder::new();
        assert!(d.feed(b"data: {\"uuid\":\"a\"}\n").is_empty());
        assert!(d.feed(b"data: {\"uuid\"").is_empty());
        let out = d.finish();
        // The two data lines belong to one event: "{\"uuid\":\"a\"}\n{\"uuid\"" is not JSON.
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0], Err(DecodeError::Json { .. })));

        let out = decode_all(&[b"data: {\"uuid\":\"z\"}"]);
        assert_eq!(uuids(&out), ["z"]);
    }

    #[test]
    fn bad_json_is_reported_and_decoding_continues() {
        let out = decode_all(&[b"data: {not json}\n\ndata: {\"uuid\":\"ok\"}\n\n"]);
        assert_eq!(out.len(), 2);
        assert!(matches!(out[0], Err(DecodeError::Json { .. })));
        assert_eq!(out[1].as_ref().unwrap().uuid.as_deref(), Some("ok"));
    }

    #[test]
    fn invalid_utf8_drops_that_event_only() {
        let out =
            decode_all(&[b"data: {\"uuid\":\"\xff\xfe\"}\ndata: x\n\ndata: {\"uuid\":\"ok\"}\n\n"]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], Err(DecodeError::InvalidUtf8));
        assert_eq!(out[1].as_ref().unwrap().uuid.as_deref(), Some("ok"));
    }

    #[test]
    fn empty_events_produce_nothing() {
        let out = decode_all(&[b"\n\n\r\n", b"data:\n\n", b"data: \n\n"]);
        assert!(out.is_empty(), "{out:?}");
    }
}
