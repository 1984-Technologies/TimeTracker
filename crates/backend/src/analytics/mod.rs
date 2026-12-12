pub mod classifier;
pub mod detectors;
pub mod model;
pub mod ports;
pub mod probabilistic;
pub mod timeline;

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use time::OffsetDateTime;
use timetracker_model::{DeviceId, UserId};

pub use model::{
    ActivityCategory, ActivitySegment, AnalyticsError, AnalyticsReport, AnomalyFlag,
    ConfidenceTimelinePoint, DetectorVerdict, DistributionPoint, HumanConfidenceDistribution,
    InputBucket, KinematicDistributionBucket, KinematicDistributions, KinematicFeatures,
    ProjectBreakdown, ProjectTimeDistribution, TaskTimeDistribution, TelemetryEvent, TelemetryKind,
    WorkContext,
};
pub use ports::{ActivityClassifier, AuthenticityDetector, TelemetrySource};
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
        self.analyze_user_filtered(user_id, start, end, None).await
    }

    pub async fn analyze_user_filtered(
        &self,
        user_id: UserId,
        start: OffsetDateTime,
        end: OffsetDateTime,
        excluded_devices: Option<&HashSet<DeviceId>>,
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
                overall_human_confidence: None,
                verdicts: Vec::new(),
                project_distributions: Vec::new(),
                task_distributions: Vec::new(),
                confidence_timeline: Vec::new(),
                human_confidence_distribution: None,
                kinematic_distributions: None,
            });
        }

        let mut events = self
            .source
            .fetch_stream(user_id, start, effective_end)
            .await?;
        if let Some(excluded) = excluded_devices
            && !excluded.is_empty()
        {
            events.retain(|event| !excluded.contains(&event.device_id));
        }
        let segments = build_timeline(events, start, effective_end, self.classifier.as_ref());
        let mut active_work = Duration::ZERO;
        let mut idle_time = Duration::ZERO;
        let mut deep_work = Duration::ZERO;
        let mut communication = Duration::ZERO;
        let mut distraction = Duration::ZERO;
        let mut uncategorized = Duration::ZERO;

        let mut context_switches: u32 = 0;
        let mut prev_active_context: Option<&WorkContext> = None;

        let mut focus_streaks_ms: Vec<u64> = Vec::new();
        let mut current_streak = Duration::ZERO;

        let mut current_deep_streak = Duration::ZERO;
        let mut longest_deep_streak = Duration::ZERO;

        // Ключ — нижний регистр имени проекта, значение — (оригинальное отображаемое имя, длительность)
        let mut project_totals: HashMap<String, (String, Duration)> = HashMap::new();

        for seg in &segments {
            let dur = seg.duration();

            if seg.is_idle {
                idle_time += dur;
                if !current_streak.is_zero() {
                    focus_streaks_ms.push(duration_to_ms(current_streak));
                    current_streak = Duration::ZERO;
                }
                if current_deep_streak > longest_deep_streak {
                    longest_deep_streak = current_deep_streak;
                }
                current_deep_streak = Duration::ZERO;
                prev_active_context = None;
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

            // Дебаунс транзитных 1-секундных переключений фокуса (Alt+Tab / системные попапы)
            if dur < Duration::from_secs(2) {
                current_streak += dur;
            } else {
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
        let active_work_ms = duration_to_ms(active_work);
        let project_distributions =
            probabilistic::compute_project_distributions(&segments, active_work_ms);
        let task_distributions =
            probabilistic::compute_task_distributions(&segments, active_work_ms);
        let confidence_timeline =
            probabilistic::compute_confidence_timeline(&segments, &verdicts, start, effective_end);
        let human_confidence_distribution = probabilistic::compute_human_confidence_distribution(
            &segments,
            overall_human_confidence,
        );
        let kinematic_distributions = probabilistic::compute_kinematic_distributions(&segments);

        Ok(AnalyticsReport {
            total_tracked_ms: duration_to_ms(active_work + idle_time),
            active_work_ms,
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
            project_distributions,
            task_distributions,
            confidence_timeline,
            human_confidence_distribution,
            kinematic_distributions,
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
    if values.len().is_multiple_of(2) {
        (values[mid - 1] + values[mid]) / 2
    } else {
        values[mid]
    }
}

fn aggregate_confidence(verdicts: &[DetectorVerdict]) -> Option<f64> {
    if verdicts.is_empty() {
        return None;
    }
    let product = verdicts
        .iter()
        .map(|v| v.human_confidence.clamp(0.0, 1.0))
        .product::<f64>()
        .clamp(0.0, 1.0);
    Some(product)
}

fn is_context_switch(prev: &WorkContext, curr: &WorkContext) -> bool {
    if prev.app_id != curr.app_id {
        return true;
    }
    if let (Some(prev_tab), Some(curr_tab)) = (prev.browser_tab_id, curr.browser_tab_id)
        && (prev.browser_window_id != curr.browser_window_id || prev_tab != curr_tab)
    {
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
    async fn ignores_title_updates_within_same_app_for_context_switches() {
        let dev = DeviceId(Uuid::nil());
        let events = vec![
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

    #[test]
    fn aggregate_confidence_is_none_when_empty_and_zero_when_any_detector_fails() {
        assert_eq!(aggregate_confidence(&[]), None);

        let mixed = vec![
            DetectorVerdict {
                detector: "cadence".to_owned(),
                human_confidence: 1.0,
                flags: Vec::new(),
            },
            DetectorVerdict {
                detector: "kinematics".to_owned(),
                human_confidence: 0.0,
                flags: Vec::new(),
            },
        ];
        assert_eq!(aggregate_confidence(&mixed), Some(0.0));
    }

    #[tokio::test]
    async fn counts_browser_tab_switches_without_titles_as_context_switches() {
        let dev = DeviceId(Uuid::nil());
        let events = vec![
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(0),
                kind: TelemetryKind::WindowFocus {
                    app_id: "org.mozilla.firefox".to_owned(),
                    title: Some("Mozilla Firefox".to_owned()),
                },
            },
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(1),
                kind: TelemetryKind::BrowserTab {
                    source_id: "prof/sess".to_owned(),
                    window_id: 1,
                    tab_id: 10,
                    title: None,
                    domain: None,
                },
            },
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(20),
                kind: TelemetryKind::BrowserTab {
                    source_id: "prof/sess".to_owned(),
                    window_id: 1,
                    tab_id: 11,
                    title: None,
                    domain: None,
                },
            },
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(45),
                kind: TelemetryKind::BrowserTab {
                    source_id: "prof/sess".to_owned(),
                    window_id: 1,
                    tab_id: 12,
                    title: None,
                    domain: None,
                },
            },
        ];

        let engine = AnalyticsEngine::with_defaults(Arc::new(StaticSource(events)));
        let report = engine
            .analyze_user(UserId(Uuid::new_v4()), ts(0), ts(60))
            .await
            .unwrap();

        // 2 переключения вкладок внутри Firefox: 10 -> 11 и 11 -> 12
        assert_eq!(report.context_switches, 2);
    }

    #[tokio::test]
    async fn excludes_filtered_devices_from_analytics() {
        let dev_keep = DeviceId(Uuid::new_v4());
        let dev_drop = DeviceId(Uuid::new_v4());
        let events = vec![
            TelemetryEvent {
                device_id: dev_keep,
                occurred_at: ts(0),
                kind: TelemetryKind::WindowFocus {
                    app_id: "jetbrains-rustrover".to_owned(),
                    title: Some("TimeTracker – mod.rs".to_owned()),
                },
            },
            TelemetryEvent {
                device_id: dev_drop,
                occurred_at: ts(20),
                kind: TelemetryKind::WindowFocus {
                    app_id: "org.telegram.desktop".to_owned(),
                    title: Some("Chat".to_owned()),
                },
            },
        ];

        let mut excluded = HashSet::new();
        excluded.insert(dev_drop);

        let engine = AnalyticsEngine::with_defaults(Arc::new(StaticSource(events)));
        let report = engine
            .analyze_user_filtered(UserId(Uuid::new_v4()), ts(0), ts(60), Some(&excluded))
            .await
            .unwrap();

        assert_eq!(report.deep_work_ms, 60_000);
        assert_eq!(report.communication_ms, 0);
        assert_eq!(report.context_switches, 0);
    }
}
