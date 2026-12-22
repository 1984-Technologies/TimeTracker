pub mod auth;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct DeviceId(pub Uuid);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct EventId(pub Uuid);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct UserId(pub Uuid);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum ObservationType {
    Idle,
    FocusedApplication,
    Keyboard,
    MouseClick,
    MouseMove,
    BrowserActivity,
    MouseKeyboardActivity,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum AdapterStatus {
    Available,
    Unavailable { reason: String },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct KinematicSummary {
    pub trajectory_count: u32,
    pub mean_throughput_mbps: u32,
    pub throughput_variance_mbps2: u32,
    pub mean_velocity_asymmetry_bps: u32,
    pub mean_straightness_ratio_bps: u32,
    pub mean_pre_click_hover_ms: u32,
    pub approach_angle_alignment_bps: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ObservationKind {
    IdleChanged {
        idle: bool,
    },
    FocusedApplicationChanged {
        app_id: String,
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        embedding_gemma_2: Vec<i16>,
    },
    KeyboardButtonPressed {
        key: String,
    },
    MouseClicked {
        button: String,
        x: Option<i32>,
        y: Option<i32>,
    },
    MouseMoved {
        x: i32,
        y: i32,
    },
    SystemSleepChanged {
        sleeping: bool,
    },
    ActiveBrowserTabChanged {
        source_id: String,
        window_id: i64,
        tab_id: i64,
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        domain: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        embedding_gemma_2: Vec<i16>,
    },
    ActiveBrowserTabTitleChanged {
        source_id: String,
        window_id: i64,
        tab_id: i64,
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        domain: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        embedding_gemma_2: Vec<i16>,
    },
    BrowserWindowFocusChanged {
        source_id: String,
        window_id: Option<i64>,
        focused: bool,
    },
    MouseKeyboardActivitySummary {
        keypress_count: u64,
        mouse_click_count: u64,
        mouse_move_count: u64,
        window_duration_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kinematics: Option<KinematicSummary>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    pub occurred_at: OffsetDateTime,
    pub kind: ObservationKind,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum EventKind {
    CollectorStarted,
    CollectorStopped,
    Heartbeat,
    SensorHeartbeat {
        observation_type: ObservationType,
    },
    Observation(ObservationKind),
    AdapterStatus {
        adapter_id: String,
        observation_type: ObservationType,
        status: AdapterStatus,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: EventId,
    pub device_id: DeviceId,
    pub occurred_at: OffsetDateTime,
    pub kind: EventKind,
}

/// Normalizes a hostname supplied by a browser. Full URLs are never stored here.
pub fn normalize_browser_domain(value: &str) -> Option<String> {
    let host = value.trim_end_matches('.');
    if let Some(address) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return address
            .parse::<std::net::Ipv6Addr>()
            .ok()
            .map(|address| format!("[{address}]"));
    }
    (host.len() <= 253
        && host.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        }))
    .then(|| host.to_ascii_lowercase())
}

pub const EMBEDDING_GEMMA_2_DIMENSIONS: usize = 768;
