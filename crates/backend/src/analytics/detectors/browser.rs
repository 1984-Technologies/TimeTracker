use std::collections::HashSet;

use time::OffsetDateTime;

use crate::analytics::{
    detectors::evidence::{
        ConfidenceConfig, EvidenceInterval, SignalFamily, linear_ramp, linear_ramp_down,
        overall_confidence_for_intervals,
    },
    model::{ActivitySegment, AnomalyFlag, DetectorVerdict, InputBucket},
    ports::AuthenticityDetector,
};

/// Детектор аномалий поведения в браузере (по событиям браузерного расширения).
/// Активируется только при наличии сегментов с `browser_tab_id`.
#[derive(Clone, Debug)]
pub struct BrowserBehaviorDetector {
    /// Минимальное число переключений вкладок для проверки периодического авто-переключателя.
    pub min_tab_switches: usize,
    /// Порог коэффициента вариации интервалов переключений вкладок.
    pub max_tab_switch_cv: f64,
    /// Минимальное число подряд идущих бакетов чистой мыши на одной вкладке (>= 3 минут).
    pub min_static_tab_motion_buckets: usize,
    /// Предварительная некалиброванная конфигурация Evidence-модели.
    pub config: ConfidenceConfig,
}

impl Default for BrowserBehaviorDetector {
    fn default() -> Self {
        Self {
            min_tab_switches: 6,
            max_tab_switch_cv: 0.15,
            min_static_tab_motion_buckets: 18,
            config: ConfidenceConfig::default(),
        }
    }
}

impl AuthenticityDetector for BrowserBehaviorDetector {
    fn name(&self) -> &'static str {
        "browser_behavior_detector"
    }

    fn evaluate(&self, timeline: &[ActivitySegment]) -> Option<DetectorVerdict> {
        let browser_segments: Vec<&ActivitySegment> = timeline
            .iter()
            .filter(|seg| !seg.is_idle)
            .filter(|seg| {
                seg.context
                    .as_ref()
                    .and_then(|c| c.browser_tab_id)
                    .is_some()
            })
            .collect();

        if browser_segments.is_empty() {
            return None;
        }

        let total_browser_buckets: usize =
            browser_segments.iter().map(|seg| seg.buckets.len()).sum();

        let (switch_count, switch_evidence) = self.detect_periodic_tab_switching(&browser_segments);
        let static_evidence = self.detect_static_tab_synthetic_motion(&browser_segments);

        let mut evidence_intervals =
            Vec::with_capacity(switch_evidence.len() + static_evidence.len());
        evidence_intervals.extend(switch_evidence);
        evidence_intervals.extend(static_evidence);

        // Проверка достаточности телеметрии: не возвращаем 100% при единичном сегменте без данных.
        if evidence_intervals.is_empty()
            && switch_count < self.min_tab_switches
            && total_browser_buckets < self.min_static_tab_motion_buckets
        {
            return None;
        }

        let confidence = overall_confidence_for_intervals(&evidence_intervals, &self.config);
        let flags = super::merge_overlapping_flags(
            evidence_intervals
                .iter()
                .map(|iv| iv.flag.clone())
                .collect(),
        );

        Some(DetectorVerdict {
            detector: self.name().to_owned(),
            human_confidence: confidence,
            flags,
            evidence_intervals,
        })
    }
}

impl BrowserBehaviorDetector {
    fn build_evidence(
        &self,
        start: OffsetDateTime,
        end: OffsetDateTime,
        code: &str,
        description: String,
        evidence: f64,
    ) -> Option<EvidenceInterval> {
        if end <= start || !evidence.is_finite() {
            return None;
        }
        let clamped = evidence.clamp(0.0, 1.0);
        if clamped < self.config.noise_floor {
            return None;
        }
        Some(EvidenceInterval {
            start,
            end,
            family: SignalFamily::from_flag_code(code),
            evidence: clamped,
            flag: AnomalyFlag {
                start,
                end,
                code: code.to_owned(),
                description,
            },
        })
    }

    /// Проверка 1: Периодическое авто-переключение вкладок с нулевой клавиатурой.
    fn detect_periodic_tab_switching(
        &self,
        browser_segments: &[&ActivitySegment],
    ) -> (usize, Vec<EvidenceInterval>) {
        struct TabSwitchPoint {
            at: OffsetDateTime,
            end: OffsetDateTime,
            has_keyboard: bool,
        }

        let mut switches: Vec<TabSwitchPoint> = Vec::new();
        let mut prev_tab: Option<(Option<i64>, i64)> = None;

        for seg in browser_segments {
            let Some(ctx) = seg.context.as_ref() else {
                continue;
            };
            let Some(tab_id) = ctx.browser_tab_id else {
                continue;
            };
            let curr_tab = (ctx.browser_window_id, tab_id);
            let has_keyboard = seg.buckets.iter().any(|b| b.keypress_count > 0);

            if let Some(prev) = prev_tab
                && prev != curr_tab
            {
                switches.push(TabSwitchPoint {
                    at: seg.start,
                    end: seg.end,
                    has_keyboard,
                });
            }
            prev_tab = Some(curr_tab);
        }

        let switch_count = switches.len();
        let win_size = self.min_tab_switches.max(3);
        if switch_count < win_size {
            return (switch_count, Vec::new());
        }

        struct SwitchHit {
            start: OffsetDateTime,
            end: OffsetDateTime,
            switch_times: Vec<OffsetDateTime>,
            strength: f64,
            mean: f64,
            cv: f64,
        }

        let mut hits: Vec<SwitchHit> = Vec::new();
        for window in switches.windows(win_size) {
            if window.iter().any(|sw| sw.has_keyboard) {
                continue;
            }

            let mut intervals_sec = Vec::with_capacity(win_size - 1);
            let mut valid = true;
            for pair in window.windows(2) {
                let dt = (pair[1].at - pair[0].at).as_seconds_f64();
                if (2.0..=300.0).contains(&dt) {
                    intervals_sec.push(dt);
                } else {
                    valid = false;
                    break;
                }
            }
            if !valid || intervals_sec.len() + 1 < win_size {
                continue;
            }

            let (mean, std_dev) = super::mean_and_std(&intervals_sec);
            if mean <= 0.0 {
                continue;
            }
            let cv = std_dev / mean;
            // Для быстрых (< 10с) переключений требуем более строгий CV и >= 7 переключений,
            // чтобы не ловить короткие человеческие сравнения вкладок.
            let cv_threshold = if mean < 10.0 {
                if switch_count < 7 {
                    continue;
                }
                self.max_tab_switch_cv.min(0.10)
            } else {
                self.max_tab_switch_cv
            };

            if cv <= cv_threshold {
                let strength = linear_ramp_down(cv, cv_threshold, 0.0).max(0.45);
                hits.push(SwitchHit {
                    start: window.first().unwrap().at,
                    end: window.last().unwrap().end,
                    switch_times: window.iter().map(|sw| sw.at).collect(),
                    strength,
                    mean,
                    cv,
                });
            }
        }

        let mut out = Vec::new();
        let mut i = 0;
        while i < hits.len() {
            let mut group_end = hits[i].end;
            let mut unique_switches: HashSet<OffsetDateTime> =
                hits[i].switch_times.iter().copied().collect();
            let mut j = i + 1;
            while j < hits.len() && hits[j].start <= group_end {
                if hits[j].end > group_end {
                    group_end = hits[j].end;
                }
                unique_switches.extend(hits[j].switch_times.iter().copied());
                j += 1;
            }
            let duration_factor =
                0.65 + 0.35 * linear_ramp(unique_switches.len() as f64, 6.0, 12.0);
            for hit in &hits[i..j] {
                let evidence =
                    self.config.cap_periodic_tab_switching * hit.strength * duration_factor;
                if let Some(iv) = self.build_evidence(
                    hit.start,
                    hit.end,
                    "periodic_tab_switching",
                    format!(
                        "Periodic tab switching without keyboard input (~{:.1} s, CV={:.3})",
                        hit.mean, hit.cv
                    ),
                    evidence,
                ) {
                    out.push(iv);
                }
            }
            i = j;
        }

        (switch_count, out)
    }

    /// Проверка 2: Длительная непрерывная серия чистой мыши на одной вкладке без переключений.
    fn detect_static_tab_synthetic_motion(
        &self,
        browser_segments: &[&ActivitySegment],
    ) -> Vec<EvidenceInterval> {
        let mut out = Vec::new();
        let mut current_tab: Option<(Option<i64>, i64)> = None;
        let mut run: Vec<&InputBucket> = Vec::new();

        for seg in browser_segments {
            let Some(ctx) = seg.context.as_ref() else {
                continue;
            };
            let Some(tab_id) = ctx.browser_tab_id else {
                continue;
            };
            let tab = (ctx.browser_window_id, tab_id);

            if current_tab != Some(tab) {
                if let Some(iv) = self.evaluate_static_run(&run) {
                    out.push(iv);
                }
                run.clear();
                current_tab = Some(tab);
            }

            for bucket in &seg.buckets {
                if run.last().is_some_and(|prev| {
                    (bucket.occurred_at - prev.occurred_at).as_seconds_f64() > 120.0
                }) {
                    if let Some(iv) = self.evaluate_static_run(&run) {
                        out.push(iv);
                    }
                    run.clear();
                }

                if bucket.mouse_move_count >= 5
                    && bucket.keypress_count == 0
                    && bucket.mouse_click_count == 0
                {
                    run.push(bucket);
                } else {
                    if let Some(iv) = self.evaluate_static_run(&run) {
                        out.push(iv);
                    }
                    run.clear();
                }
            }
        }

        if let Some(iv) = self.evaluate_static_run(&run) {
            out.push(iv);
        }

        out
    }

    fn evaluate_static_run(&self, run: &[&InputBucket]) -> Option<EvidenceInterval> {
        if run.len() < self.min_static_tab_motion_buckets {
            return None;
        }
        let start = run.first().unwrap().occurred_at;
        let end = run.last().unwrap().occurred_at + run.last().unwrap().duration;
        let total_span_sec = (end - start).as_seconds_f64().max(10.0);
        let density = (run.len() as f64 * 10.0) / total_span_sec;
        let mean_moves =
            run.iter().map(|b| b.mouse_move_count as f64).sum::<f64>() / (run.len() as f64);

        // Защита от ложноположительных срабатываний на редких движениях при чтении документации/PDF.
        if density < 0.45 || mean_moves < 15.0 {
            return None;
        }

        let density_strength = linear_ramp(density, 0.45, 0.90);
        let move_strength = linear_ramp(mean_moves, 15.0, 45.0);
        let strength = (0.55 + 0.45 * 0.5 * (density_strength + move_strength)).clamp(0.0, 1.0);
        let duration_factor = 0.60
            + 0.40
                * linear_ramp(
                    run.len() as f64,
                    self.min_static_tab_motion_buckets as f64,
                    30.0,
                );
        let evidence = self.config.cap_static_tab_motion * strength * duration_factor;

        self.build_evidence(
            start,
            end,
            "static_browser_tab_synthetic_motion",
            format!(
                "Extended mouse-only activity on a static tab ({} consecutive intervals) without clicks, keyboard input, or tab changes",
                run.len()
            ),
            evidence,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::analytics::model::{ActivityCategory, WorkContext};

    fn ts(sec: i64) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(sec).unwrap()
    }

    fn browser_seg(
        start: i64,
        end: i64,
        tab_id: i64,
        buckets: Vec<InputBucket>,
    ) -> ActivitySegment {
        ActivitySegment {
            start: ts(start),
            end: ts(end),
            is_idle: false,
            context: Some(WorkContext {
                app_id: "org.mozilla.firefox".to_owned(),
                window_title: None,
                browser_domain: None,
                tab_observation: None,
                embedding_gemma_2: Default::default(),
                browser_title: None,
                browser_window_id: Some(1),
                browser_tab_id: Some(tab_id),
            }),
            category: ActivityCategory::Uncategorized,
            buckets,
        }
    }

    #[test]
    fn passes_normal_human_browser_navigation() {
        let mut segments = Vec::new();
        let durations = [45_i64, 115, 35, 90, 50, 140, 60];
        let mut t = 0_i64;
        for (i, dur) in durations.into_iter().enumerate() {
            segments.push(browser_seg(
                t,
                t + dur,
                10 + i as i64,
                vec![InputBucket {
                    occurred_at: ts(t + 10),
                    duration: Duration::from_secs(10),
                    keypress_count: 10 + (i as u64) * 3,
                    mouse_click_count: 1 + (i as u64 % 3),
                    mouse_move_count: 18 + (i as u64 % 4) * 6,
                    kinematics: None,
                }],
            ));
            t += dur;
        }

        let verdict = BrowserBehaviorDetector::default()
            .evaluate(&segments)
            .expect("verdict must be produced");

        assert_eq!(verdict.human_confidence, 1.0);
        assert!(verdict.flags.is_empty());
    }

    #[test]
    fn returns_none_for_insufficient_single_browser_segment() {
        let segments = vec![browser_seg(0, 5, 42, vec![])];
        assert!(
            BrowserBehaviorDetector::default()
                .evaluate(&segments)
                .is_none()
        );
    }

    #[test]
    fn does_not_flag_short_fast_human_tab_comparison() {
        // 6 переключений (7 сегментов) с шагом 5с -> но < 7 переключений не должно срабатывать.
        let mut segments = Vec::new();
        for i in 0..7 {
            let start = i * 5;
            segments.push(browser_seg(
                start,
                start + 5,
                500 + (i % 2),
                vec![InputBucket {
                    occurred_at: ts(start),
                    duration: Duration::from_secs(5),
                    keypress_count: 0,
                    mouse_click_count: 0,
                    mouse_move_count: 1,
                    kinematics: None,
                }],
            ));
        }

        let verdict = BrowserBehaviorDetector::default()
            .evaluate(&segments)
            .expect("verdict must be produced");

        assert_eq!(verdict.human_confidence, 1.0);
        assert!(verdict.flags.is_empty());
    }

    #[test]
    fn flags_periodic_automated_tab_switcher() {
        // Каждые 30 секунд автоматическое переключение вкладки без нажатий клавиш
        let mut segments = Vec::new();
        for i in 0..8 {
            let start = i * 30;
            let end = start + 30;
            segments.push(browser_seg(
                start,
                end,
                100 + (i % 3),
                vec![InputBucket {
                    occurred_at: ts(start + 10),
                    duration: Duration::from_secs(10),
                    keypress_count: 0,
                    mouse_click_count: 0,
                    mouse_move_count: 3,
                    kinematics: None,
                }],
            ));
        }

        let verdict = BrowserBehaviorDetector::default()
            .evaluate(&segments)
            .expect("verdict must be produced");

        assert!(
            verdict.human_confidence < 0.35,
            "expected low confidence for periodic tab switcher, got {}",
            verdict.human_confidence
        );
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "periodic_tab_switching")
        );
    }

    #[test]
    fn flags_fast_5s_automated_tab_switcher() {
        // BusyMonkey extension switches tabs every 5 seconds with no keyboard input
        let mut segments = Vec::new();
        for i in 0..8 {
            let start = i * 5;
            let end = start + 5;
            segments.push(browser_seg(
                start,
                end,
                200 + (i % 3),
                vec![InputBucket {
                    occurred_at: ts(start),
                    duration: Duration::from_secs(5),
                    keypress_count: 0,
                    mouse_click_count: 0,
                    mouse_move_count: 1,
                    kinematics: None,
                }],
            ));
        }

        let verdict = BrowserBehaviorDetector::default()
            .evaluate(&segments)
            .expect("verdict must be produced");

        assert!(
            verdict.human_confidence < 0.35,
            "expected low confidence for 5s tab switcher, got {}",
            verdict.human_confidence
        );
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "periodic_tab_switching")
        );
    }

    #[test]
    fn does_not_flag_quick_irregular_human_tab_flipping() {
        // Irregular rapid human tab flipping should not trigger periodic switching
        let offsets = [1, 4, 2, 11, 3, 18, 2];
        let mut segments = Vec::new();
        let mut t = 0;
        for (i, dt) in offsets.into_iter().enumerate() {
            let end = t + dt;
            segments.push(browser_seg(
                t,
                end,
                300 + (i as i64 % 3),
                vec![InputBucket {
                    occurred_at: ts(t),
                    duration: Duration::from_secs(dt as u64),
                    keypress_count: 0,
                    mouse_click_count: 0,
                    mouse_move_count: 2,
                    kinematics: None,
                }],
            ));
            t = end;
        }
        segments.push(browser_seg(
            t,
            t + 5,
            302,
            vec![InputBucket {
                occurred_at: ts(t),
                duration: Duration::from_secs(5),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 2,
                kinematics: None,
            }],
        ));

        let verdict = BrowserBehaviorDetector::default()
            .evaluate(&segments)
            .expect("verdict must be produced");

        assert_eq!(verdict.human_confidence, 1.0);
        assert!(verdict.flags.is_empty());
    }
}
