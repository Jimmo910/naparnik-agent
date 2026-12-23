//! `diagnostics` of a packet: what the service reports about a message it stored.

use serde::de::Deserializer;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The `diagnostics` object (`docs/NAPARNIK_API.md` §4). A missing or `null` field has its default;
/// unknown fields are ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Diagnostics {
    /// The message was attached to another place of the conversation than the request asked for.
    #[serde(deserialize_with = "null_as_default")]
    pub reanchored: bool,
    pub anchor: Option<String>,
    pub branch_tail: Option<String>,
    #[serde(deserialize_with = "null_as_default")]
    pub replay: bool,
    /// The tool calls the service ignored.
    #[serde(deserialize_with = "null_as_default")]
    pub ignored_tool_call_ids: Vec<String>,
    #[serde(deserialize_with = "null_as_default")]
    pub task_closed: bool,
}

impl Diagnostics {
    /// Any flag is set or a call was ignored. `anchor` and `branch_tail` alone say nothing: they
    /// come with ordinary messages too.
    pub fn is_notable(&self) -> bool {
        self.reanchored || self.replay || self.task_closed || !self.ignored_tool_call_ids.is_empty()
    }
}

/// The field is only information: a value of an unexpected shape is no diagnostics, not an error
/// of the packet.
pub(crate) fn diagnostics_or_none<'de, D>(deserializer: D) -> Result<Option<Diagnostics>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(deserializer)? {
        value @ Value::Object(_) => serde_json::from_value(value).ok(),
        _ => None,
    })
}

fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Option::unwrap_or_default)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{MessageAssembler, Packet, StreamEvent};

    fn echo(diagnostics: &Value) -> Packet {
        serde_json::from_value(json!({
            "uuid": "u1", "role": "user", "finished": true, "diagnostics": diagnostics
        }))
        .unwrap()
    }

    #[test]
    fn a_full_object_is_read() {
        let packet = echo(&json!({
            "reanchored": true, "anchor": "a0", "branch_tail": "a9", "replay": true,
            "ignored_tool_call_ids": ["c1", "c2"], "task_closed": true, "new_field": {"x": 1}
        }));
        let expected = Diagnostics {
            reanchored: true,
            anchor: Some("a0".into()),
            branch_tail: Some("a9".into()),
            replay: true,
            ignored_tool_call_ids: vec!["c1".into(), "c2".into()],
            task_closed: true,
        };
        assert_eq!(packet.diagnostics, Some(expected));
    }

    #[test]
    fn missing_and_null_inner_fields_have_their_defaults() {
        assert_eq!(echo(&json!({})).diagnostics, Some(Diagnostics::default()));
        let nulls = json!({
            "reanchored": null, "anchor": null, "branch_tail": null, "replay": null,
            "ignored_tool_call_ids": ["c1"], "task_closed": null
        });
        let expected = Diagnostics {
            ignored_tool_call_ids: vec!["c1".into()],
            ..Diagnostics::default()
        };
        assert_eq!(echo(&nulls).diagnostics, Some(expected));
    }

    #[test]
    fn null_absent_and_odd_shapes_are_no_diagnostics() {
        let absent: Packet = serde_json::from_value(json!({"uuid": "u1"})).unwrap();
        assert_eq!(absent.diagnostics, None);
        for odd in [
            json!(null),
            json!("text"),
            json!(5),
            json!(true),
            json!([true, "a", "b", true, [], false]),
            json!({"reanchored": "yes"}),
            json!({"reanchored": true, "anchor": 7}),
            json!({"ignored_tool_call_ids": "c1"}),
            json!({"ignored_tool_call_ids": [1, 2]}),
        ] {
            let packet = echo(&odd);
            assert_eq!(packet.diagnostics, None, "{odd}");
            assert_eq!(packet.uuid.as_deref(), Some("u1"));
        }
    }

    #[test]
    fn only_a_notable_value_becomes_an_event_after_those_of_the_packet() {
        let quiet = json!({
            "reanchored": false, "anchor": "a0", "branch_tail": "a0", "replay": false,
            "ignored_tool_call_ids": [], "task_closed": false
        });
        assert_eq!(MessageAssembler::new().feed(&echo(&quiet)).len(), 1);
        for notable in [
            json!({"reanchored": true}),
            json!({"replay": true}),
            json!({"task_closed": true}),
            json!({"ignored_tool_call_ids": ["c1"]}),
        ] {
            let packet = echo(&notable);
            let events = MessageAssembler::new().feed(&packet);
            assert_eq!(events.len(), 2, "{events:?}");
            assert!(matches!(&events[0], StreamEvent::Echo { .. }));
            let expected = packet.diagnostics.map(StreamEvent::Diagnostics);
            assert_eq!(events.get(1), expected.as_ref());
        }
    }
}
