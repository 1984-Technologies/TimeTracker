pub mod app_activity;
pub mod classifier;
pub mod detectors;
pub mod merged_tracks;
pub mod model;
pub mod ports;
pub mod probabilistic;
mod semantic;
pub mod timeline;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use time::OffsetDateTime;
use timetracker_model::{DeviceId, UserId};

pub use model::{
    ActivityCategory, ActivityInterval, ActivityLabel, ActivitySegment, AnalyticsError,
    AnalyticsReport, AnomalyFlag, ClassifierMode, ConfidenceTimelinePoint, DetectorVerdict,
    DeviceAnalyticsReport, DistributionPoint, HumanConfidenceDistribution, InputBucket,
    InputSample, KinematicDistributionBucket, KinematicDistributions, KinematicFeatures,
    ProjectBreakdown, ProjectTimeDistribution, TabCorrection, TabObservation, TaskTimeDistribution,
    TelemetryEvent, TelemetryKind, WorkContext,
};
pub use ports::{ActivityClassifier, AuthenticityDetector, TelemetrySource};
pub(crate) use timeline::HEARTBEAT_TIMEOUT;
pub use timeline::build_timeline;

pub struct AnalyticsEngine {
    source: Arc<dyn TelemetrySource>,
    classifier: Arc<dyn ActivityClassifier>,
    detectors: Vec<Arc<dyn AuthenticityDetector>>,
    confidence_config: detectors::ConfidenceConfig,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UserAnalyticsSummary {
    pub total_tracked_ms: u64,
    pub active_work_ms: u64,
    pub idle_time_ms: u64,
    pub deep_work_ms: u64,
    pub communication_ms: u64,
    pub distraction_ms: u64,
    pub uncategorized_ms: u64,
    pub context_switches: u32,
    pub median_focus_streak_ms: u64,
    pub longest_deep_work_streak_ms: u64,
    pub overall_human_confidence: Option<f64>,
}

type CachedEmbeddingPrediction = (Arc<[i16]>, Option<ActivityCategory>);

#[derive(Default)]
struct EmbeddingPredictionCache(
    std::sync::Mutex<HashMap<TabObservation, CachedEmbeddingPrediction>>,
);

impl EmbeddingPredictionCache {
    fn predict(
        &self,
        context: &WorkContext,
        calibration: &semantic::Calibration,
    ) -> Option<ActivityCategory> {
        if context.embedding_gemma_2.is_empty() {
            return None;
        }
        if let Some(obs) = context.tab_observation {
            if let Some((cached_emb, cached_cat)) = self.0.lock().unwrap().get(&obs)
                && Arc::ptr_eq(cached_emb, &context.embedding_gemma_2)
            {
                return cached_cat.clone();
            }
            let result = calibration
                .personal_prediction(context)
                .or_else(|| semantic::classify(&context.embedding_gemma_2));
            self.0.lock().unwrap().insert(
                obs,
                (Arc::clone(&context.embedding_gemma_2), result.clone()),
            );
            return result;
        }
        calibration
            .personal_prediction(context)
            .or_else(|| semantic::classify(&context.embedding_gemma_2))
    }
}

struct ReportClassifier<'a> {
    mode: ClassifierMode,
    rules: &'a dyn ActivityClassifier,
    calibration: &'a semantic::Calibration,
    app_rules: &'a HashMap<String, ActivityLabel>,
    cache: &'a EmbeddingPredictionCache,
}

impl ActivityClassifier for ReportClassifier<'_> {
    fn classify(&self, context: &WorkContext) -> ActivityCategory {
        let category = self
            .calibration
            .manual_category(context)
            .or_else(|| app_rule(self.app_rules, &context.app_id).and_then(ActivityLabel::category))
            .unwrap_or_else(|| match self.mode {
                ClassifierMode::Rules => self.rules.classify(context),
                ClassifierMode::Embeddings => {
                    let desktop = classifier::classify_desktop(
                        &context.app_id,
                        context.window_title.as_deref(),
                    );
                    if desktop != ActivityCategory::Uncategorized {
                        return desktop;
                    }
                    self.cache
                        .predict(context, self.calibration)
                        .unwrap_or(ActivityCategory::Uncategorized)
                }
            });
        if let ActivityCategory::DeepWork { project: None } = &category
            && let ActivityCategory::DeepWork {
                project: Some(project),
            } = self.rules.classify(context)
        {
            return ActivityCategory::DeepWork {
                project: Some(project),
            };
        }
        category
    }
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
            confidence_config: detectors::ConfidenceConfig::default(),
        }
    }

    /// Compute active time for adjacent UTC boundaries supplied by the caller.
    pub async fn daily_work(
        &self,
        user_id: UserId,
        boundaries: &[OffsetDateTime],
        excluded_devices: Option<&HashSet<DeviceId>>,
    ) -> Result<Vec<u64>, AnalyticsError> {
        if boundaries.len() < 2
            || boundaries.len() > 367
            || boundaries.windows(2).any(|w| w[0] >= w[1])
        {
            return Err(AnalyticsError::InvalidRange(
                "provide 2 to 367 strictly increasing boundaries".into(),
            ));
        }
        let start = boundaries[0];
        let requested_end = boundaries[boundaries.len() - 1];
        if requested_end - start > time::Duration::days(366) {
            return Err(AnalyticsError::InvalidRange(
                "daily work range must not exceed 366 days".into(),
            ));
        }
        let end = requested_end.min(OffsetDateTime::now_utc());
        let mut totals = vec![0; boundaries.len() - 1];
        if start >= end {
            return Ok(totals);
        }
        struct NoClassification;
        impl ActivityClassifier for NoClassification {
            fn classify(&self, _: &WorkContext) -> ActivityCategory {
                ActivityCategory::Uncategorized
            }
        }
        let events = self
            .source
            .fetch_work_stream(user_id, start, end, excluded_devices)
            .await?;
        let mut by_device: BTreeMap<uuid::Uuid, Vec<TelemetryEvent>> = BTreeMap::new();
        for event in events {
            if !excluded_devices.is_some_and(|ids| ids.contains(&event.device_id)) {
                by_device.entry(event.device_id.0).or_default().push(event);
            }
        }
        // The report counts simultaneous active devices once. Union their active intervals.
        let mut active = Vec::new();
        for (_, events) in by_device {
            let coverage = timeline::heartbeat_coverage(&events, start, end);
            for segment in timeline::clip_to_heartbeat_coverage(
                build_timeline(events, start, end, &NoClassification),
                &coverage,
            ) {
                if !segment.is_idle {
                    active.push((segment.start, segment.end));
                }
            }
        }
        active.sort_unstable();
        let mut union: Vec<(OffsetDateTime, OffsetDateTime)> = Vec::new();
        for (start, end) in active {
            if let Some(last) = union.last_mut()
                && start <= last.1
            {
                last.1 = last.1.max(end);
            } else {
                union.push((start, end));
            }
        }
        for (start, end) in union {
            for (index, day) in boundaries.windows(2).enumerate() {
                let left = start.max(day[0]);
                let right = end.min(day[1]);
                if right > left {
                    // Match JavaScript Date.parse, which truncates timestamps to milliseconds.
                    let millis = |t: OffsetDateTime| t.unix_timestamp_nanos().div_euclid(1_000_000);
                    totals[index] += (millis(right) - millis(left)) as u64;
                }
            }
        }
        Ok(totals)
    }

    pub async fn online_users(
        &self,
        since: OffsetDateTime,
    ) -> Result<HashSet<UserId>, AnalyticsError> {
        self.source.online_users(since).await
    }

    /// Lightweight summary-only computation for team overview and role benchmarks.
    /// Produces the exact same scalar KPIs and `overall_human_confidence` as `analyze_user`
    /// while skipping chart intervals, merged tracks, distributions, and input sample lists.
    pub async fn summarize_user(
        &self,
        user_id: UserId,
        start: OffsetDateTime,
        end: OffsetDateTime,
        mode: ClassifierMode,
    ) -> Result<UserAnalyticsSummary, AnalyticsError> {
        if start > end {
            return Err(AnalyticsError::InvalidRange(
                "start must be <= end".to_owned(),
            ));
        }

        let effective_end = end.min(OffsetDateTime::now_utc());
        if start >= effective_end {
            return Ok(UserAnalyticsSummary::default());
        }

        let (events, corrections, app_rules_vec) = tokio::try_join!(
            self.source.fetch_stream(user_id, start, effective_end),
            self.source.tab_corrections(user_id),
            self.source.app_rules(user_id),
        )?;
        let rules_classifier = Arc::clone(&self.classifier);
        let detectors = self.detectors.clone();
        let confidence_config = self.confidence_config.clone();

        tokio::task::spawn_blocking(move || {
            let calibration = if corrections.is_empty() {
                semantic::Calibration::default()
            } else {
                semantic::Calibration::from_corrections(corrections)
            };
            let app_rules: HashMap<_, _> = app_rules_vec.into_iter().collect();
            let embedding_cache = EmbeddingPredictionCache::default();
            let classifier = ReportClassifier {
                mode,
                rules: rules_classifier.as_ref(),
                calibration: &calibration,
                app_rules: &app_rules,
                cache: &embedding_cache,
            };

            let mut by_device: BTreeMap<uuid::Uuid, Vec<TelemetryEvent>> = BTreeMap::new();
            for event in events {
                by_device.entry(event.device_id.0).or_default().push(event);
            }

            struct SummaryDeviceEntry {
                active_ms: u64,
                total_ms: u64,
                device_id: DeviceId,
                confidence: Option<f64>,
                segments: Vec<ActivitySegment>,
            }
            let mut device_entries: Vec<SummaryDeviceEntry> = Vec::new();

            for (device_uuid, dev_events) in by_device {
                let device_id = DeviceId(device_uuid);
                let has_input = dev_events.iter().any(|event| {
                    matches!(
                        &event.kind,
                        TelemetryKind::InputSummary(bucket)
                            if event.occurred_at >= start
                                && event.occurred_at <= effective_end
                                && !bucket.duration.is_zero()
                    )
                });
                let dev_coverage = timeline::heartbeat_coverage(&dev_events, start, effective_end);
                let dev_segments = timeline::clip_to_heartbeat_coverage(
                    build_timeline(dev_events, start, effective_end, &classifier),
                    &dev_coverage,
                );
                if dev_segments.is_empty() && !has_input {
                    continue;
                }

                let dev_verdicts: Vec<DetectorVerdict> = detectors
                    .iter()
                    .filter_map(|detector| detector.evaluate(&dev_segments))
                    .collect();
                let dev_confidence = aggregate_confidence(&dev_verdicts, &confidence_config);
                let dev_intervals = activity_intervals_cached(
                    &dev_segments,
                    &calibration,
                    &app_rules,
                    &embedding_cache,
                );
                let tracks = merged_tracks::merge(&dev_intervals);
                let stats_segments = apply_merged_classes(&dev_segments, &tracks);
                let dev_summary = summarize_segments(&stats_segments, start);
                let active_ms = duration_to_ms(dev_summary.active_work);
                let total_ms = duration_to_ms(dev_summary.active_work + dev_summary.idle_time);
                device_entries.push(SummaryDeviceEntry {
                    active_ms,
                    total_ms,
                    device_id,
                    confidence: dev_confidence,
                    segments: stats_segments,
                });
            }

            device_entries.sort_by(|a, b| {
                b.active_ms
                    .cmp(&a.active_ms)
                    .then_with(|| b.total_ms.cmp(&a.total_ms))
                    .then_with(|| a.device_id.0.cmp(&b.device_id.0))
            });

            let overall_human_confidence = device_entries
                .iter()
                .filter_map(|entry| entry.confidence)
                .min_by(f64::total_cmp);

            let device_segments: Vec<Vec<ActivitySegment>> = device_entries
                .into_iter()
                .map(|entry| entry.segments)
                .collect();
            let segment_slices: Vec<&[ActivitySegment]> =
                device_segments.iter().map(Vec::as_slice).collect();
            let (merged_segments, merged_sources) =
                timeline::merge_device_timelines_with_sources(&segment_slices);
            let summary =
                summarize_segments_with_sources(&merged_segments, start, Some(&merged_sources));

            UserAnalyticsSummary {
                total_tracked_ms: duration_to_ms(summary.active_work + summary.idle_time),
                active_work_ms: duration_to_ms(summary.active_work),
                idle_time_ms: duration_to_ms(summary.idle_time),
                deep_work_ms: duration_to_ms(summary.deep_work),
                communication_ms: duration_to_ms(summary.communication),
                distraction_ms: duration_to_ms(summary.distraction),
                uncategorized_ms: duration_to_ms(summary.uncategorized),
                context_switches: summary.context_switches,
                median_focus_streak_ms: summary.median_focus_streak_ms,
                longest_deep_work_streak_ms: duration_to_ms(summary.longest_deep_streak),
                overall_human_confidence,
            }
        })
        .await
        .map_err(|err| AnalyticsError::Source(err.to_string()))
    }

    pub async fn analyze_user(
        &self,
        user_id: UserId,
        start: OffsetDateTime,
        end: OffsetDateTime,
        mode: ClassifierMode,
    ) -> Result<AnalyticsReport, AnalyticsError> {
        self.analyze_user_filtered(user_id, start, end, mode, None)
            .await
    }

    pub async fn analyze_user_filtered(
        &self,
        user_id: UserId,
        start: OffsetDateTime,
        end: OffsetDateTime,
        mode: ClassifierMode,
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
                raw_intervals: Vec::new(),
                intervals: Default::default(),
                app_activity: Default::default(),
                input_samples: Vec::new(),
                project_distributions: Vec::new(),
                task_distributions: Vec::new(),
                confidence_timeline: Vec::new(),
                human_confidence_distribution: None,
                kinematic_distributions: None,
                devices: Vec::new(),
            });
        }

        let (events, corrections, app_rules_vec) = tokio::try_join!(
            self.source.fetch_stream(user_id, start, effective_end),
            self.source.tab_corrections(user_id),
            self.source.app_rules(user_id),
        )?;
        let excluded_owned = excluded_devices.cloned();
        let rules_classifier = Arc::clone(&self.classifier);
        let detectors = self.detectors.clone();
        let confidence_config = self.confidence_config.clone();

        tokio::task::spawn_blocking(move || {
            let mut events = events;
            if let Some(excluded) = excluded_owned.as_ref() {
                events.retain(|event| !excluded.contains(&event.device_id));
            }
            let calibration = if corrections.is_empty() {
                semantic::Calibration::default()
            } else {
                semantic::Calibration::from_corrections(corrections)
            };
            let app_rules: HashMap<_, _> = app_rules_vec.into_iter().collect();
            let embedding_cache = EmbeddingPredictionCache::default();
            let classifier = ReportClassifier {
                mode,
                rules: rules_classifier.as_ref(),
                calibration: &calibration,
                app_rules: &app_rules,
                cache: &embedding_cache,
            };

            let mut by_device: BTreeMap<uuid::Uuid, Vec<TelemetryEvent>> = BTreeMap::new();
            for event in events {
                by_device.entry(event.device_id.0).or_default().push(event);
            }

            let mut device_entries: Vec<(
                DeviceAnalyticsReport,
                Vec<ActivitySegment>,
                Vec<ActivitySegment>,
            )> = Vec::new();
            let mut all_input_samples: Vec<InputSample> = Vec::new();

            for (device_uuid, dev_events) in by_device {
                let device_id = DeviceId(device_uuid);
                let dev_input_samples: Vec<InputSample> = dev_events
                    .iter()
                    .filter_map(|event| match &event.kind {
                        TelemetryKind::InputSummary(bucket)
                            if event.occurred_at >= start
                                && event.occurred_at <= effective_end
                                && !bucket.duration.is_zero() =>
                        {
                            Some(InputSample {
                                end: bucket.occurred_at,
                                duration_ms: duration_to_ms(bucket.duration),
                                keys: bucket.keypress_count,
                                clicks: bucket.mouse_click_count,
                                moves: bucket.mouse_move_count,
                            })
                        }
                        _ => None,
                    })
                    .collect();

                let dev_coverage = timeline::heartbeat_coverage(&dev_events, start, effective_end);
                let dev_segments = timeline::clip_to_heartbeat_coverage(
                    build_timeline(dev_events, start, effective_end, &classifier),
                    &dev_coverage,
                );

                if dev_segments.is_empty() && dev_input_samples.is_empty() {
                    continue;
                }

                let dev_verdicts: Vec<DetectorVerdict> = detectors
                    .iter()
                    .filter_map(|detector| detector.evaluate(&dev_segments))
                    .collect();
                let dev_confidence = aggregate_confidence(&dev_verdicts, &confidence_config);
                let dev_confidence_timeline =
                    probabilistic::compute_confidence_timeline_with_config(
                        &dev_segments,
                        &dev_verdicts,
                        start,
                        effective_end,
                        &confidence_config,
                    );
                let dev_human_confidence_distribution =
                    probabilistic::compute_human_confidence_distribution_with_config(
                        &dev_segments,
                        &dev_verdicts,
                        dev_confidence,
                        &confidence_config,
                    );
                let dev_kinematic_distributions =
                    probabilistic::compute_kinematic_distributions(&dev_segments);
                let dev_intervals = activity_intervals_cached(
                    &dev_segments,
                    &calibration,
                    &app_rules,
                    &embedding_cache,
                );
                let tracks = merged_tracks::merge(&dev_intervals);
                let stats_segments = apply_merged_classes(&dev_segments, &tracks);
                let dev_summary = summarize_segments(&stats_segments, start);

                all_input_samples.extend(dev_input_samples.iter().cloned());

                device_entries.push((
                    DeviceAnalyticsReport {
                        device_id,
                        total_tracked_ms: duration_to_ms(
                            dev_summary.active_work + dev_summary.idle_time,
                        ),
                        active_work_ms: duration_to_ms(dev_summary.active_work),
                        idle_time_ms: duration_to_ms(dev_summary.idle_time),
                        deep_work_ms: duration_to_ms(dev_summary.deep_work),
                        communication_ms: duration_to_ms(dev_summary.communication),
                        distraction_ms: duration_to_ms(dev_summary.distraction),
                        uncategorized_ms: duration_to_ms(dev_summary.uncategorized),
                        context_switches: dev_summary.context_switches,
                        median_focus_streak_ms: dev_summary.median_focus_streak_ms,
                        longest_deep_work_streak_ms: duration_to_ms(
                            dev_summary.longest_deep_streak,
                        ),
                        overall_human_confidence: dev_confidence,
                        verdicts: dev_verdicts,
                        intervals: tracks,
                        raw_intervals: dev_intervals,
                        input_samples: dev_input_samples,
                        confidence_timeline: dev_confidence_timeline,
                        human_confidence_distribution: dev_human_confidence_distribution,
                        kinematic_distributions: dev_kinematic_distributions,
                    },
                    stats_segments,
                    dev_segments,
                ));
            }

            device_entries.sort_by(|(a, _, _), (b, _, _)| {
                b.active_work_ms
                    .cmp(&a.active_work_ms)
                    .then_with(|| b.total_tracked_ms.cmp(&a.total_tracked_ms))
                    .then_with(|| a.device_id.0.cmp(&b.device_id.0))
            });

            let mut devices = Vec::new();
            let mut device_segments = Vec::new();
            let mut raw_device_segments = Vec::new();
            for (device, segments, raw) in device_entries {
                devices.push(device);
                device_segments.push(segments);
                raw_device_segments.push(raw);
            }
            let segment_slices: Vec<&[ActivitySegment]> =
                device_segments.iter().map(Vec::as_slice).collect();
            let (merged_segments, merged_sources) =
                timeline::merge_device_timelines_with_sources(&segment_slices);

            let summary =
                summarize_segments_with_sources(&merged_segments, start, Some(&merged_sources));
            let mut projects: Vec<ProjectBreakdown> = summary
                .project_totals
                .into_values()
                .filter(|(_, duration)| *duration >= Duration::from_secs(1))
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

            let overall_human_confidence = devices
                .iter()
                .filter_map(|device| device.overall_human_confidence)
                .min_by(f64::total_cmp);

            let primary_suspicion_device = devices.iter().min_by(|a, b| {
                match (a.overall_human_confidence, b.overall_human_confidence) {
                    (Some(ca), Some(cb)) => ca.total_cmp(&cb),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                }
            });

            let verdicts = primary_suspicion_device
                .map(|d| d.verdicts.clone())
                .unwrap_or_default();
            let confidence_timeline = primary_suspicion_device
                .map(|d| d.confidence_timeline.clone())
                .unwrap_or_default();
            let human_confidence_distribution =
                primary_suspicion_device.and_then(|d| d.human_confidence_distribution.clone());
            let kinematic_distributions =
                primary_suspicion_device.and_then(|d| d.kinematic_distributions.clone());

            let active_work_ms = duration_to_ms(summary.active_work);
            let project_distributions =
                probabilistic::compute_project_distributions(&merged_segments, active_work_ms);
            let task_distributions =
                probabilistic::compute_task_distributions(&merged_segments, active_work_ms);
            let raw_slices: Vec<&[ActivitySegment]> =
                raw_device_segments.iter().map(Vec::as_slice).collect();
            let raw_merged_segments = timeline::merge_device_timelines(&raw_slices);
            let intervals = if devices.len() == 1 {
                devices[0].raw_intervals.clone()
            } else {
                activity_intervals_cached(
                    &raw_merged_segments,
                    &calibration,
                    &app_rules,
                    &embedding_cache,
                )
            };
            all_input_samples.sort_by_key(|sample| sample.end);

            let mut aggregate_tracks = merged_tracks::MergedTracks::default();
            let mut run_start = 0;
            while run_start < merged_segments.len() {
                let mut run_end = run_start + 1;
                while run_end < merged_segments.len()
                    && merged_sources[run_end] == merged_sources[run_start]
                {
                    run_end += 1;
                }
                let run_intervals = activity_intervals_cached(
                    &merged_segments[run_start..run_end],
                    &calibration,
                    &app_rules,
                    &embedding_cache,
                );
                let run_tracks = merged_tracks::merge(&run_intervals);
                aggregate_tracks.apps.extend(run_tracks.apps);
                for segment in &run_intervals {
                    let label = if segment.is_idle {
                        ActivityLabel::Idle
                    } else {
                        segment.label
                    };
                    aggregate_tracks.classes.push(merged_tracks::ClassSpan {
                        start: segment.start,
                        end: segment.end,
                        label,
                        corrected: segment.corrected_label.is_some()
                            || segment.app_rule_label.is_some(),
                    });
                }
                run_start = run_end;
            }

            AnalyticsReport {
                total_tracked_ms: duration_to_ms(summary.active_work + summary.idle_time),
                active_work_ms,
                idle_time_ms: duration_to_ms(summary.idle_time),
                deep_work_ms: duration_to_ms(summary.deep_work),
                communication_ms: duration_to_ms(summary.communication),
                distraction_ms: duration_to_ms(summary.distraction),
                uncategorized_ms: duration_to_ms(summary.uncategorized),
                context_switches: summary.context_switches,
                median_focus_streak_ms: summary.median_focus_streak_ms,
                longest_deep_work_streak_ms: duration_to_ms(summary.longest_deep_streak),
                projects,
                overall_human_confidence,
                verdicts,
                app_activity: app_activity::calculate(&aggregate_tracks, &intervals),
                intervals: aggregate_tracks,
                raw_intervals: intervals,
                input_samples: all_input_samples,
                project_distributions,
                task_distributions,
                confidence_timeline,
                human_confidence_distribution,
                kinematic_distributions,
                devices,
            }
        })
        .await
        .map_err(|err| AnalyticsError::Source(err.to_string()))
    }

    pub async fn set_app_rule(
        &self,
        user_id: UserId,
        app_id: &str,
        label: Option<ActivityLabel>,
    ) -> Result<(), AnalyticsError> {
        self.source
            .set_app_rule(user_id, &app_id.trim().to_ascii_lowercase(), label)
            .await
    }

    pub async fn set_tab_correction(
        &self,
        user_id: UserId,
        observation: TabObservation,
        label: Option<ActivityLabel>,
    ) -> Result<bool, AnalyticsError> {
        self.source
            .set_tab_correction(user_id, observation, label)
            .await
    }

    pub fn with_defaults(source: Arc<dyn TelemetrySource>) -> Self {
        Self::with_confidence_config(source, detectors::ConfidenceConfig::default())
    }

    pub fn with_confidence_config(
        source: Arc<dyn TelemetrySource>,
        confidence_config: detectors::ConfidenceConfig,
    ) -> Self {
        let detectors = detectors::default_detectors_with_config(confidence_config.clone());
        Self {
            source,
            classifier: Arc::new(classifier::RuleBasedClassifier),
            detectors,
            confidence_config,
        }
    }
}

#[cfg(test)]
fn activity_intervals(
    segments: &[ActivitySegment],
    calibration: &semantic::Calibration,
    app_rules: &HashMap<String, ActivityLabel>,
) -> Vec<ActivityInterval> {
    activity_intervals_cached(
        segments,
        calibration,
        app_rules,
        &EmbeddingPredictionCache::default(),
    )
}

fn activity_intervals_cached(
    segments: &[ActivitySegment],
    calibration: &semantic::Calibration,
    app_rules: &HashMap<String, ActivityLabel>,
    cache: &EmbeddingPredictionCache,
) -> Vec<ActivityInterval> {
    let mut intervals: Vec<ActivityInterval> = Vec::new();
    for segment in segments {
        let context = segment.context.as_ref();
        let label = ActivityLabel::from(&segment.category);
        let project = match &segment.category {
            ActivityCategory::DeepWork { project } => project.clone(),
            _ => None,
        };
        let app = context.map(|context| context.app_id.clone());
        let app_rule_label = app.as_deref().and_then(|app| app_rule(app_rules, app));
        let rule_label = app_rule_label.unwrap_or_else(|| {
            context.map_or(label, |context| {
                ActivityLabel::from(&classifier::classify_rules(context))
            })
        });
        let embedding_label = context
            .and_then(|context| cache.predict(context, calibration))
            .as_ref()
            .map(ActivityLabel::from);
        let tab_observation = context.and_then(|context| context.tab_observation);
        let corrected_label = context.and_then(|context| calibration.correction(context));
        if let Some(previous) = intervals.last_mut()
            && previous.end == segment.start
            && previous.app == app
            && previous.project == project
            && previous.label == label
            && previous.is_idle == segment.is_idle
            && previous.rule_label == rule_label
            && previous.embedding_label == embedding_label
            && previous.tab_observation == tab_observation
            && previous.corrected_label == corrected_label
        {
            previous.end = segment.end;
        } else {
            intervals.push(ActivityInterval {
                start: segment.start,
                end: segment.end,
                app,
                project,
                label,
                is_idle: segment.is_idle,
                rule_label,
                embedding_label,
                tab_observation,
                tab_title: context.and_then(|context| {
                    context
                        .browser_title
                        .clone()
                        .or_else(|| context.window_title.clone())
                }),
                tab_domain: context.and_then(|context| context.browser_domain.clone()),
                corrected_label,
                app_rule_label,
            });
        }
    }
    intervals
}

fn apply_merged_classes(
    segments: &[ActivitySegment],
    tracks: &merged_tracks::MergedTracks,
) -> Vec<ActivitySegment> {
    let mut result = Vec::with_capacity(segments.len());
    let mut cursor = 0;
    for segment in segments {
        while cursor < tracks.classes.len() && tracks.classes[cursor].end <= segment.start {
            cursor += 1;
        }
        let mut item = segment.clone();
        if !item.is_idle
            && let Some(span) = tracks.classes.get(cursor)
            && span.start <= item.start
            && span.end >= item.end
            && let Some(category) = span.label.category()
            && ActivityLabel::from(&item.category) != span.label
        {
            item.category = category;
        }
        result.push(item);
    }
    result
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

fn aggregate_confidence(
    verdicts: &[DetectorVerdict],
    config: &detectors::ConfidenceConfig,
) -> Option<f64> {
    detectors::evidence::overall_confidence(verdicts, config)
}

fn app_rule(rules: &HashMap<String, ActivityLabel>, app_id: &str) -> Option<ActivityLabel> {
    if rules.is_empty() {
        return None;
    }
    rules.get(&app_id.trim().to_ascii_lowercase()).copied()
}

struct SegmentSummary {
    active_work: Duration,
    idle_time: Duration,
    deep_work: Duration,
    communication: Duration,
    distraction: Duration,
    uncategorized: Duration,
    context_switches: u32,
    median_focus_streak_ms: u64,
    longest_deep_streak: Duration,
    project_totals: HashMap<String, (String, Duration)>,
}

fn summarize_segments(segments: &[ActivitySegment], start: OffsetDateTime) -> SegmentSummary {
    summarize_segments_with_sources(segments, start, None)
}

fn summarize_segments_with_sources(
    segments: &[ActivitySegment],
    start: OffsetDateTime,
    sources: Option<&[usize]>,
) -> SegmentSummary {
    let mut active_work = Duration::ZERO;
    let mut idle_time = Duration::ZERO;
    let mut deep_work = Duration::ZERO;
    let mut communication = Duration::ZERO;
    let mut distraction = Duration::ZERO;
    let mut uncategorized = Duration::ZERO;

    let mut context_switches: u32 = 0;
    let mut previously_focused = false;
    let mut previous_end = start;

    let mut focus_streaks_ms: Vec<u64> = Vec::new();
    let mut current_streak = Duration::ZERO;

    let mut current_deep_streak = Duration::ZERO;
    let mut longest_deep_streak = Duration::ZERO;

    // Ключ — нижний регистр имени проекта, значение — (оригинальное отображаемое имя, длительность)
    let mut project_totals: HashMap<String, (String, Duration)> = HashMap::new();

    for (index, seg) in segments.iter().enumerate() {
        let dur = seg.duration();
        let device_changed = index > 0 && sources.is_some_and(|ids| ids[index] != ids[index - 1]);

        if seg.is_idle || previous_end < seg.start || device_changed {
            if !current_streak.is_zero() {
                focus_streaks_ms.push(duration_to_ms(current_streak));
                current_streak = Duration::ZERO;
            }
            if current_deep_streak > longest_deep_streak {
                longest_deep_streak = current_deep_streak;
            }
            current_deep_streak = Duration::ZERO;
            previously_focused = false;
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

        let focused = matches!(
            seg.category,
            ActivityCategory::DeepWork { .. } | ActivityCategory::Communication
        );
        if focused {
            current_streak += dur;
        } else if previously_focused {
            if seg.category == ActivityCategory::Distraction {
                context_switches += 1;
            }
            focus_streaks_ms.push(duration_to_ms(current_streak));
            current_streak = Duration::ZERO;
        }
        previously_focused = focused;
    }

    if !current_streak.is_zero() {
        focus_streaks_ms.push(duration_to_ms(current_streak));
    }
    if current_deep_streak > longest_deep_streak {
        longest_deep_streak = current_deep_streak;
    }

    let median_focus_streak_ms = compute_median(&mut focus_streaks_ms);

    SegmentSummary {
        active_work,
        idle_time,
        deep_work,
        communication,
        distraction,
        uncategorized,
        context_switches,
        median_focus_streak_ms,
        longest_deep_streak,
        project_totals,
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
    async fn daily_work_matches_full_report_across_boundaries_and_devices() {
        let a = DeviceId(Uuid::from_u128(1));
        let b = DeviceId(Uuid::from_u128(2));
        let event = |device_id, seconds, kind| TelemetryEvent {
            device_id,
            occurred_at: ts(seconds),
            kind,
        };
        let focus = || TelemetryKind::WindowFocus {
            observation: None,
            embedding_gemma_2: Arc::default(),
            app_id: "code".into(),
            title: None,
        };
        let engine = AnalyticsEngine::with_defaults(Arc::new(StaticSource(vec![
            event(a, 0, TelemetryKind::Heartbeat),
            event(a, 0, focus()),
            event(a, 40, TelemetryKind::IdleState { is_idle: true }),
            event(b, 30, TelemetryKind::Heartbeat),
            event(b, 30, focus()),
            event(b, 75, TelemetryKind::IdleState { is_idle: true }),
            event(a, 150, TelemetryKind::Heartbeat),
            event(a, 150, TelemetryKind::IdleState { is_idle: false }),
        ])));
        let user = UserId(Uuid::new_v4());
        let boundaries = [ts(0), ts(50), ts(120), ts(200)];
        for excluded in [None, Some(HashSet::from([b]))] {
            let result = engine
                .daily_work(user, &boundaries, excluded.as_ref())
                .await
                .unwrap();
            let report = engine
                .analyze_user_filtered(
                    user,
                    boundaries[0],
                    boundaries[3],
                    ClassifierMode::Rules,
                    excluded.as_ref(),
                )
                .await
                .unwrap();
            let expected: Vec<u64> = boundaries
                .windows(2)
                .map(|day| {
                    report
                        .raw_intervals
                        .iter()
                        .filter(|i| !i.is_idle)
                        .map(|i| {
                            let start = i.start.max(day[0]);
                            let end = i.end.min(day[1]);
                            if end > start {
                                (end - start).whole_milliseconds() as u64
                            } else {
                                0
                            }
                        })
                        .sum()
                })
                .collect();
            assert_eq!(result, expected);
        }
        assert!(
            engine
                .daily_work(user, &[ts(0), ts(0)], None)
                .await
                .is_err()
        );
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
                    observation: None,
                    embedding_gemma_2: Arc::default(),
                    app_id: "jetbrains-rustrover".to_owned(),
                    title: Some("TimeTracker – mod.rs".to_owned()),
                },
            },
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(30),
                kind: TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Arc::default(),
                    app_id: "code".to_owned(),
                    title: Some("timeline.rs — TimeTracker — Visual Studio Code".to_owned()),
                },
            },
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(60),
                kind: TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Arc::default(),
                    app_id: "jetbrains-rustrover".to_owned(),
                    title: Some("TimeTracker – classifier.rs".to_owned()),
                },
            },
        ];

        let engine = AnalyticsEngine::with_defaults(Arc::new(StaticSource(events)));
        let report = engine
            .analyze_user(UserId(Uuid::new_v4()), ts(0), ts(90), ClassifierMode::Rules)
            .await
            .unwrap();

        assert_eq!(report.deep_work_ms, 90_000);
        assert_eq!(report.median_focus_streak_ms, 90_000);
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
            observation: None,
            embedding_gemma_2: Arc::default(),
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
        let report = engine
            .analyze_user(user, ts(0), ts(300), ClassifierMode::Rules)
            .await
            .unwrap();
        assert_eq!(report.active_work_ms, 95_000);
        assert_eq!(report.deep_work_ms, 95_000);
        assert_eq!(report.idle_time_ms, 65_000);
        assert_eq!(report.total_tracked_ms, 160_000);
        assert_eq!(report.longest_deep_work_streak_ms, 60_000);
        assert_eq!(report.raw_intervals[0].end, ts(60));
        assert_eq!(report.raw_intervals[1].start, ts(200));
        let idle = &report.raw_intervals[2];
        assert_eq!(idle.start, ts(235));
        assert!(idle.is_idle);
        assert_eq!(idle.app.as_deref(), Some("jetbrains-rustrover"));
        assert_eq!(idle.label, ActivityLabel::DeepWork);
        assert_eq!(idle.project.as_deref(), Some("Example"));

        let offline = AnalyticsEngine::with_defaults(Arc::new(StaticSource(vec![event(0, focus)])));
        let report = offline
            .analyze_user(user, ts(0), ts(300), ClassifierMode::Rules)
            .await
            .unwrap();
        assert_eq!(report.total_tracked_ms, 0);
        assert!(report.raw_intervals.is_empty());
    }

    #[test]
    fn focus_streaks_break_at_device_changes() {
        let segment = |start, end| ActivitySegment {
            start: ts(start),
            end: ts(end),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets: Vec::new(),
        };
        let segments = vec![segment(0, 10), segment(10, 30)];
        let summary = summarize_segments_with_sources(&segments, ts(0), Some(&[0, 1]));
        assert_eq!(summary.median_focus_streak_ms, 15_000);
        assert_eq!(summary.longest_deep_streak, Duration::from_secs(20));
        assert_eq!(summary.active_work, Duration::from_secs(30));
    }

    #[tokio::test]
    async fn counts_only_direct_switches_from_focus_into_distraction() {
        let dev = DeviceId(Uuid::nil());
        let mut events = vec![TelemetryEvent {
            device_id: dev,
            occurred_at: ts(0),
            kind: TelemetryKind::Heartbeat,
        }];
        for (seconds, app) in [
            (0, "ChatGPT"),
            (20, "org.telegram.desktop"),
            (30, "Spotify"),
            (31, "vlc"),
            (40, "code"),
            (55, "unknown"),
            (60, "Spotify"),
        ] {
            events.push(TelemetryEvent {
                device_id: dev,
                occurred_at: ts(seconds),
                kind: TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Arc::default(),
                    app_id: app.into(),
                    title: Some("A title mentioning Zoom".into()),
                },
            });
        }
        let engine = AnalyticsEngine::with_defaults(Arc::new(StaticSource(events)));
        for mode in [ClassifierMode::Rules, ClassifierMode::Embeddings] {
            let report = engine
                .analyze_user(UserId(Uuid::nil()), ts(0), ts(65), mode)
                .await
                .unwrap();
            assert_eq!(report.context_switches, 1);
            assert_eq!(report.median_focus_streak_ms, 23_000);
            assert_eq!(report.deep_work_ms, 35_000);
            assert_eq!(report.uncategorized_ms, 5_000);
        }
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
                    observation: None,
                    embedding_gemma_2: Arc::default(),
                    app_id: "org.telegram.desktop".to_owned(),
                    title: Some("Chat – (100)".to_owned()),
                },
            },
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(10),
                kind: TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Arc::default(),
                    app_id: "org.telegram.desktop".to_owned(),
                    title: Some("(1) Chat – (101)".to_owned()),
                },
            },
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(30),
                kind: TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Arc::default(),
                    app_id: "jetbrains-rustrover".to_owned(),
                    title: Some("TimeTracker – mod.rs".to_owned()),
                },
            },
        ];

        let engine = AnalyticsEngine::with_defaults(Arc::new(StaticSource(events)));
        let report = engine
            .analyze_user(UserId(Uuid::new_v4()), ts(0), ts(60), ClassifierMode::Rules)
            .await
            .unwrap();

        assert_eq!(report.context_switches, 0);
        assert_eq!(report.median_focus_streak_ms, 60_000);
        assert_eq!(
            report.raw_intervals,
            vec![
                ActivityInterval {
                    start: ts(0),
                    end: ts(30),
                    app: Some("org.telegram.desktop".into()),
                    project: None,
                    label: ActivityLabel::Communication,
                    is_idle: false,
                    rule_label: ActivityLabel::Communication,
                    embedding_label: None,
                    tab_observation: None,
                    tab_title: Some("Chat – (100)".into()),
                    tab_domain: None,
                    corrected_label: None,
                    app_rule_label: None,
                },
                ActivityInterval {
                    start: ts(30),
                    end: ts(60),
                    app: Some("jetbrains-rustrover".into()),
                    project: Some("TimeTracker".into()),
                    label: ActivityLabel::DeepWork,
                    is_idle: false,
                    rule_label: ActivityLabel::DeepWork,
                    embedding_label: None,
                    tab_observation: None,
                    tab_title: Some("TimeTracker – mod.rs".into()),
                    tab_domain: None,
                    corrected_label: None,
                    app_rule_label: None,
                },
            ]
        );
    }
    #[test]
    fn aggregate_confidence_is_none_when_empty_and_zero_when_any_detector_fails() {
        let cfg = detectors::ConfidenceConfig::default();
        assert_eq!(aggregate_confidence(&[], &cfg), None);

        let mixed = vec![
            DetectorVerdict {
                detector: "cadence".to_owned(),
                human_confidence: 1.0,
                flags: Vec::new(),
                evidence_intervals: Vec::new(),
            },
            DetectorVerdict {
                detector: "kinematics".to_owned(),
                human_confidence: 0.0,
                flags: Vec::new(),
                evidence_intervals: Vec::new(),
            },
        ];
        assert_eq!(aggregate_confidence(&mixed, &cfg), Some(0.0));
    }

    #[tokio::test]
    async fn excludes_filtered_devices_from_analytics() {
        let dev_keep = DeviceId(Uuid::new_v4());
        let dev_drop = DeviceId(Uuid::new_v4());
        let events = vec![
            TelemetryEvent {
                device_id: dev_keep,
                occurred_at: ts(0),
                kind: TelemetryKind::Heartbeat,
            },
            TelemetryEvent {
                device_id: dev_keep,
                occurred_at: ts(0),
                kind: TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Default::default(),
                    app_id: "jetbrains-rustrover".to_owned(),
                    title: Some("TimeTracker – mod.rs".to_owned()),
                },
            },
            TelemetryEvent {
                device_id: dev_drop,
                occurred_at: ts(20),
                kind: TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Default::default(),
                    app_id: "org.telegram.desktop".to_owned(),
                    title: Some("Chat".to_owned()),
                },
            },
        ];

        let mut excluded = HashSet::new();
        excluded.insert(dev_drop);

        let engine = AnalyticsEngine::with_defaults(Arc::new(StaticSource(events)));
        let report = engine
            .analyze_user_filtered(
                UserId(Uuid::new_v4()),
                ts(0),
                ts(60),
                ClassifierMode::Rules,
                Some(&excluded),
            )
            .await
            .unwrap();

        assert_eq!(report.deep_work_ms, 60_000);
        assert_eq!(report.communication_ms, 0);
        assert_eq!(report.context_switches, 0);
    }

    #[tokio::test]
    async fn isolates_devices_and_unions_overlapping_work_without_double_counting() {
        let dev_a = DeviceId(Uuid::from_u128(10));
        let dev_b = DeviceId(Uuid::from_u128(20));
        let events = vec![
            // Device A: deep work [0, 60]
            TelemetryEvent {
                device_id: dev_a,
                occurred_at: ts(0),
                kind: TelemetryKind::Heartbeat,
            },
            TelemetryEvent {
                device_id: dev_a,
                occurred_at: ts(0),
                kind: TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Default::default(),
                    app_id: "jetbrains-rustrover".to_owned(),
                    title: Some("TimeTracker – mod.rs".to_owned()),
                },
            },
            // Device B: overlapping deep work [20, 90], then stops at 90
            TelemetryEvent {
                device_id: dev_b,
                occurred_at: ts(20),
                kind: TelemetryKind::Heartbeat,
            },
            TelemetryEvent {
                device_id: dev_b,
                occurred_at: ts(20),
                kind: TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Default::default(),
                    app_id: "code".to_owned(),
                    title: Some("timeline.rs — TimeTracker".to_owned()),
                },
            },
            TelemetryEvent {
                device_id: dev_b,
                occurred_at: ts(90),
                kind: TelemetryKind::SessionBoundary { active: false },
            },
        ];

        let engine = AnalyticsEngine::with_defaults(Arc::new(StaticSource(events)));
        let report = engine
            .analyze_user(
                UserId(Uuid::new_v4()),
                ts(0),
                ts(100),
                ClassifierMode::Rules,
            )
            .await
            .unwrap();

        assert_eq!(report.devices.len(), 2);
        let rep_a = report
            .devices
            .iter()
            .find(|d| d.device_id == dev_a)
            .expect("device A report");
        let rep_b = report
            .devices
            .iter()
            .find(|d| d.device_id == dev_b)
            .expect("device B report");

        // Device A's timeline is not cut off by Device B stopping at 90s.
        assert_eq!(rep_a.deep_work_ms, 90_000);
        assert_eq!(rep_a.longest_deep_work_streak_ms, 90_000);
        // Device B is only active [20, 90].
        assert_eq!(rep_b.deep_work_ms, 70_000);
        // Union [0, 90] => 90s, not 160s.
        assert_eq!(report.active_work_ms, 90_000);
        assert_eq!(report.deep_work_ms, 90_000);
    }

    #[tokio::test]
    async fn isolates_authenticity_detectors_per_device_and_surfaces_worst_case() {
        let human_dev = DeviceId(Uuid::from_u128(100));
        let bot_dev = DeviceId(Uuid::from_u128(200));
        let mut events = vec![
            TelemetryEvent {
                device_id: human_dev,
                occurred_at: ts(0),
                kind: TelemetryKind::Heartbeat,
            },
            TelemetryEvent {
                device_id: human_dev,
                occurred_at: ts(0),
                kind: TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Default::default(),
                    app_id: "code".to_owned(),
                    title: Some("TimeTracker — main.rs".to_owned()),
                },
            },
            TelemetryEvent {
                device_id: bot_dev,
                occurred_at: ts(0),
                kind: TelemetryKind::Heartbeat,
            },
            TelemetryEvent {
                device_id: bot_dev,
                occurred_at: ts(0),
                kind: TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Default::default(),
                    app_id: "code".to_owned(),
                    title: Some("TimeTracker — main.rs".to_owned()),
                },
            },
        ];

        // Keep heartbeats alive over [0, 420]
        for t in (60..=420).step_by(60) {
            events.push(TelemetryEvent {
                device_id: human_dev,
                occurred_at: ts(t),
                kind: TelemetryKind::Heartbeat,
            });
            events.push(TelemetryEvent {
                device_id: bot_dev,
                occurred_at: ts(t),
                kind: TelemetryKind::Heartbeat,
            });
        }

        // Human device: natural keyboard/click/mouse activity every 10s
        for (idx, t) in (10..=300).step_by(10).enumerate() {
            events.push(TelemetryEvent {
                device_id: human_dev,
                occurred_at: ts(t),
                kind: TelemetryKind::InputSummary(InputBucket {
                    occurred_at: ts(t),
                    duration: Duration::from_secs(10),
                    keypress_count: 15 + ((idx * 7) % 25) as u64,
                    mouse_click_count: (idx % 3) as u64,
                    mouse_move_count: 40 + ((idx * 13) % 80) as u64,
                    kinematics: None,
                }),
            });
        }

        // Bot device: strictly periodic mouse-only jiggler pulses every 60s
        for t in (60..=360).step_by(60) {
            events.push(TelemetryEvent {
                device_id: bot_dev,
                occurred_at: ts(t),
                kind: TelemetryKind::InputSummary(InputBucket {
                    occurred_at: ts(t),
                    duration: Duration::from_secs(10),
                    keypress_count: 0,
                    mouse_click_count: 0,
                    mouse_move_count: 5,
                    kinematics: None,
                }),
            });
        }

        let engine = AnalyticsEngine::with_defaults(Arc::new(StaticSource(events)));
        let report = engine
            .analyze_user(
                UserId(Uuid::new_v4()),
                ts(0),
                ts(420),
                ClassifierMode::Rules,
            )
            .await
            .unwrap();

        let human_report = report
            .devices
            .iter()
            .find(|d| d.device_id == human_dev)
            .expect("human device");
        let bot_report = report
            .devices
            .iter()
            .find(|d| d.device_id == bot_dev)
            .expect("bot device");

        assert_eq!(human_report.overall_human_confidence, Some(1.0));
        let bot_conf = bot_report.overall_human_confidence.expect("bot confidence");
        assert!(
            bot_conf < 0.65,
            "expected bot confidence < 0.65, got {bot_conf}"
        );
        assert_eq!(report.overall_human_confidence, Some(bot_conf));
        assert!(!report.verdicts.is_empty());
    }

    #[tokio::test]
    async fn summarize_user_matches_full_analyze_user_exactly() {
        let dev_a = DeviceId(Uuid::from_u128(301));
        let dev_b = DeviceId(Uuid::from_u128(302));
        let mut events = vec![
            TelemetryEvent {
                device_id: dev_a,
                occurred_at: ts(0),
                kind: TelemetryKind::Heartbeat,
            },
            TelemetryEvent {
                device_id: dev_a,
                occurred_at: ts(0),
                kind: TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Default::default(),
                    app_id: "jetbrains-rustrover".to_owned(),
                    title: Some("TimeTracker – mod.rs".to_owned()),
                },
            },
            TelemetryEvent {
                device_id: dev_b,
                occurred_at: ts(0),
                kind: TelemetryKind::Heartbeat,
            },
            TelemetryEvent {
                device_id: dev_b,
                occurred_at: ts(0),
                kind: TelemetryKind::WindowFocus {
                    observation: None,
                    embedding_gemma_2: Default::default(),
                    app_id: "code".to_owned(),
                    title: Some("TimeTracker – main.rs".to_owned()),
                },
            },
        ];
        for t in (60..=420).step_by(60) {
            events.push(TelemetryEvent {
                device_id: dev_a,
                occurred_at: ts(t),
                kind: TelemetryKind::Heartbeat,
            });
            events.push(TelemetryEvent {
                device_id: dev_b,
                occurred_at: ts(t),
                kind: TelemetryKind::Heartbeat,
            });
        }
        for t in (60..=360).step_by(60) {
            events.push(TelemetryEvent {
                device_id: dev_b,
                occurred_at: ts(t),
                kind: TelemetryKind::InputSummary(InputBucket {
                    occurred_at: ts(t),
                    duration: Duration::from_secs(10),
                    keypress_count: 0,
                    mouse_click_count: 0,
                    mouse_move_count: 5,
                    kinematics: None,
                }),
            });
        }
        let user = UserId(Uuid::new_v4());
        let engine = AnalyticsEngine::with_defaults(Arc::new(StaticSource(events)));
        let full = engine
            .analyze_user(user, ts(0), ts(420), ClassifierMode::Rules)
            .await
            .unwrap();
        let summary = engine
            .summarize_user(user, ts(0), ts(420), ClassifierMode::Rules)
            .await
            .unwrap();
        assert_eq!(summary.total_tracked_ms, full.total_tracked_ms);
        assert_eq!(summary.active_work_ms, full.active_work_ms);
        assert_eq!(summary.idle_time_ms, full.idle_time_ms);
        assert_eq!(summary.deep_work_ms, full.deep_work_ms);
        assert_eq!(summary.communication_ms, full.communication_ms);
        assert_eq!(summary.distraction_ms, full.distraction_ms);
        assert_eq!(summary.uncategorized_ms, full.uncategorized_ms);
        assert_eq!(summary.context_switches, full.context_switches);
        assert_eq!(summary.median_focus_streak_ms, full.median_focus_streak_ms);
        assert_eq!(
            summary.longest_deep_work_streak_ms,
            full.longest_deep_work_streak_ms
        );
        assert_eq!(
            summary.overall_human_confidence,
            full.overall_human_confidence
        );
    }

    #[tokio::test]
    async fn insufficient_telemetry_returns_none_confidence_and_empty_timeline() {
        let dev = DeviceId(Uuid::from_u128(401));
        let mut events = vec![
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(0),
                kind: TelemetryKind::Heartbeat,
            },
            TelemetryEvent {
                device_id: dev,
                occurred_at: ts(60),
                kind: TelemetryKind::Heartbeat,
            },
        ];
        for t in [10_i64, 20, 30] {
            events.push(TelemetryEvent {
                device_id: dev,
                occurred_at: ts(t),
                kind: TelemetryKind::InputSummary(InputBucket {
                    occurred_at: ts(t),
                    duration: Duration::from_secs(10),
                    keypress_count: 10,
                    mouse_click_count: 1,
                    mouse_move_count: 12,
                    kinematics: None,
                }),
            });
        }

        let engine = AnalyticsEngine::with_defaults(Arc::new(StaticSource(events)));
        let report = engine
            .analyze_user(UserId(Uuid::new_v4()), ts(0), ts(60), ClassifierMode::Rules)
            .await
            .unwrap();
        assert_eq!(report.overall_human_confidence, None);
        assert!(report.confidence_timeline.is_empty());
        assert_eq!(report.human_confidence_distribution, None);
    }

    #[tokio::test]
    async fn propagates_custom_confidence_config_end_to_end() {
        let dev = DeviceId(Uuid::from_u128(402));
        let mut events = vec![TelemetryEvent {
            device_id: dev,
            occurred_at: ts(0),
            kind: TelemetryKind::Heartbeat,
        }];
        for t in (60..=300).step_by(60) {
            events.push(TelemetryEvent {
                device_id: dev,
                occurred_at: ts(t),
                kind: TelemetryKind::Heartbeat,
            });
        }
        // Overlapping two-family bot signals: Trajectory + ClickTargeting across 120s.
        for i in 1..=12 {
            let t = i * 10;
            events.push(TelemetryEvent {
                device_id: dev,
                occurred_at: ts(t),
                kind: TelemetryKind::InputSummary(InputBucket {
                    occurred_at: ts(t),
                    duration: Duration::from_secs(10),
                    keypress_count: 0,
                    mouse_click_count: 2,
                    mouse_move_count: 40,
                    kinematics: Some(KinematicFeatures {
                        trajectory_count: 4,
                        mean_throughput_bps: 9.2,
                        throughput_variance: 0.005,
                        mean_velocity_asymmetry: 0.50,
                        mean_straightness_ratio: 1.001,
                        mean_pre_click_hover_ms: 0.0,
                        approach_angle_alignment: 0.0,
                    }),
                }),
            });
        }

        let user = UserId(Uuid::new_v4());
        let max_report = AnalyticsEngine::with_confidence_config(
            Arc::new(StaticSource(events.clone())),
            detectors::ConfidenceConfig {
                strategy: detectors::AggregationStrategy::Max,
                ..Default::default()
            },
        )
        .analyze_user(user, ts(0), ts(300), ClassifierMode::Rules)
        .await
        .unwrap();

        let noisy_or_report = AnalyticsEngine::with_confidence_config(
            Arc::new(StaticSource(events.clone())),
            detectors::ConfidenceConfig {
                strategy: detectors::AggregationStrategy::NoisyOr,
                ..Default::default()
            },
        )
        .analyze_user(user, ts(0), ts(300), ClassifierMode::Rules)
        .await
        .unwrap();

        let filtered_report = AnalyticsEngine::with_confidence_config(
            Arc::new(StaticSource(events)),
            detectors::ConfidenceConfig {
                noise_floor: 0.99,
                ..Default::default()
            },
        )
        .analyze_user(user, ts(0), ts(300), ClassifierMode::Rules)
        .await
        .unwrap();

        let max_c = max_report.overall_human_confidence.unwrap();
        let or_c = noisy_or_report.overall_human_confidence.unwrap();
        assert!(or_c < max_c, "expected NoisyOr ({or_c}) < Max ({max_c})");

        let max_tl_min = max_report
            .confidence_timeline
            .iter()
            .map(|p| p.human_probability)
            .fold(1.0_f64, f64::min);
        let or_tl_min = noisy_or_report
            .confidence_timeline
            .iter()
            .map(|p| p.human_probability)
            .fold(1.0_f64, f64::min);
        assert!((max_tl_min - max_c).abs() < 1e-12);
        assert!((or_tl_min - or_c).abs() < 1e-12);
        assert!(max_report.human_confidence_distribution.is_some());
        assert!(noisy_or_report.human_confidence_distribution.is_some());

        assert_eq!(filtered_report.overall_human_confidence, Some(1.0));
        assert!(
            filtered_report
                .confidence_timeline
                .iter()
                .all(|p| (p.human_probability - 1.0).abs() < 1e-12)
        );
    }
}
