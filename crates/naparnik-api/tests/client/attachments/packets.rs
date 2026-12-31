use futures_util::TryStreamExt;
use naparnik_api::{
    ApiError, AttachmentRef, ErrorKind, OutgoingMessage, Packet, StreamEvent, ToolContent,
    ToolStatus,
};
use naparnik_testkit::{Expectation, MockResponse, MockServer};
use serde_json::{Value, json};

use super::{C, FILE, MSG, client, path, reference};

const OTHER: &str = "00000000-0000-4000-8000-000000000092";
const ANSWER: &str = "00000000-0000-4000-8000-000000000093";
const CALLS: [&str; 2] = [
    "chatcmpl-tool-0000000000000111",
    "chatcmpl-tool-0000000000000112",
];
const RESULTS: [&str; 2] = [
    "00000000-0000-4000-8000-000000000094",
    "00000000-0000-4000-8000-000000000095",
];

fn messages() -> Expectation {
    Expectation::post(&path(&format!("/conversations/{C}/messages")))
}

#[test]
fn repeated_file_uuids_keep_the_first_position() {
    let other = || AttachmentRef { uuid: OTHER.into() };
    let query = OutgoingMessage::user(None, "compare", vec![]).with_attachments(vec![
        other(),
        reference(),
        other(),
        reference(),
    ]);
    assert_eq!(query.attachments(), &[other(), reference()]);
    assert_eq!(
        serde_json::to_value(query).unwrap()["attachments"],
        json!([{"uuid":OTHER},{"uuid":FILE}])
    );
}

#[tokio::test]
async fn malformed_references_do_not_hide_a_packet_or_break_history() {
    let server = MockServer::start();
    let (api, _) = client(&server);
    for odd in [
        json!(null),
        json!({"uuid":FILE}),
        json!([null]),
        json!([{"uuid":FILE}, {}]),
        json!([{"uuid":3}]),
        json!([{"uuid":""}]),
        json!([[FILE]]),
    ] {
        let packet = json!({
            "uuid":MSG,"role":"tool","finished":true,"attachments":odd,
            "content":{"tool_call_id":CALLS[0],"content":"kept","status":"ok"}
        });
        let parsed: Packet = serde_json::from_value(packet.clone()).unwrap();
        assert_eq!(parsed.attachments, None);
        assert_eq!(parsed.content.unwrap().content.as_deref(), Some("kept"));
        server.expect_request(
            Expectation::get(&path(&format!("/conversations/{C}"))).respond(MockResponse::json(
                200,
                &json!({"uuid":C, "messages":[packet,
                    {"uuid":ANSWER,"role":"user","content":"next","attachments":[{"uuid":FILE}]}
                ]}),
            )),
        );
        let history = api.get_conversation(C).await.unwrap();
        assert_eq!(history.messages[0].content["content"], "kept");
        assert_eq!(history.attachments(MSG), None);
        assert_eq!(history.attachments(ANSWER), Some([reference()].as_slice()));
    }
    server.verify();
}

fn progress(call: &str) -> Value {
    json!({
        "uuid":"", "parent_uuid":null, "role":"tool", "type":"tool", "finished":false,
        "content":null, "content_delta":{"tool_call_id":call,"name":"ReadResource"},
        "details":null, "usage":null
    })
}

fn tool_result(index: usize, image: bool) -> Value {
    let uuid = [FILE, OTHER][index];
    let refs = json!([{"uuid":uuid}]);
    let parent = if index == 0 { MSG } else { RESULTS[0] };
    let text = if image { "" } else { "1: first edition" };
    let structured = if image {
        Value::Null
    } else {
        json!({
            "uri":format!("attachment://{uuid}"), "attachment_uuid":uuid,
            "filename":format!("edition-{index}.pdf"),"mime_type":"application/pdf",
            "text":text, "first_line":1, "lines_read":1, "total_lines":1,
            "total_chars":13, "has_more":false, "next_line":null, "stopped_by":"end",
            "line_numbers_shown":true, "next_offset":null
        })
    };
    json!({
        "uuid":RESULTS[index], "parent_uuid":parent, "role":"tool", "type":"tool",
        "content":{
            "content":text, "name":"ReadResource", "tool_call_id":CALLS[index],
            "status":"ok", "attachments":refs, "structured_content":structured,
            "details":{"response_details":"opened"}
        },
        "attachments":refs, "content_delta":null, "finished":true,
        "details":{"max_context_length":null}, "usage":null
    })
}

fn after_acceptance(count: usize) -> String {
    let parent = RESULTS[count - 1];
    let start = json!({
        "uuid":ANSWER, "parent_uuid":parent, "role":"assistant", "type":"chat_assistant",
        "finished":false, "content":null, "content_delta":null, "details":null, "usage":null
    });
    let delta = json!({
        "uuid":ANSWER, "parent_uuid":null, "role":null, "type":null, "content":null,
        "finished":false, "content_delta":{"content":"read","reasoning_content":null,"tool_calls":null}
    });
    let end = json!({
        "uuid":ANSWER, "parent_uuid":parent, "role":"assistant", "type":"chat_assistant",
        "finished":true, "content":{"content":"read.","tool_calls":null,"reasoning_content":null},
        "content_delta":{"content":".","tool_calls":null,"reasoning_content":null}
    });
    CALLS[..count]
        .iter()
        .map(|id| progress(id))
        .chain((0..count).map(|i| tool_result(i, count == 1)))
        .chain([start, delta, end])
        .map(|packet| format!("data: {packet}\n\n"))
        .collect()
}

#[tokio::test]
async fn accepted_reads_yield_progress_then_results_and_an_answer_without_echoes() {
    let server = MockServer::start();
    let (api, _) = client(&server);
    for count in [1, 2] {
        let results = CALLS[..count]
            .iter()
            .map(|id| ToolContent {
                tool_call_id: (*id).to_owned(),
                status: ToolStatus::Accepted,
                content: None,
            })
            .collect();
        let request = OutgoingMessage::tool_results(MSG, results);
        server.expect_request(messages().respond(MockResponse::sse(after_acceptance(count))));
        let events: Vec<_> = api
            .send_message(C, &request)
            .await
            .unwrap()
            .try_collect()
            .await
            .unwrap();
        assert_eq!(events.len(), 2 * count + 4);
        for i in 0..count {
            assert!(matches!(&events[i], StreamEvent::ServerToolProgress {
                tool_call_id:Some(id), name:Some(name)
            } if id == CALLS[i] && name == "ReadResource"));
            let StreamEvent::ToolMessage {
                uuid,
                tool_call_id,
                status,
                content,
                structured_content,
                ..
            } = &events[count + i]
            else {
                panic!("missing read result");
            };
            assert_eq!(uuid, RESULTS[i]);
            assert_eq!(tool_call_id.as_deref(), Some(CALLS[i]));
            assert_eq!(status.as_deref(), Some("ok"));
            if count == 1 {
                assert_eq!(content.as_deref(), Some(""));
                assert_eq!(structured_content, &None);
            } else {
                assert_eq!(content.as_deref(), Some("1: first edition"));
                let data: Value =
                    serde_json::from_str(structured_content.as_deref().unwrap()).unwrap();
                assert_eq!(data["attachment_uuid"], [FILE, OTHER][i]);
            }
        }
        assert!(
            matches!(events.last(), Some(StreamEvent::AssistantMessage(m))
            if m.text == "read." && m.streamed_text == "read.")
        );
    }
    server.verify();
}

#[tokio::test]
async fn history_keeps_both_copies_of_tool_references() {
    let server = MockServer::start();
    let (api, _) = client(&server);
    let result = tool_result(0, true);
    let history = json!({"uuid":C,"messages":[{"uuid":RESULTS[0],"parent_uuid":MSG,"role":"tool",
        "attachments":result["attachments"],"content":result["content"],"create_time":"2026-01-01T00:00:00Z"}]});
    server.expect_request(
        Expectation::get(&path(&format!("/conversations/{C}")))
            .respond(MockResponse::json(200, &history)),
    );
    let saved = api.get_conversation(C).await.unwrap();
    assert_eq!(
        saved.attachments(RESULTS[0]),
        Some([reference()].as_slice())
    );
    assert_eq!(
        saved.messages[0].content["attachments"],
        json!([{"uuid":FILE}])
    );
    assert_eq!(
        saved.messages[0].structured().unwrap().content.as_deref(),
        Some("")
    );
    server.verify();
}

#[tokio::test]
async fn message_errors_do_not_repeat_the_request_or_validation_context() {
    let server = MockServer::start();
    let (api, _) = client(&server);
    let query =
        OutgoingMessage::user(None, "hidden request", vec![]).with_attachments(vec![reference()]);
    let item = json!({"type":"value_error","loc":["body"],"msg":"invalid reference",
        "input":query,"ctx":{"error":{"text":"hidden context"}}});
    let mut incomplete = item.clone();
    incomplete.as_object_mut().unwrap().remove("msg");
    for body in [
        json!({"error":[item],"error_type":"validation"}),
        json!({"detail":[item]}),
        json!({"detail":[incomplete]}),
        json!({"error":[incomplete],"error_type":"validation"}),
        json!({"error":incomplete}),
        json!({"error":{"detail":[incomplete]}}),
        json!({"error":[{"loc":[incomplete],"msg":"invalid reference"}]}),
        json!({"unexpected":item}),
        json!([incomplete]),
    ] {
        server.expect_request(messages().respond(MockResponse::json(422, &body)));
        let err = api.send_message(C, &query).await.err().unwrap();
        assert_eq!(err.kind(), ErrorKind::Validation);
        assert!(!format!("{err} {err:?}").contains("hidden"));
        if body["error"][0] == item || body["detail"][0] == item {
            assert!(err.to_string().contains("body: invalid reference"));
        }
    }
    let missing = MockResponse::api_error(404, "resource_not_found", json!("file is missing"));
    server.expect_request(messages().respond(missing));
    let err = api.send_message(C, &query).await.err().unwrap();
    assert_eq!(err.status(), Some(404));
    assert_eq!(err.error_type(), Some("resource_not_found"));
    assert_eq!(err.kind(), ErrorKind::NotFound);
    assert!(err.to_string().contains("file is missing"));
    server.verify();
}

#[test]
fn incomplete_validation_json_does_not_fall_back_to_raw_text() {
    let err = ApiError::from_http_body(422, br#"{"detail":[{"input":"hidden"#);
    assert!(!format!("{err} {err:?}").contains("hidden"));
}

#[test]
fn detail_can_also_be_a_string_without_an_error_code() {
    let err = ApiError::from_http_body(405, br#"{"detail":"cannot remove"}"#);
    assert!(
        matches!(err, ApiError::Http { status: 405, error_type: None, message, .. } if message == "cannot remove")
    );
}
