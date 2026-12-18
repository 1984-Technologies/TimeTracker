use serde::Deserialize;
use time::OffsetDateTime;
use timetracker_model::{Observation, ObservationKind};
use uuid::Uuid;

pub const PROTOCOL_VERSION: u32 = 1;

const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Message {
    Event {
        v: u8,
        source_id: String,
        occurred_at_ms: i64,
        event: BrowserEvent,
    },
    EmbeddingSettings {
        v: u8,
        enabled: bool,
    },
    Ping {
        v: u8,
        id: String,
    },
    Pong {
        v: u8,
        id: String,
    },
    Error {
        v: u8,
        code: String,
        message: String,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BrowserEvent {
    #[serde(rename = "active_tab_changed")]
    ActiveTab {
        window_id: i64,
        tab_id: i64,
        title: Option<String>,
        domain: Option<String>,
    },
    #[serde(rename = "active_tab_title_changed")]
    ActiveTabTitle {
        window_id: i64,
        tab_id: i64,
        title: Option<String>,
        domain: Option<String>,
    },
    #[serde(rename = "window_focus_changed")]
    WindowFocus {
        window_id: Option<i64>,
        focused: bool,
    },
}

pub enum Incoming {
    Observation(Observation),
    EmbeddingSettings(bool),
    Ping(String),
    Pong(String),
    PeerError,
}

pub fn valid_source_id(source_id: &str) -> bool {
    let Some((profile, session)) = source_id.split_once('/') else {
        return false;
    };
    [profile, session]
        .into_iter()
        .all(|id| id.len() == 36 && Uuid::try_parse(id).is_ok())
}

pub fn decode(text: &str, authenticated_source: &str) -> Result<Incoming, &'static str> {
    let message: Message =
        serde_json::from_str(text).map_err(|_| "Invalid browser message shape.")?;
    let version = match &message {
        Message::Event { v, .. }
        | Message::EmbeddingSettings { v, .. }
        | Message::Ping { v, .. }
        | Message::Pong { v, .. }
        | Message::Error { v, .. } => *v,
    };
    if version != 1 {
        return Err("Unsupported browser protocol version.");
    }
    match message {
        Message::Event {
            source_id,
            occurred_at_ms,
            event,
            ..
        } => {
            if source_id != authenticated_source || !valid_source_id(&source_id) {
                return Err("Browser source does not match the authenticated session.");
            }
            if !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&occurred_at_ms) {
                return Err("Browser timestamp is not a safe integer.");
            }
            // The existing gRPC representation is signed i64 Unix nanoseconds.
            let nanos = occurred_at_ms
                .checked_mul(1_000_000)
                .ok_or("Browser timestamp is outside the upload range.")?;
            let occurred_at = OffsetDateTime::from_unix_timestamp_nanos(i128::from(nanos))
                .map_err(|_| "Browser timestamp is outside the model range.")?;
            let kind = match event {
                BrowserEvent::ActiveTab {
                    window_id,
                    tab_id,
                    title,
                    domain,
                } => {
                    validate_id(window_id)?;
                    validate_id(tab_id)?;
                    ObservationKind::ActiveBrowserTabChanged {
                        source_id,
                        window_id,
                        tab_id,
                        title,
                        domain: domain
                            .and_then(|value| timetracker_model::normalize_browser_domain(&value)),
                        embedding_gemma_2: Vec::new(),
                    }
                }
                BrowserEvent::ActiveTabTitle {
                    window_id,
                    tab_id,
                    title,
                    domain,
                } => {
                    validate_id(window_id)?;
                    validate_id(tab_id)?;
                    ObservationKind::ActiveBrowserTabTitleChanged {
                        source_id,
                        window_id,
                        tab_id,
                        title,
                        domain: domain
                            .and_then(|value| timetracker_model::normalize_browser_domain(&value)),
                        embedding_gemma_2: Vec::new(),
                    }
                }
                BrowserEvent::WindowFocus { window_id, focused } => {
                    match (window_id, focused) {
                        (Some(id), true) => validate_id(id)?,
                        (None, false) => {}
                        _ => return Err("Focus and browser window ID are incompatible."),
                    }
                    ObservationKind::BrowserWindowFocusChanged {
                        source_id,
                        window_id,
                        focused,
                    }
                }
            };
            Ok(Incoming::Observation(Observation { occurred_at, kind }))
        }
        Message::EmbeddingSettings { enabled, .. } => Ok(Incoming::EmbeddingSettings(enabled)),
        Message::Ping { id, .. } if !id.is_empty() => Ok(Incoming::Ping(id)),
        Message::Pong { id, .. } if !id.is_empty() => Ok(Incoming::Pong(id)),
        Message::Error { code, message, .. } => {
            // Never reflect peer-supplied error text into diagnostics or responses.
            let _ = (code, message);
            Ok(Incoming::PeerError)
        }
        _ => Err("Heartbeat ID must be nonempty."),
    }
}

fn validate_id(id: i64) -> Result<(), &'static str> {
    if (0..=MAX_SAFE_INTEGER).contains(&id) {
        Ok(())
    } else {
        Err("Browser window/tab ID must be a nonnegative safe integer.")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    pub const SOURCE: &str =
        "11111111-1111-4111-8111-111111111111/22222222-2222-4222-8222-222222222222";

    fn envelope(event: Value) -> Value {
        json!({"v": 1, "type": "event", "source_id": SOURCE, "occurred_at_ms": 1796119200123_i64, "event": event})
    }

    fn observation(message: &Value) -> Observation {
        match decode(&message.to_string(), SOURCE).unwrap() {
            Incoming::Observation(observation) => observation,
            _ => panic!("expected observation"),
        }
    }

    #[test]
    fn maps_all_events_and_preserves_identity_time_ids_and_optional_titles() {
        for kind in ["active_tab_changed", "active_tab_title_changed"] {
            for title in [
                None,
                Some(Value::Null),
                Some(json!("")),
                Some(json!("Вкладка 🦀")),
            ] {
                let mut event = json!({"kind": kind, "window_id": 0, "tab_id": MAX_SAFE_INTEGER, "domain": "Docs.RS."});
                if let Some(title) = &title {
                    event["title"] = title.clone();
                }
                let actual = observation(&envelope(event));
                assert_eq!(
                    actual.occurred_at.unix_timestamp_nanos(),
                    1796119200123_i128 * 1_000_000
                );
                let title = title.and_then(|value| value.as_str().map(str::to_owned));
                let expected = if kind == "active_tab_changed" {
                    ObservationKind::ActiveBrowserTabChanged {
                        source_id: SOURCE.into(),
                        window_id: 0,
                        tab_id: MAX_SAFE_INTEGER,
                        title,
                        domain: Some("docs.rs".into()),
                        embedding_gemma_2: Vec::new(),
                    }
                } else {
                    ObservationKind::ActiveBrowserTabTitleChanged {
                        source_id: SOURCE.into(),
                        window_id: 0,
                        tab_id: MAX_SAFE_INTEGER,
                        title,
                        domain: Some("docs.rs".into()),
                        embedding_gemma_2: Vec::new(),
                    }
                };
                assert_eq!(actual.kind, expected);
            }
        }
        for event in [
            json!({"kind":"window_focus_changed", "focused":false}),
            json!({"kind":"window_focus_changed", "focused":false, "window_id":null}),
            json!({"kind":"window_focus_changed", "focused":true, "window_id":3}),
        ] {
            let focused = event["focused"].as_bool().unwrap();
            assert_eq!(
                observation(&envelope(event)).kind,
                ObservationKind::BrowserWindowFocusChanged {
                    source_id: SOURCE.into(),
                    window_id: focused.then_some(3),
                    focused,
                }
            );
        }
    }

    #[test]
    fn rejects_incompatible_payloads_and_unsafe_numbers() {
        let invalid = [
            json!({"kind":"unknown"}),
            json!({"kind":"active_tab_changed", "window_id":1}),
            json!({"kind":"active_tab_changed", "window_id":-1, "tab_id":2}),
            json!({"kind":"active_tab_changed", "window_id":1, "tab_id":MAX_SAFE_INTEGER + 1}),
            json!({"kind":"active_tab_changed", "window_id":1.5, "tab_id":2}),
            json!({"kind":"active_tab_changed", "window_id":"1", "tab_id":2}),
            json!({"kind":"active_tab_changed", "window_id":null, "tab_id":2}),
            json!({"kind":"active_tab_changed", "window_id":1, "tab_id":2, "title":false}),
            json!({"kind":"active_tab_changed", "window_id":1, "tab_id":2, "focused":true}),
            json!({"kind":"active_tab_title_changed", "window_id":1, "tab_id":-2}),
            json!({"kind":"window_focus_changed", "focused":true}),
            json!({"kind":"window_focus_changed", "focused":true, "window_id":null}),
            json!({"kind":"window_focus_changed", "focused":false, "window_id":3}),
            json!({"kind":"window_focus_changed", "focused":true, "window_id":-1}),
            json!({"kind":"window_focus_changed", "focused":true, "window_id":MAX_SAFE_INTEGER + 1}),
            json!({"kind":"window_focus_changed", "focused":false, "tab_id":1}),
            json!({"kind":"window_focus_changed", "focused":false, "title":null}),
            json!({"kind":"window_focus_changed", "focused":0}),
        ];
        for event in invalid {
            assert!(
                decode(&envelope(event.clone()).to_string(), SOURCE).is_err(),
                "accepted {event}"
            );
        }
    }

    #[test]
    fn validates_envelope_source_and_timestamp_upload_range() {
        let base = envelope(json!({"kind":"window_focus_changed", "focused":false}));
        for (field, value) in [
            ("v", json!(2)),
            ("v", json!(1.0)),
            ("v", json!("1")),
            ("type", json!("hello")),
            ("source_id", json!("invalid")),
            (
                "source_id",
                json!("22222222-2222-4222-8222-222222222222/11111111-1111-4111-8111-111111111111"),
            ),
            ("occurred_at_ms", json!(1.5)),
            ("occurred_at_ms", json!("1796119200000")),
            ("occurred_at_ms", json!(MAX_SAFE_INTEGER)),
            ("occurred_at_ms", json!(-MAX_SAFE_INTEGER)),
            ("occurred_at_ms", json!(i64::MAX)),
            ("occurred_at_ms", json!(i64::MIN)),
            ("occurred_at_ms", json!(9_223_372_036_855_i64)),
            ("occurred_at_ms", json!(-9_223_372_036_855_i64)),
            ("token", json!("must not appear in events")),
        ] {
            let mut message = base.clone();
            message[field] = value;
            assert!(
                decode(&message.to_string(), SOURCE).is_err(),
                "accepted {message}"
            );
        }
        for field in ["v", "type", "source_id", "occurred_at_ms", "event"] {
            let mut message = base.clone();
            message.as_object_mut().unwrap().remove(field);
            assert!(decode(&message.to_string(), SOURCE).is_err());
        }
        for millis in [-9_223_372_036_854_i64, -1, 0, 9_223_372_036_854] {
            let mut message = base.clone();
            message["occurred_at_ms"] = json!(millis);
            assert_eq!(
                observation(&message).occurred_at.unix_timestamp_nanos(),
                i128::from(millis) * 1_000_000
            );
        }
        for source in [
            "",
            "a/b",
            "11111111111141118111111111111111/22222222222242228222222222222222",
            &format!("{SOURCE}/extra"),
        ] {
            assert!(!valid_source_id(source));
        }
        assert!(valid_source_id(SOURCE));
    }

    #[test]
    fn validates_controls_and_rejects_repeated_handshake() {
        for text in [
            "{",
            "[]",
            "null",
            r#"{"v":1,"type":"ready"}"#,
            r#"{"v":1,"type":"hello","token":"secret"}"#,
            r#"{"v":1,"type":"ping","id":""}"#,
            r#"{"v":1,"type":"pong","id":1}"#,
            r#"{"v":2,"type":"ping","id":"x"}"#,
            r#"{"v":1,"type":"ping","id":"x","event":{}}"#,
            r#"{"v":1,"type":"embedding_settings","enabled":"true"}"#,
            r#"{"v":1,"type":"embedding_settings"}"#,
            r#"{"v":2,"type":"embedding_settings","enabled":true}"#,
            r#"{"v":1,"v":1,"type":"ping","id":"x"}"#,
        ] {
            assert!(decode(text, SOURCE).is_err(), "accepted {text}");
        }
        assert!(
            matches!(decode(r#"{"v":1,"type":"ping","id":"🦀"}"#, SOURCE).unwrap(), Incoming::Ping(id) if id == "🦀")
        );
        assert!(
            matches!(decode(r#"{"v":1,"type":"pong","id":"x"}"#, SOURCE).unwrap(), Incoming::Pong(id) if id == "x")
        );
        for enabled in [true, false] {
            let text = format!(r#"{{"v":1,"type":"embedding_settings","enabled":{enabled}}}"#);
            assert!(matches!(
                decode(&text, SOURCE).unwrap(),
                Incoming::EmbeddingSettings(value) if value == enabled
            ));
        }
        assert!(matches!(
            decode(
                r#"{"v":1,"type":"error","code":"failed","message":"peer text"}"#,
                SOURCE
            )
            .unwrap(),
            Incoming::PeerError
        ));
    }
}
