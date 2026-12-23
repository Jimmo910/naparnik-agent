//! Synthetic server streams (`crates/naparnik-api/tests/fixtures/`), modelled on the service's
//! format with invented identifiers and texts, and the 1C project fixtures
//! (`crates/naparnik-testkit/fixtures/onec/`).

/// The 1C fixtures directory: `configurator/` (a Configurator XML dump), `edt/DemoConfig/` (the
/// same configuration as an EDT project), `extension/` (an extension, Configurator format),
/// `external/` (an external data processor dump) and `bsl-only/` (loose `.bsl` files).
pub fn onec_fixtures() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("onec")
}

/// The `typo_fix` turn: six consecutive streams of one turn and the conversation after it.
pub mod typo_fix {
    use serde_json::Value;

    /// `sse_01.txt` .. `sse_06.txt`: the answer streams of the six rounds, byte for byte.
    pub const STREAMS: [&[u8]; 6] = [
        include_bytes!("../../naparnik-api/tests/fixtures/typo_fix/sse_01.txt"),
        include_bytes!("../../naparnik-api/tests/fixtures/typo_fix/sse_02.txt"),
        include_bytes!("../../naparnik-api/tests/fixtures/typo_fix/sse_03.txt"),
        include_bytes!("../../naparnik-api/tests/fixtures/typo_fix/sse_04.txt"),
        include_bytes!("../../naparnik-api/tests/fixtures/typo_fix/sse_05.txt"),
        include_bytes!("../../naparnik-api/tests/fixtures/typo_fix/sse_06.txt"),
    ];

    /// `GET /conversations/{uuid}` after the turn.
    pub const CONVERSATION_JSON: &str =
        include_str!("../../naparnik-api/tests/fixtures/typo_fix/conversation.json");

    /// [`CONVERSATION_JSON`] parsed.
    pub fn conversation() -> Value {
        match serde_json::from_str(CONVERSATION_JSON) {
            Ok(v) => v,
            Err(e) => panic!("typo_fix/conversation.json is not JSON: {e}"),
        }
    }

    /// The `n`-th stream (1-based, as in the file names).
    pub fn stream(n: usize) -> &'static [u8] {
        match n.checked_sub(1).and_then(|i| STREAMS.get(i)) {
            Some(s) => s,
            None => panic!("typo_fix has streams 1..=6, not {n}"),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn loads_all_parts() {
            assert!(
                stream(1).starts_with(b"data: {\"uuid\":\"00000000-0000-4000-8000-000000000a02")
            );
            assert!(STREAMS.iter().all(|s| s.ends_with(b"\n\n")));
            let conv = conversation();
            assert_eq!(conv["uuid"], "00000000-0000-4000-8000-000000000a01");
            assert_eq!(conv["messages"].as_array().map(Vec::len), Some(14));
        }
    }
}

/// The `server_tool` turn: the model calls `mcp__syntax-checker__validate`, the client answers
/// `accepted`; two streams and the conversation after them.
pub mod server_tool {
    use serde_json::Value;

    /// `sse_01.txt` (user message -> server tool call) and `sse_02.txt` (after `accepted`).
    pub const STREAMS: [&[u8]; 2] = [
        include_bytes!("../../naparnik-api/tests/fixtures/server_tool/sse_01.txt"),
        include_bytes!("../../naparnik-api/tests/fixtures/server_tool/sse_02.txt"),
    ];

    /// `GET /conversations/{uuid}` after the turn.
    pub const CONVERSATION_JSON: &str =
        include_str!("../../naparnik-api/tests/fixtures/server_tool/conversation.json");

    /// [`CONVERSATION_JSON`] parsed.
    pub fn conversation() -> Value {
        match serde_json::from_str(CONVERSATION_JSON) {
            Ok(v) => v,
            Err(e) => panic!("server_tool/conversation.json is not JSON: {e}"),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn loads_all_parts() {
            assert!(STREAMS.iter().all(|s| s.starts_with(b"data: ")));
            assert_eq!(conversation()["messages"].as_array().map(Vec::len), Some(4));
        }
    }
}

/// The `steer` turn: the user's message in the middle of a turn. The streams after the user
/// message (a `read_note` call), after its result with `no_generate` (only the echo) and after
/// the second user message.
pub mod steer {
    pub const STREAMS: [&[u8]; 3] = [
        include_bytes!("../../naparnik-api/tests/fixtures/steer/sse_01.txt"),
        include_bytes!("../../naparnik-api/tests/fixtures/steer/sse_02.txt"),
        include_bytes!("../../naparnik-api/tests/fixtures/steer/sse_03.txt"),
    ];

    /// `GET /conversations/{uuid}` after the turn.
    pub const CONVERSATION_JSON: &str =
        include_str!("../../naparnik-api/tests/fixtures/steer/conversation.json");
}

/// Invented streams with Naparnik's own tools, in the format of the service's answers: for each
/// scenario the stream that ends with the model's call and the stream after `accepted` that
/// carries the server's result. The ITS search hits and the document are invented.
pub mod server_tools {
    macro_rules! scenario {
        ($dir:literal) => {
            [
                include_bytes!(concat!(
                    "../../naparnik-api/tests/fixtures/server_tool/",
                    $dir,
                    "/sse_01.txt"
                )),
                include_bytes!(concat!(
                    "../../naparnik-api/tests/fixtures/server_tool/",
                    $dir,
                    "/sse_02.txt"
                )),
            ]
        };
    }

    /// `mcp__syntax-checker__validate` on code with two syntax errors.
    pub const SYNTAX_ERRORS: [&[u8]; 2] = scenario!("syntax_errors");
    /// `mcp__knowledge-hub__Search_ITS` with six (invented) results.
    pub const ITS_SEARCH: [&[u8]; 2] = scenario!("its_search");
    /// `mcp__knowledge-hub__Fetch_ITS`: the first stream starts with the result of an ITS search
    /// accepted before it and ends with the fetch call.
    pub const ITS_FETCH: [&[u8]; 2] = scenario!("its_fetch");
    /// `mcp__web__fetch` of `https://example.org/demo`.
    pub const WEB_FETCH: [&[u8]; 2] = scenario!("web_fetch");
    /// `RenameChat` to "Черновик заголовка".
    pub const RENAME_CHAT: [&[u8]; 2] = scenario!("rename_chat");

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn loads_all_scenarios() {
            for streams in [SYNTAX_ERRORS, ITS_SEARCH, ITS_FETCH, WEB_FETCH, RENAME_CHAT] {
                assert!(streams.iter().all(|s| s.starts_with(b"data: {")));
                assert!(streams.iter().all(|s| s.ends_with(b"\n\n")));
            }
        }
    }
}
