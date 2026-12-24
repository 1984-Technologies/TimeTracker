use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::Duration,
};

use time::{Duration as TimeDuration, OffsetDateTime};
use timetracker_model::DeviceId;

use super::{
    model::{
        ActivityCategory, ActivitySegment, InputBucket, TabObservation, TelemetryEvent,
        TelemetryKind, WorkContext,
    },
    ports::ActivityClassifier,
};

#[derive(Clone, Debug)]
struct BrowserTab {
    tab_id: i64,
    observation: TabObservation,
    title: Option<String>,
    domain: Option<String>,
    embedding_gemma_2: Arc<[i16]>,
}

#[derive(Clone, Debug, Default)]
struct TrackerState {
    session_active: bool,
    is_idle: bool,
    window_app_id: Option<String>,
    window_title: Option<String>,
    window_observation: Option<TabObservation>,
    window_embedding: Arc<[i16]>,
    browser_tabs: HashMap<(String, i64), BrowserTab>,
    focused_browser: Option<(String, i64)>,
}

impl TrackerState {
    fn apply(&mut self, kind: &TelemetryKind) {
        match kind {
            TelemetryKind::Heartbeat => {}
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
            TelemetryKind::WindowFocus {
                app_id,
                title,
                observation,
                embedding_gemma_2,
            } => {
                self.session_active = true;
                self.window_app_id = Some(app_id.clone());
                self.window_title = title.clone();
                self.window_observation = *observation;
                self.window_embedding = Arc::clone(embedding_gemma_2);
            }
            TelemetryKind::BrowserTab {
                observation,
                source_id,
                window_id,
                tab_id,
                title,
                domain,
                embedding_gemma_2,
                ..
            } => {
                self.session_active = true;
                self.browser_tabs.insert(
                    (source_id.clone(), *window_id),
                    BrowserTab {
                        tab_id: *tab_id,
                        observation: *observation,
                        title: title.clone(),
                        domain: domain.clone(),
                        embedding_gemma_2: Arc::clone(embedding_gemma_2),
                    },
                );
            }
            TelemetryKind::BrowserFocus {
                source_id,
                window_id,
                focused,
            } => {
                self.session_active = true;
                if *focused {
                    self.focused_browser = window_id.map(|id| (source_id.clone(), id));
                } else if self
                    .focused_browser
                    .as_ref()
                    .is_some_and(|(source, _)| source == source_id)
                {
                    self.focused_browser = None;
                }
            }
            TelemetryKind::InputSummary(_) => {
                self.session_active = true;
            }
        }
    }

    fn current_context(&self) -> Option<WorkContext> {
        let app_id = self
            .window_app_id
            .clone()
            .or_else(|| self.focused_browser.as_ref().map(|_| "browser".to_owned()))?;

        let tab = if is_browser_app(&app_id) || app_id == "browser" {
            self.focused_browser
                .as_ref()
                .and_then(|window| self.browser_tabs.get(window))
        } else {
            None
        };

        if app_id.is_empty() {
            return None;
        }
        Some(WorkContext {
            app_id,
            window_title: self.window_title.clone(),
            browser_domain: tab.and_then(|tab| tab.domain.clone()),
            browser_title: tab.and_then(|tab| tab.title.clone()),
            browser_window_id: tab.and_then(|_| self.focused_browser.as_ref().map(|(_, id)| *id)),
            browser_tab_id: tab.map(|tab| tab.tab_id),
            tab_observation: tab.map(|tab| tab.observation).or(self.window_observation),
            embedding_gemma_2: tab
                .map(|tab| Arc::clone(&tab.embedding_gemma_2))
                .unwrap_or_else(|| Arc::clone(&self.window_embedding)),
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

/// Строит непрерывный таймлайн активности на интервале `[range_start, range_end]`
/// для потока телеметрии **одного устройства**.
/// События с `occurred_at <= range_start` используются для прогрева начального состояния.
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
            TelemetryKind::Heartbeat => {}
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

/// Разбивает поток событий по `device_id` и строит независимый таймлайн
/// с собственным `heartbeat_coverage` для каждого устройства.
#[allow(dead_code)]
pub(super) fn build_device_timelines(
    events: Vec<TelemetryEvent>,
    range_start: OffsetDateTime,
    range_end: OffsetDateTime,
    classifier: &dyn ActivityClassifier,
) -> Vec<(DeviceId, Vec<ActivitySegment>)> {
    let mut by_device: BTreeMap<uuid::Uuid, Vec<TelemetryEvent>> = BTreeMap::new();
    for event in events {
        by_device.entry(event.device_id.0).or_default().push(event);
    }

    by_device
        .into_iter()
        .map(|(device_uuid, dev_events)| {
            let coverage = heartbeat_coverage(&dev_events, range_start, range_end);
            let segments = clip_to_heartbeat_coverage(
                build_timeline(dev_events, range_start, range_end, classifier),
                &coverage,
            );
            (DeviceId(device_uuid), segments)
        })
        .collect()
}

fn category_rank(category: &ActivityCategory) -> u8 {
    match category {
        ActivityCategory::DeepWork { project: Some(_) } => 5,
        ActivityCategory::DeepWork { project: None } => 4,
        ActivityCategory::Communication => 3,
        ActivityCategory::Uncategorized => 2,
        ActivityCategory::Distraction => 1,
    }
}

fn has_overlapping_bucket(
    segment: &ActivitySegment,
    t0: OffsetDateTime,
    t1: OffsetDateTime,
    buckets_sorted: bool,
) -> bool {
    if buckets_sorted {
        let idx = segment.buckets.partition_point(|b| b.occurred_at <= t0);
        segment
            .buckets
            .get(idx)
            .is_some_and(|b| b.occurred_at <= t1)
    } else {
        segment
            .buckets
            .iter()
            .any(|bucket| bucket.occurred_at > t0 && bucket.occurred_at <= t1)
    }
}

/// Объединяет независимые per-device таймлайны в единый пользовательский таймлайн
/// (interval union без двойного учёта времени). При перекрытии приоритет отдаётся
/// активному состоянию и более значимой категории работы.
pub(super) fn merge_device_timelines(
    device_timelines: &[&[ActivitySegment]],
) -> Vec<ActivitySegment> {
    merge_device_timelines_with_sources(device_timelines).0
}

pub(super) fn merge_device_timelines_with_sources(
    device_timelines: &[&[ActivitySegment]],
) -> (Vec<ActivitySegment>, Vec<usize>) {
    if device_timelines.is_empty() {
        return (Vec::new(), Vec::new());
    }
    if device_timelines.len() == 1 {
        return (
            device_timelines[0].to_vec(),
            vec![0; device_timelines[0].len()],
        );
    }

    let timelines_sorted = device_timelines.iter().all(|timeline| {
        timeline
            .windows(2)
            .all(|w| w[0].start <= w[0].end && w[0].end <= w[1].start)
    });
    let buckets_sorted = device_timelines.iter().all(|timeline| {
        timeline.iter().all(|seg| {
            seg.buckets
                .windows(2)
                .all(|w| w[0].occurred_at <= w[1].occurred_at)
        })
    });

    let mut boundaries: Vec<OffsetDateTime> = device_timelines
        .iter()
        .flat_map(|segments| segments.iter().flat_map(|seg| [seg.start, seg.end]))
        .collect();
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut merged: Vec<ActivitySegment> = Vec::new();
    let mut sources = Vec::new();
    let mut cursors = vec![0usize; device_timelines.len()];

    for window in boundaries.windows(2) {
        let t0 = window[0];
        let t1 = window[1];
        if t0 >= t1 {
            continue;
        }

        let mut winner: Option<&ActivitySegment> = None;
        let mut source = 0;
        let mut winner_key: Option<(bool, u8, bool)> = None;

        if timelines_sorted {
            for (device_index, timeline) in device_timelines.iter().enumerate() {
                let cursor = &mut cursors[device_index];
                while *cursor < timeline.len() && timeline[*cursor].end <= t0 {
                    *cursor += 1;
                }
                if let Some(seg) = timeline.get(*cursor)
                    && seg.start <= t0
                    && seg.end >= t1
                {
                    let key = (
                        !seg.is_idle,
                        category_rank(&seg.category),
                        has_overlapping_bucket(seg, t0, t1, buckets_sorted),
                    );
                    if winner_key.is_none_or(|best| key > best) {
                        winner = Some(seg);
                        source = device_index;
                        winner_key = Some(key);
                    }
                }
            }
        } else {
            for (device_index, timeline) in device_timelines.iter().enumerate() {
                for seg in *timeline {
                    if seg.start <= t0 && seg.end >= t1 {
                        let key = (
                            !seg.is_idle,
                            category_rank(&seg.category),
                            has_overlapping_bucket(seg, t0, t1, buckets_sorted),
                        );
                        if winner_key.is_none_or(|best| key > best) {
                            winner = Some(seg);
                            source = device_index;
                            winner_key = Some(key);
                        }
                    }
                }
            }
        }

        let Some(winner) = winner else {
            continue;
        };

        if let Some(last) = merged.last_mut()
            && sources.last() == Some(&source)
            && last.end == t0
            && last.is_idle == winner.is_idle
            && last.context == winner.context
            && last.category == winner.category
        {
            last.end = t1;
        } else {
            sources.push(source);
            merged.push(ActivitySegment {
                start: t0,
                end: t1,
                is_idle: winner.is_idle,
                context: winner.context.clone(),
                category: winner.category.clone(),
                buckets: Vec::new(),
            });
        }
    }

    (merged, sources)
}

pub(crate) const HEARTBEAT_TIMEOUT: TimeDuration = TimeDuration::seconds(90);

pub(super) fn heartbeat_coverage(
    events: &[TelemetryEvent],
    from: OffsetDateTime,
    to: OffsetDateTime,
) -> Vec<(OffsetDateTime, OffsetDateTime)> {
    let mut heartbeats: Vec<_> = events
        .iter()
        .filter(|event| matches!(event.kind, TelemetryKind::Heartbeat))
        .map(|event| event.occurred_at)
        .filter(|&at| at < to && at + HEARTBEAT_TIMEOUT > from)
        .collect();
    heartbeats.sort_unstable();
    let mut coverage: Vec<(_, OffsetDateTime)> = Vec::new();
    for at in heartbeats {
        let start = at.max(from);
        let end = (at + HEARTBEAT_TIMEOUT).min(to);
        if let Some(previous) = coverage.last_mut()
            && start <= previous.1
        {
            previous.1 = end;
        } else {
            coverage.push((start, end));
        }
    }
    coverage
}

pub(super) fn clip_to_heartbeat_coverage(
    segments: Vec<ActivitySegment>,
    coverage: &[(OffsetDateTime, OffsetDateTime)],
) -> Vec<ActivitySegment> {
    let mut covered = Vec::new();
    let mut windows = coverage.iter().peekable();
    for segment in segments {
        while let Some(&&(from, to)) = windows.peek() {
            if from >= segment.end {
                break;
            }
            let start = segment.start.max(from);
            let end = segment.end.min(to);
            if start < end {
                covered.push(ActivitySegment {
                    start,
                    end,
                    is_idle: segment.is_idle,
                    context: segment.context.clone(),
                    category: segment.category.clone(),
                    buckets: segment
                        .buckets
                        .iter()
                        .filter(|bucket| bucket.occurred_at > start && bucket.occurred_at <= end)
                        .cloned()
                        .collect(),
                });
            }
            if to > segment.end {
                break;
            }
            windows.next();
        }
    }
    covered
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
    let context = state.current_context();
    let category = context
        .as_ref()
        .map_or(ActivityCategory::Uncategorized, |ctx| {
            classifier.classify(ctx)
        });

    // Склеиваем соседние сегменты с идентичным состоянием и категорией
    if let Some(last) = segments.last_mut()
        && last.end == start
        && last.is_idle == state.is_idle
        && last.context == context
        && last.category == category
    {
        last.end = end;
        last.buckets.extend(buckets);
        return;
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
                    observation: None,
                    embedding_gemma_2: Arc::default(),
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
                    observation: None,
                    embedding_gemma_2: Arc::default(),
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
        assert_eq!(segments[2].context.as_ref().unwrap().app_id, "firefox");
    }

    #[test]
    fn detaches_browser_tab_when_switching_to_ide() {
        let events = vec![
            ev(
                100,
                TelemetryKind::BrowserTab {
                    observation: TabObservation {
                        device_id: DeviceId(Uuid::nil()),
                        event_id: timetracker_model::EventId(Uuid::new_v4()),
                    },
                    source_id: "prof/sess".to_owned(),
                    window_id: 1,
                    tab_id: 10,
                    title: Some("YouTube".to_owned()),
                    domain: Some("youtube.com".to_owned()),
                    embedding_gemma_2: Arc::default(),
                },
            ),
            ev(
                100,
                TelemetryKind::BrowserFocus {
                    source_id: "prof/sess".to_owned(),
                    window_id: Some(1),
                    focused: true,
                },
            ),
            ev(
                110,
                TelemetryKind::BrowserTab {
                    observation: TabObservation {
                        device_id: DeviceId(Uuid::nil()),
                        event_id: timetracker_model::EventId(Uuid::new_v4()),
                    },
                    source_id: "prof/sess".to_owned(),
                    window_id: 2,
                    tab_id: 20,
                    title: Some("Background".to_owned()),
                    domain: Some("example.org".to_owned()),
                    embedding_gemma_2: Arc::default(),
                },
            ),
            ev(
                120,
                TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Arc::default(),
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
        let browser = segments[0].context.as_ref().unwrap();
        assert_eq!(browser.browser_window_id, Some(1));
        assert_eq!(browser.browser_tab_id, Some(10));
        let desktop = segments[1].context.as_ref().unwrap();
        assert!(desktop.browser_domain.is_none());
        assert_eq!(desktop.browser_tab_id, None);
    }
    #[test]
    fn wakes_from_idle_on_non_empty_input_and_preserves_buckets_on_same_timestamp() {
        let events = vec![
            ev(
                100,
                TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Default::default(),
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
                    observation: None,
                    embedding_gemma_2: Default::default(),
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

    #[test]
    fn device_timelines_isolate_state_and_heartbeats() {
        let dev_a = DeviceId(uuid::Uuid::from_u128(1));
        let dev_b = DeviceId(uuid::Uuid::from_u128(2));
        let ev_dev = |device_id, sec, kind| TelemetryEvent {
            device_id,
            occurred_at: ts(sec),
            kind,
        };

        let events = vec![
            ev_dev(dev_a, 0, TelemetryKind::Heartbeat),
            ev_dev(
                dev_a,
                0,
                TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Default::default(),
                    app_id: "jetbrains-rustrover".to_owned(),
                    title: Some("TimeTracker – main.rs".to_owned()),
                },
            ),
            // Device B gets heartbeat and immediately goes idle/stops — must not affect Device A.
            ev_dev(dev_b, 10, TelemetryKind::Heartbeat),
            ev_dev(dev_b, 10, TelemetryKind::IdleState { is_idle: true }),
            ev_dev(dev_b, 20, TelemetryKind::SessionBoundary { active: false }),
        ];

        let timelines = build_device_timelines(events, ts(0), ts(60), &StubClassifier);
        assert_eq!(timelines.len(), 2);

        let segs_a = &timelines
            .iter()
            .find(|(id, _)| *id == dev_a)
            .expect("device A timeline")
            .1;
        assert_eq!(segs_a.len(), 1);
        assert!(!segs_a[0].is_idle);
        assert_eq!(segs_a[0].start, ts(0));
        assert_eq!(segs_a[0].end, ts(60));

        let segs_b = &timelines
            .iter()
            .find(|(id, _)| *id == dev_b)
            .expect("device B timeline")
            .1;
        assert_eq!(segs_b.len(), 1);
        assert!(segs_b[0].is_idle);
        assert_eq!(segs_b[0].start, ts(10));
        assert_eq!(segs_b[0].end, ts(20));
    }

    #[test]
    fn merge_device_timelines_unions_overlap_and_prefers_deep_work() {
        let deep_work = ActivitySegment {
            start: ts(0),
            end: ts(60),
            is_idle: false,
            context: Some(WorkContext {
                app_id: "code".to_owned(),
                window_title: Some("TimeTracker — lib.rs".to_owned()),
                browser_domain: None,
                browser_title: None,
                browser_window_id: None,
                browser_tab_id: None,
                tab_observation: None,
                embedding_gemma_2: Default::default(),
            }),
            category: ActivityCategory::DeepWork {
                project: Some("TimeTracker".to_owned()),
            },
            buckets: Vec::new(),
        };
        let distraction = ActivitySegment {
            start: ts(20),
            end: ts(90),
            is_idle: false,
            context: Some(WorkContext {
                app_id: "spotify".to_owned(),
                window_title: None,
                browser_domain: None,
                browser_title: None,
                browser_window_id: None,
                browser_tab_id: None,
                tab_observation: None,
                embedding_gemma_2: Default::default(),
            }),
            category: ActivityCategory::Distraction,
            buckets: Vec::new(),
        };
        let idle = ActivitySegment {
            start: ts(0),
            end: ts(30),
            is_idle: true,
            context: None,
            category: ActivityCategory::Uncategorized,
            buckets: Vec::new(),
        };

        let a = [deep_work];
        let b = [idle, distraction];
        let merged = merge_device_timelines(&[&a, &b]);

        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].start, ts(0));
        assert_eq!(merged[0].end, ts(60));
        assert!(!merged[0].is_idle);
        assert_eq!(
            merged[0].category,
            ActivityCategory::DeepWork {
                project: Some("TimeTracker".to_owned())
            }
        );

        assert_eq!(merged[1].start, ts(60));
        assert_eq!(merged[1].end, ts(90));
        assert!(!merged[1].is_idle);
        assert_eq!(merged[1].category, ActivityCategory::Distraction);
    }

    fn naive_merge_device_timelines_with_sources(
        device_timelines: &[&[ActivitySegment]],
    ) -> (Vec<ActivitySegment>, Vec<usize>) {
        if device_timelines.is_empty() {
            return (Vec::new(), Vec::new());
        }
        if device_timelines.len() == 1 {
            return (
                device_timelines[0].to_vec(),
                vec![0; device_timelines[0].len()],
            );
        }
        let mut boundaries: Vec<OffsetDateTime> = device_timelines
            .iter()
            .flat_map(|segments| segments.iter().flat_map(|seg| [seg.start, seg.end]))
            .collect();
        boundaries.sort_unstable();
        boundaries.dedup();
        let mut merged: Vec<ActivitySegment> = Vec::new();
        let mut sources = Vec::new();
        for window in boundaries.windows(2) {
            let t0 = window[0];
            let t1 = window[1];
            if t0 >= t1 {
                continue;
            }
            let mut winner: Option<&ActivitySegment> = None;
            let mut source = 0;
            let mut winner_key: Option<(bool, u8, bool)> = None;
            for (device_index, timeline) in device_timelines.iter().enumerate() {
                for seg in *timeline {
                    if seg.start <= t0 && seg.end >= t1 {
                        let key = (
                            !seg.is_idle,
                            category_rank(&seg.category),
                            has_overlapping_bucket(seg, t0, t1, false),
                        );
                        if winner_key.is_none_or(|best| key > best) {
                            winner = Some(seg);
                            source = device_index;
                            winner_key = Some(key);
                        }
                    }
                }
            }
            let Some(winner) = winner else {
                continue;
            };
            if let Some(last) = merged.last_mut()
                && sources.last() == Some(&source)
                && last.end == t0
                && last.is_idle == winner.is_idle
                && last.context == winner.context
                && last.category == winner.category
            {
                last.end = t1;
            } else {
                sources.push(source);
                merged.push(ActivitySegment {
                    start: t0,
                    end: t1,
                    is_idle: winner.is_idle,
                    context: winner.context.clone(),
                    category: winner.category.clone(),
                    buckets: Vec::new(),
                });
            }
        }
        (merged, sources)
    }

    #[test]
    fn merge_device_timelines_matches_naive_reference_with_buckets_and_gaps() {
        let mk_seg =
            |start: i64, end: i64, is_idle: bool, category: ActivityCategory, bucket_ts: &[i64]| {
                ActivitySegment {
                    start: ts(start),
                    end: ts(end),
                    is_idle,
                    context: Some(WorkContext {
                        app_id: "app".to_owned(),
                        window_title: None,
                        browser_domain: None,
                        browser_title: None,
                        browser_window_id: None,
                        browser_tab_id: None,
                        tab_observation: None,
                        embedding_gemma_2: Default::default(),
                    }),
                    category,
                    buckets: bucket_ts
                        .iter()
                        .map(|&t| InputBucket {
                            occurred_at: ts(t),
                            duration: Duration::from_secs(10),
                            keypress_count: 1,
                            mouse_click_count: 0,
                            mouse_move_count: 0,
                            kinematics: None,
                        })
                        .collect(),
                }
            };

        let dev1 = [
            mk_seg(0, 30, false, ActivityCategory::Communication, &[10, 25]),
            mk_seg(40, 80, true, ActivityCategory::Uncategorized, &[]),
            mk_seg(
                80,
                120,
                false,
                ActivityCategory::DeepWork {
                    project: Some("P".into()),
                },
                &[95],
            ),
        ];
        let dev2 = [
            mk_seg(10, 50, false, ActivityCategory::Communication, &[35]),
            mk_seg(
                60,
                90,
                false,
                ActivityCategory::DeepWork { project: None },
                &[70],
            ),
            mk_seg(
                90,
                110,
                false,
                ActivityCategory::DeepWork {
                    project: Some("P".into()),
                },
                &[100],
            ),
        ];
        let dev3 = [
            mk_seg(20, 60, false, ActivityCategory::Distraction, &[25]),
            mk_seg(100, 130, false, ActivityCategory::Uncategorized, &[]),
        ];

        let actual = merge_device_timelines_with_sources(&[&dev1, &dev2, &dev3]);
        let expected = naive_merge_device_timelines_with_sources(&[&dev1, &dev2, &dev3]);
        assert_eq!(actual, expected);
    }
}
