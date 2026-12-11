pub mod classifier;
pub mod detectors;
pub mod model;
pub mod ports;
pub mod timeline;

use std::{collections::HashMap, sync::Arc, time::Duration};

use time::OffsetDateTime;
use timetracker_model::UserId;

pub use model::{
    ActivityCategory, ActivitySegment, AnalyticsError, AnalyticsReport, AnomalyFlag,
    DetectorVerdict, InputBucket, KinematicFeatures, ProjectBreakdown, TelemetryEvent,
    TelemetryKind, WorkContext,
};
pub use ports::{ActivityClassifier, AuthenticityDetector, TelemetrySource};
pub(crate) use timeline::HEARTBEAT_TIMEOUT;
pub use timeline::build_timeline;

pub struct AnalyticsEngine {
    source: Arc<dyn TelemetrySource>,
    classifier: Arc<dyn ActivityClassifier>,
    detectors: Vec<Arc<dyn AuthenticityDetector>>,
}

impl AnalyticsEngine {
    pub fn new(
        source: Arc<dyn TelemetrySource>,
        classifier: Arc<dyn ActivityClassifier>,
        detectors: Vec<Arc<dyn AuthenticityDetector>>,
    ) -> Self {
        Self {
            source,
            classifier,
            detectors,
        }
    }

    pub async fn analyze_user(
        &self,
        user_id: UserId,
        start: OffsetDateTime,
        end: OffsetDateTime,
    ) -> Result<AnalyticsReport, AnalyticsError> {
        if start > end {
            return Err(AnalyticsError::InvalidRange(
                "start must be <= end".to_owned(),
            ));
        }

        // Не экстраполируем активность в будущее, если `end` задан позже текущего времени
        let effective_end = end.min(OffsetDateTime::now_utc());
        if start >= effective_end {
            return Ok(AnalyticsReport {
                total_tracked_ms: 0,
                active_work_ms: 0,
                idle_time_ms: 0,
                deep_work_ms: 0,
                communication_ms: 0,
                distraction_ms: 0,
                uncategorized_ms: 0,
                context_switches: 0,
                median_focus_streak_ms: 0,
                longest_deep_work_streak_ms: 0,
                projects: Vec::new(),
                overall_human_confidence: 1.0,
                verdicts: Vec::new(),
            });
        }

        let events = self
            .source
            .fetch_stream(user_id, start, effective_end)
            .await?;
        let coverage = timeline::heartbeat_coverage(&events, start, effective_end);
        let segments = timeline::clip_to_heartbeat_coverage(
            build_timeline(events, start, effective_end, self.classifier.as_ref()),
            &coverage,
        );
        let mut active_work = Duration::ZERO;
        let mut idle_time = Duration::ZERO;
        let mut deep_work = Duration::ZERO;
        let mut communication = Duration::ZERO;
        let mut distraction = Duration::ZERO;
        let mut uncategorized = Duration::ZERO;

        let mut context_switches: u32 = 0;
        let mut prev_active_context: Option<&WorkContext> = None;
        let mut previous_end = start;

        let mut focus_streaks_ms: Vec<u64> = Vec::new();
        let mut current_streak = Duration::ZERO;

        let mut current_deep_streak = Duration::ZERO;
        let mut longest_deep_streak = Duration::ZERO;

        // Ключ — нижний регистр имени проекта, значение — (оригинальное отображаемое имя, длительность)
        let mut project_totals: HashMap<String, (String, Duration)> = HashMap::new();

        for seg in &segments {
            let dur = seg.duration();

            if seg.is_idle || previous_end < seg.start {
                if !current_streak.is_zero() {
                    focus_streaks_ms.push(duration_to_ms(current_streak));
                    current_streak = Duration::ZERO;
                }
                if current_deep_streak > longest_deep_streak {
                    longest_deep_streak = current_deep_streak;
                }
                current_deep_streak = Duration::ZERO;
                prev_active_context = None;
            }
            previous_end = seg.end;
            if seg.is_idle {
                idle_time += dur;
                continue;
            }

            active_work += dur;

            match &seg.category {
                ActivityCategory::DeepWork { project } => {
                    deep_work += dur;
                    current_deep_streak += dur;

                    if let Some(proj_name) = project {
                        let key = proj_name.to_ascii_lowercase();
                        project_totals
                            .entry(key)
                            .and_modify(|(_, total)| *total += dur)
                            .or_insert_with(|| (proj_name.clone(), dur));
                    }
                }
                ActivityCategory::Communication => {
                    communication += dur;
                    if current_deep_streak > longest_deep_streak {
                        longest_deep_streak = current_deep_streak;
                    }
                    current_deep_streak = Duration::ZERO;
                }
                ActivityCategory::Distraction => {
                    distraction += dur;
                    if current_deep_streak > longest_deep_streak {
                        longest_deep_streak = current_deep_streak;
                    }
                    current_deep_streak = Duration::ZERO;
                }
                ActivityCategory::Uncategorized => {
                    uncategorized += dur;
                    if current_deep_streak > longest_deep_streak {
                        longest_deep_streak = current_deep_streak;
                    }
                    current_deep_streak = Duration::ZERO;
                }
            }

            match (prev_active_context, seg.context.as_ref()) {
                (Some(prev), Some(curr)) if is_context_switch(prev, curr) => {
                    context_switches += 1;
                    if !current_streak.is_zero() {
                        focus_streaks_ms.push(duration_to_ms(current_streak));
                    }
                    current_streak = dur;
                }
                _ => {
                    current_streak += dur;
                }
            }

            prev_active_context = seg.context.as_ref();
        }

        if !current_streak.is_zero() {
            focus_streaks_ms.push(duration_to_ms(current_streak));
        }
        if current_deep_streak > longest_deep_streak {
            longest_deep_streak = current_deep_streak;
        }

        let median_focus_streak_ms = compute_median(&mut focus_streaks_ms);

        let mut projects: Vec<ProjectBreakdown> = project_totals
            .into_values()
            .map(|(project, duration)| ProjectBreakdown {
                project,
                duration_ms: duration_to_ms(duration),
            })
            .collect();
        projects.sort_by(|a, b| {
            b.duration_ms
                .cmp(&a.duration_ms)
                .then_with(|| a.project.cmp(&b.project))
        });

        let verdicts: Vec<DetectorVerdict> = self
            .detectors
            .iter()
            .filter_map(|detector| detector.evaluate(&segments))
            .collect();

        let overall_human_confidence = aggregate_confidence(&verdicts);

        Ok(AnalyticsReport {
            total_tracked_ms: duration_to_ms(active_work + idle_time),
            active_work_ms: duration_to_ms(active_work),
            idle_time_ms: duration_to_ms(idle_time),
            deep_work_ms: duration_to_ms(deep_work),
            communication_ms: duration_to_ms(communication),
            distraction_ms: duration_to_ms(distraction),
            uncategorized_ms: duration_to_ms(uncategorized),
            context_switches,
            median_focus_streak_ms,
            longest_deep_work_streak_ms: duration_to_ms(longest_deep_streak),
            projects,
            overall_human_confidence,
            verdicts,
        })
    }

    pub fn with_defaults(source: Arc<dyn TelemetrySource>) -> Self {
        Self::new(
            source,
            Arc::new(classifier::RuleBasedClassifier),
            detectors::default_detectors(),
        )
    }
}

fn duration_to_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn compute_median(values: &mut [u64]) -> u64 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    let mid = values.len() / 2;
    if values.len() % 2 == 0 {
        (values[mid - 1] + values[mid]) / 2
    } else {
        values[mid]
    }
}

fn aggregate_confidence(verdicts: &[DetectorVerdict]) -> f64 {
    if verdicts.is_empty() {
        return 1.0;
    }
    let min_score = verdicts
        .iter()
        .map(|v| v.human_confidence.clamp(0.0, 1.0))
        .fold(1.0, f64::min);
    let mean_score = verdicts
        .iter()
        .map(|v| v.human_confidence.clamp(0.0, 1.0))
        .sum::<f64>()
        / (verdicts.len() as f64);

    0.7 * min_score + 0.3 * mean_score
}

fn is_context_switch(prev: &WorkContext, curr: &WorkContext) -> bool {
    if prev.app_id != curr.app_id {
        return true;
    }
    match (&prev.browser_domain, &curr.browser_domain) {
        (Some(a), Some(b)) => a != b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use timetracker_model::DeviceId;
    use uuid::Uuid;

    struct StaticSource(Vec<TelemetryEvent>);

    #[async_trait]
    impl TelemetrySource for StaticSource {
        async fn fetch_stream(
            &self,
            _user_id: UserId,
            _start: OffsetDateTime,
            _end: OffsetDateTime,
        ) -> Result<Vec<TelemetryEvent>, AnalyticsError> {
            Ok(self.0.clone())
        }
    }

    fn ts(sec: i64) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(sec).unwrap()
    }

    #[tokio::test]
    async fn aggregates_projects_and_preserves_deep_work_streak_across_alt_tab() {
        let dev = DeviceId(Uuid::nil());
        let events = vec![
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(0),
                kind: TelemetryKind::Heartbeat,
            },
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(0),
                kind: TelemetryKind::WindowFocus {
                    app_id: "jetbrains-rustrover".to_owned(),
                    title: Some("TimeTracker – mod.rs".to_owned()),
                },
            },
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(30),
                kind: TelemetryKind::WindowFocus {
                    app_id: "org.mozilla.firefox".to_owned(),
                    title: Some("1984-technologies/timetracker: Docs — Mozilla Firefox".to_owned()),
                },
            },
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(60),
                kind: TelemetryKind::WindowFocus {
                    app_id: "jetbrains-rustrover".to_owned(),
                    title: Some("TimeTracker – classifier.rs".to_owned()),
                },
            },
        ];

        let engine = AnalyticsEngine::with_defaults(Arc::new(StaticSource(events)));
        let report = engine
            .analyze_user(UserId(Uuid::new_v4()), ts(0), ts(90))
            .await
            .unwrap();

        assert_eq!(report.deep_work_ms, 90_000);
        assert_eq!(report.median_focus_streak_ms, 30_000);
        assert_eq!(report.longest_deep_work_streak_ms, 90_000);
        assert_eq!(
            report.projects,
            vec![ProjectBreakdown {
                project: "TimeTracker".to_owned(),
                duration_ms: 90_000,
            }]
        );
    }

    #[tokio::test]
    async fn analytics_excludes_heartbeat_gaps_and_breaks_focus_streaks() {
        let dev = DeviceId(Uuid::nil());
        let event = |seconds, kind| TelemetryEvent {
            device_id: dev,
            occurred_at: ts(seconds),
            kind,
        };
        let focus = TelemetryKind::WindowFocus {
            app_id: "jetbrains-rustrover".into(),
            title: Some("Example – main.rs".into()),
        };
        let source = Arc::new(StaticSource(vec![
            event(-30, TelemetryKind::Heartbeat),
            event(-10, focus.clone()),
            event(200, TelemetryKind::Heartbeat),
            event(235, TelemetryKind::IdleState { is_idle: true }),
            event(290, TelemetryKind::Heartbeat),
        ]));
        let engine = AnalyticsEngine::with_defaults(source);
        let user = UserId(Uuid::new_v4());
        let report = engine.analyze_user(user, ts(0), ts(300)).await.unwrap();
        assert_eq!(report.active_work_ms, 95_000);
        assert_eq!(report.deep_work_ms, 95_000);
        assert_eq!(report.idle_time_ms, 65_000);
        assert_eq!(report.total_tracked_ms, 160_000);
        assert_eq!(report.longest_deep_work_streak_ms, 60_000);

        let offline = AnalyticsEngine::with_defaults(Arc::new(StaticSource(vec![event(0, focus)])));
        let report = offline.analyze_user(user, ts(0), ts(300)).await.unwrap();
        assert_eq!(report.total_tracked_ms, 0);
    }

    #[tokio::test]
    async fn ignores_title_updates_within_same_app_for_context_switches() {
        let dev = DeviceId(Uuid::nil());
        let events = vec![
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(0),
                kind: TelemetryKind::Heartbeat,
            },
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(0),
                kind: TelemetryKind::WindowFocus {
                    app_id: "org.telegram.desktop".to_owned(),
                    title: Some("Chat – (100)".to_owned()),
                },
            },
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(10),
                kind: TelemetryKind::WindowFocus {
                    app_id: "org.telegram.desktop".to_owned(),
                    title: Some("(1) Chat – (101)".to_owned()),
                },
            },
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(30),
                kind: TelemetryKind::WindowFocus {
                    app_id: "jetbrains-rustrover".to_owned(),
                    title: Some("TimeTracker – mod.rs".to_owned()),
                },
            },
        ];

        let engine = AnalyticsEngine::with_defaults(Arc::new(StaticSource(events)));
        let report = engine
            .analyze_user(UserId(Uuid::new_v4()), ts(0), ts(60))
            .await
            .unwrap();

        // Только 1 реальное переключение: Telegram -> RustRover
        assert_eq!(report.context_switches, 1);
        assert_eq!(report.median_focus_streak_ms, 30_000);
    }
}
