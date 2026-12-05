use time::OffsetDateTime;
use timetracker_model::{Observation, ObservationKind};

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone)]
pub enum Incoming {
    Observation(Observation),
    Ping(String),
    Pong(String),
    PeerError,
}

pub fn valid_source_id(source_id: &str) -> bool {
    !source_id.is_empty()
        && source_id.len() <= 256
        && !source_id.contains(char::is_whitespace)
        && !source_id.chars().any(|c| c.is_control())
        && source_id.contains('/')
}

pub fn decode(text: &str, default_source_id: &str) -> Result<Incoming, &'static str> {
    let val: serde_json::Value =
        serde_json::from_str(text).map_err(|_| "Failed to parse JSON payload")?;

    let obj = val.as_object().ok_or("Expected JSON object")?;

    let msg_type = obj
        .get("type")
        .and_then(|v| v.as_str())
        .ok_or("Missing message type")?;

    match msg_type {
        "ping" => {
            let id = obj
                .get("id")
                .map(|v| match v {
                    serde_json::Value::String(s) => s.clone(),
                    _ => v.to_string(),
                })
                .unwrap_or_default();
            Ok(Incoming::Ping(id))
        }
        "pong" => {
            let id = obj
                .get("id")
                .map(|v| match v {
                    serde_json::Value::String(s) => s.clone(),
                    _ => v.to_string(),
                })
                .unwrap_or_default();
            Ok(Incoming::Pong(id))
        }
        "error" | "peer_error" => Ok(Incoming::PeerError),
        "event" => {
            let source_id = obj
                .get("source_id")
                .and_then(|v| v.as_str())
                .unwrap_or(default_source_id)
                .to_string();

            let occurred_at_ms = obj
                .get("occurred_at_ms")
                .and_then(|v| v.as_i64())
                .ok_or("Missing occurred_at_ms")?;

            let occurred_at =
                OffsetDateTime::from_unix_timestamp_nanos(occurred_at_ms as i128 * 1_000_000)
                    .map_err(|_| "Invalid timestamp")?;

            let event_obj = obj
                .get("event")
                .and_then(|v| v.as_object())
                .ok_or("Missing or invalid event body")?;

            let kind_str = event_obj
                .get("kind")
                .or_else(|| event_obj.get("type"))
                .and_then(|v| v.as_str())
                .ok_or("Missing kind in event body")?;

            let kind = match kind_str {
                "active_tab_changed" | "active_browser_tab_changed" => {
                    let window_id = event_obj
                        .get("window_id")
                        .and_then(|v| v.as_i64())
                        .ok_or("Missing window_id")?;
                    let tab_id = event_obj
                        .get("tab_id")
                        .and_then(|v| v.as_i64())
                        .ok_or("Missing tab_id")?;
                    let title = event_obj
                        .get("title")
                        .and_then(|v| v.as_str())
                        .map(ToString::to_string);
                    ObservationKind::ActiveBrowserTabChanged {
                        source_id,
                        window_id,
                        tab_id,
                        title,
                    }
                }
                "active_tab_title_changed" | "active_browser_tab_title_changed" => {
                    let window_id = event_obj
                        .get("window_id")
                        .and_then(|v| v.as_i64())
                        .ok_or("Missing window_id")?;
                    let tab_id = event_obj
                        .get("tab_id")
                        .and_then(|v| v.as_i64())
                        .ok_or("Missing tab_id")?;
                    let title = event_obj
                        .get("title")
                        .and_then(|v| v.as_str())
                        .map(ToString::to_string);
                    ObservationKind::ActiveBrowserTabTitleChanged {
                        source_id,
                        window_id,
                        tab_id,
                        title,
                    }
                }
                "window_focus_changed" | "browser_window_focus_changed" => {
                    let window_id = event_obj.get("window_id").and_then(|v| v.as_i64());
                    let focused = event_obj
                        .get("focused")
                        .and_then(|v| v.as_bool())
                        .ok_or("Missing focused")?;
                    ObservationKind::BrowserWindowFocusChanged {
                        source_id,
                        window_id,
                        focused,
                    }
                }
                _ => {
                    let mut try_obj = event_obj.clone();
                    try_obj.insert("source_id".into(), serde_json::Value::String(source_id));
                    serde_json::from_value(serde_json::Value::Object(try_obj))
                        .map_err(|_| "Failed to parse ObservationKind")?
                }
            };

            Ok(Incoming::Observation(Observation { occurred_at, kind }))
        }
        _ => Err("Invalid message type"),
    }
}
