use std::time::Duration;

use time::OffsetDateTime;

use super::{
    model::{
        ActivityCategory, ActivitySegment, InputBucket, TelemetryEvent, TelemetryKind, WorkContext,
    },
    ports::ActivityClassifier,
};

#[derive(Clone, Debug, Default)]
struct TrackerState {
    session_active: bool,
    is_idle: bool,
    window_app_id: Option<String>,
    window_title: Option<String>,
    browser_domain: Option<String>,
    browser_title: Option<String>,
    browser_window_id: Option<i64>,
    browser_tab_id: Option<i64>,
    browser_focused: bool,
}

impl TrackerState {
    fn apply(&mut self, kind: &TelemetryKind) {
        match kind {
            TelemetryKind::SessionBoundary { active } => {
                self.session_active = *active;
                if !active {
                    self.is_idle = false;
                }
            }
            TelemetryKind::IdleState { is_idle } => {
                self.session_active = true;
                self.is_idle = *is_idle;
            }
            TelemetryKind::WindowFocus { app_id, title } => {
                self.session_active = true;
                self.browser_focused = is_browser_app(app_id);
                self.window_app_id = Some(app_id.clone());
                self.window_title = title.clone();
            }
            TelemetryKind::BrowserTab {
                window_id,
                tab_id,
                title,
                domain,
                ..
            } => {
                self.session_active = true;
                self.browser_focused = true;
                let tab_changed = self.browser_window_id != Some(*window_id)
                    || self.browser_tab_id != Some(*tab_id);
                self.browser_window_id = Some(*window_id);
                self.browser_tab_id = Some(*tab_id);
                if tab_changed {
                    self.browser_title = title.clone();
                    self.browser_domain = domain.clone();
                } else {
                    if title.is_some() {
                        self.browser_title = title.clone();
                    }
                    if domain.is_some() {
                        self.browser_domain = domain.clone();
                    }
                }
            }
            TelemetryKind::BrowserFocus { focused, .. } => {
                self.session_active = true;
                self.browser_focused = *focused;
            }
            TelemetryKind::InputSummary(_) => {
                self.session_active = true;
            }
        }
    }

    fn current_context(&self) -> Option<WorkContext> {
        let app_id = self.window_app_id.clone().or_else(|| {
            if self.browser_focused {
                Some("browser".to_owned())
            } else {
                None
            }
        })?;

        let attach_browser = self.browser_focused || is_browser_app(&app_id);

        Some(WorkContext {
            app_id,
            window_title: self.window_title.clone(),
            browser_domain: if attach_browser {
                self.browser_domain.clone()
            } else {
                None
            },
            browser_title: if attach_browser {
                self.browser_title.clone()
            } else {
                None
            },
            browser_window_id: if attach_browser {
                self.browser_window_id
            } else {
                None
            },
            browser_tab_id: if attach_browser {
                self.browser_tab_id
            } else {
                None
            },
        })
    }
}

fn is_browser_app(app_id: &str) -> bool {
    let lower = app_id.to_ascii_lowercase();
    [
        "chrome",
        "chromium",
        "firefox",
        "brave",
        "edge",
        "safari",
        "arc",
        "opera",
        "vivaldi",
        "librewolf",
        "zen",
    ]
    .iter()
    .any(|name| lower.contains(name))
}

/// Строит непрерывный таймлайн активности на интервале `[range_start, range_end]`.
/// События с `occurred_at < range_start` используются для прогрева начального состояния.
pub fn build_timeline(
    mut events: Vec<TelemetryEvent>,
    range_start: OffsetDateTime,
    range_end: OffsetDateTime,
    classifier: &dyn ActivityClassifier,
) -> Vec<ActivitySegment> {
    if range_start >= range_end {
        return Vec::new();
    }

    events.sort_by_key(|e| e.occurred_at);

    let mut state = TrackerState::default();
    let mut cursor = range_start;
    let mut pending_buckets: Vec<InputBucket> = Vec::new();
    let mut segments: Vec<ActivitySegment> = Vec::new();

    for event in events {
        if event.occurred_at > range_end {
            break;
        }

        // Прогреваем состояние по событиям до левой границы интервала
        if event.occurred_at <= range_start {
            state.apply(&event.kind);
            continue;
        }

        match &event.kind {
            TelemetryKind::InputSummary(bucket) => {
                // Игнорируем полностью пустые тики в простое, но сохраняем реальную активность
                let is_non_empty = bucket.keypress_count > 0
                    || bucket.mouse_click_count > 0
                    || bucket.mouse_move_count > 0
                    || bucket.kinematics.is_some();

                if is_non_empty {
                    if state.is_idle {
                        flush_segment(
                            &mut segments,
                            cursor,
                            event.occurred_at,
                            &state,
                            &mut pending_buckets,
                            classifier,
                        );
                        cursor = event.occurred_at;
                        state.is_idle = false;
                        state.session_active = true;
                    } else if !state.session_active {
                        // Если до прихода ввода сессия считалась неактивной, открываем ее с момента ввода
                        cursor = event.occurred_at;
                        state.session_active = true;
                    }
                    pending_buckets.push(bucket.clone());
                }
            }
            _ => {
                flush_segment(
                    &mut segments,
                    cursor,
                    event.occurred_at,
                    &state,
                    &mut pending_buckets,
                    classifier,
                );
                cursor = event.occurred_at;
                state.apply(&event.kind);
            }
        }
    }

    flush_segment(
        &mut segments,
        cursor,
        range_end,
        &state,
        &mut pending_buckets,
        classifier,
    );

    segments
}

fn flush_segment(
    segments: &mut Vec<ActivitySegment>,
    start: OffsetDateTime,
    end: OffsetDateTime,
    state: &TrackerState,
    pending_buckets: &mut Vec<InputBucket>,
    classifier: &dyn ActivityClassifier,
) {
    if !state.session_active {
        pending_buckets.clear();
        return;
    }
    if end <= start {
        return;
    }

    let buckets = std::mem::take(pending_buckets);
    let context = if state.is_idle {
        None
    } else {
        state.current_context()
    };

    let category = match &context {
        Some(ctx) if !state.is_idle => classifier.classify(ctx),
        _ => ActivityCategory::Uncategorized,
    };

    // Склеиваем соседние сегменты с идентичным состоянием и категорией
    if let Some(last) = segments.last_mut() {
        if last.end == start
            && last.is_idle == state.is_idle
            && last.context == context
            && last.category == category
        {
            last.end = end;
            last.buckets.extend(buckets);
            return;
        }
    }

    let duration: Duration = (end - start).try_into().unwrap_or(Duration::ZERO);
    if duration.is_zero() {
        return;
    }

    segments.push(ActivitySegment {
        start,
        end,
        is_idle: state.is_idle,
        context,
        category,
        buckets,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use timetracker_model::DeviceId;
    use uuid::Uuid;

    struct StubClassifier;

    impl ActivityClassifier for StubClassifier {
        fn classify(&self, context: &WorkContext) -> ActivityCategory {
            if context.app_id.contains("code") {
                ActivityCategory::DeepWork {
                    project: Some("timetracker".to_owned()),
                }
            } else {
                ActivityCategory::Uncategorized
            }
        }
    }

    fn ts(sec: i64) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(sec).unwrap()
    }

    fn ev(sec: i64, kind: TelemetryKind) -> TelemetryEvent {
        TelemetryEvent {
            device_id: DeviceId(Uuid::nil()),
            occurred_at: ts(sec),
            kind,
        }
    }

    #[test]
    fn restores_preceding_context_and_attaches_buckets() {
        let events = vec![
            // Событие до начала диапазона (прогрев)
            ev(
                90,
                TelemetryKind::WindowFocus {
                    app_id: "code".to_owned(),
                    title: Some("timeline.rs".to_owned()),
                },
            ),
            // Бакет внутри первого сегмента [100, 125]
            ev(
                110,
                TelemetryKind::InputSummary(InputBucket {
                    occurred_at: ts(110),
                    duration: Duration::from_secs(10),
                    keypress_count: 42,
                    mouse_click_count: 1,
                    mouse_move_count: 15,
                    kinematics: None,
                }),
            ),
            // Смена окна в 125с
            ev(
                125,
                TelemetryKind::WindowFocus {
                    app_id: "firefox".to_owned(),
                    title: Some("Docs".to_owned()),
                },
            ),
            // Переход в idle в 140с
            ev(140, TelemetryKind::IdleState { is_idle: true }),
        ];

        let segments = build_timeline(events, ts(100), ts(160), &StubClassifier);

        assert_eq!(segments.len(), 3);

        // 1. [100, 125] -> code + 1 бакет ввода
        assert_eq!(segments[0].start, ts(100));
        assert_eq!(segments[0].end, ts(125));
        assert!(!segments[0].is_idle);
        assert_eq!(segments[0].buckets.len(), 1);
        assert_eq!(segments[0].buckets[0].keypress_count, 42);
        assert_eq!(
            segments[0].category,
            ActivityCategory::DeepWork {
                project: Some("timetracker".to_owned())
            }
        );

        // 2. [125, 140] -> firefox
        assert_eq!(segments[1].start, ts(125));
        assert_eq!(segments[1].end, ts(140));
        assert!(!segments[1].is_idle);
        assert_eq!(segments[1].context.as_ref().unwrap().app_id, "firefox");

        // 3. [140, 160] -> idle
        assert_eq!(segments[2].start, ts(140));
        assert_eq!(segments[2].end, ts(160));
        assert!(segments[2].is_idle);
        assert!(segments[2].context.is_none());
    }

    #[test]
    fn detaches_browser_tab_when_switching_to_ide() {
        let events = vec![
            ev(
                100,
                TelemetryKind::BrowserTab {
                    source_id: "prof/sess".to_owned(),
                    window_id: 1,
                    tab_id: 10,
                    title: Some("YouTube".to_owned()),
                    domain: Some("youtube.com".to_owned()),
                },
            ),
            ev(
                120,
                TelemetryKind::WindowFocus {
                    app_id: "code".to_owned(),
                    title: Some("main.rs".to_owned()),
                },
            ),
        ];

        let segments = build_timeline(events, ts(100), ts(150), &StubClassifier);

        assert_eq!(segments.len(), 2);
        assert_eq!(
            segments[0]
                .context
                .as_ref()
                .unwrap()
                .browser_domain
                .as_deref(),
            Some("youtube.com")
        );
        assert!(
            segments[1]
                .context
                .as_ref()
                .unwrap()
                .browser_domain
                .is_none()
        );
    }

    #[test]
    fn wakes_from_idle_on_non_empty_input_and_preserves_buckets_on_same_timestamp() {
        let events = vec![
            ev(
                100,
                TelemetryKind::WindowFocus {
                    app_id: "code".to_owned(),
                    title: Some("main.rs".to_owned()),
                },
            ),
            ev(110, TelemetryKind::IdleState { is_idle: true }),
            // Непустой бакет ввода выводит состояние из idle
            ev(
                130,
                TelemetryKind::InputSummary(InputBucket {
                    occurred_at: ts(130),
                    duration: Duration::from_secs(10),
                    keypress_count: 15,
                    mouse_click_count: 1,
                    mouse_move_count: 20,
                    kinematics: None,
                }),
            ),
            // Событие с тем же timestamp (130с) не должно потерять накопленный бакет при flush_segment
            ev(
                130,
                TelemetryKind::WindowFocus {
                    app_id: "code".to_owned(),
                    title: Some("lib.rs".to_owned()),
                },
            ),
        ];

        let segments = build_timeline(events, ts(100), ts(150), &StubClassifier);

        assert_eq!(segments.len(), 3);
        assert!(!segments[0].is_idle);
        assert_eq!(segments[0].start, ts(100));
        assert_eq!(segments[0].end, ts(110));

        assert!(segments[1].is_idle);
        assert_eq!(segments[1].start, ts(110));
        assert_eq!(segments[1].end, ts(130));

        assert!(!segments[2].is_idle);
        assert_eq!(segments[2].start, ts(130));
        assert_eq!(segments[2].end, ts(150));
        assert_eq!(segments[2].buckets.len(), 1);
        assert_eq!(segments[2].buckets[0].keypress_count, 15);
    }
}
