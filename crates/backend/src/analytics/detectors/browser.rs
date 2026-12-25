use std::collections::HashSet;

use time::OffsetDateTime;

use crate::analytics::{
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
}

impl Default for BrowserBehaviorDetector {
    fn default() -> Self {
        Self {
            min_tab_switches: 6,
            max_tab_switch_cv: 0.15,
            min_static_tab_motion_buckets: 18,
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

        let mut flags = Vec::new();
        flags.extend(self.detect_periodic_tab_switching(&browser_segments));
        flags.extend(self.detect_static_tab_synthetic_motion(&browser_segments));

        if flags.is_empty() {
            return Some(DetectorVerdict {
                detector: self.name().to_owned(),
                human_confidence: 1.0,
                flags,
            });
        }

        let browser_buckets: Vec<&InputBucket> = browser_segments
            .iter()
            .flat_map(|seg| seg.buckets.iter())
            .collect();

        let bucket_ratio = if browser_buckets.is_empty() {
            0.0
        } else {
            let infected = browser_buckets
                .iter()
                .filter(|b| {
                    flags
                        .iter()
                        .any(|f| b.occurred_at >= f.start && b.occurred_at <= f.end)
                })
                .count();
            (infected as f64 / browser_buckets.len() as f64).clamp(0.0, 1.0)
        };

        let total_browser_ms: f64 = browser_segments
            .iter()
            .map(|seg| seg.duration().as_secs_f64() * 1000.0)
            .sum();
        let flagged_ms: f64 = flags
            .iter()
            .map(|f| (f.end - f.start).as_seconds_f64().max(0.0) * 1000.0)
            .sum();
        let time_ratio = if total_browser_ms > 0.0 {
            (flagged_ms / total_browser_ms).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let ratio = bucket_ratio.max(time_ratio);
        let distinct_codes: HashSet<&str> = flags.iter().map(|f| f.code.as_str()).collect();

        let confidence = if distinct_codes.len() >= 2 || ratio >= 0.75 {
            0.0
        } else {
            (1.0 - 0.55 - 0.60 * ratio).clamp(0.0, 1.0)
        };

        Some(DetectorVerdict {
            detector: self.name().to_owned(),
            human_confidence: confidence,
            flags,
        })
    }
}

impl BrowserBehaviorDetector {
    /// Проверка 1: Периодическое авто-переключение вкладок с нулевой клавиатурой.
    fn detect_periodic_tab_switching(
        &self,
        browser_segments: &[&ActivitySegment],
    ) -> Vec<AnomalyFlag> {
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

        let win_size = self.min_tab_switches.max(3);
        if switches.len() < win_size {
            return Vec::new();
        }

        let mut raw_flags = Vec::new();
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
            if cv <= self.max_tab_switch_cv {
                raw_flags.push(AnomalyFlag {
                    start: window.first().unwrap().at,
                    end: window.last().unwrap().end,
                    code: "periodic_tab_switching".to_owned(),
                    description: format!(
                        "Periodic tab switching without keyboard input (~{mean:.1} s, CV={cv:.3})"
                    ),
                });
            }
        }

        super::merge_overlapping_flags(raw_flags)
    }

    /// Проверка 2: Длительная непрерывная серия чистой мыши на одной вкладке без переключений.
    fn detect_static_tab_synthetic_motion(
        &self,
        browser_segments: &[&ActivitySegment],
    ) -> Vec<AnomalyFlag> {
        let mut flags = Vec::new();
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
                if let Some(flag) = self.evaluate_static_run(&run) {
                    flags.push(flag);
                }
                run.clear();
                current_tab = Some(tab);
            }

            for bucket in &seg.buckets {
                if run.last().is_some_and(|prev| {
                    (bucket.occurred_at - prev.occurred_at).as_seconds_f64() > 120.0
                }) {
                    if let Some(flag) = self.evaluate_static_run(&run) {
                        flags.push(flag);
                    }
                    run.clear();
                }

                if bucket.mouse_move_count >= 5
                    && bucket.keypress_count == 0
                    && bucket.mouse_click_count == 0
                {
                    run.push(bucket);
                } else {
                    if let Some(flag) = self.evaluate_static_run(&run) {
                        flags.push(flag);
                    }
                    run.clear();
                }
            }
        }

        if let Some(flag) = self.evaluate_static_run(&run) {
            flags.push(flag);
        }

        flags
    }

    fn evaluate_static_run(&self, run: &[&InputBucket]) -> Option<AnomalyFlag> {
        if run.len() < self.min_static_tab_motion_buckets {
            return None;
        }
        let start = run.first().unwrap().occurred_at;
        let end = run.last().unwrap().occurred_at + run.last().unwrap().duration;
        Some(AnomalyFlag {
            start,
            end,
            code: "static_browser_tab_synthetic_motion".to_owned(),
            description: format!(
                "Extended mouse-only activity on a static tab ({} consecutive intervals) without clicks, keyboard input, or tab changes",
                run.len()
            ),
        })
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
        let segments = vec![
            browser_seg(
                0,
                45,
                10,
                vec![InputBucket {
                    occurred_at: ts(15),
                    duration: Duration::from_secs(10),
                    keypress_count: 18,
                    mouse_click_count: 2,
                    mouse_move_count: 24,
                    kinematics: None,
                }],
            ),
            browser_seg(
                45,
                160,
                11,
                vec![InputBucket {
                    occurred_at: ts(80),
                    duration: Duration::from_secs(10),
                    keypress_count: 5,
                    mouse_click_count: 1,
                    mouse_move_count: 35,
                    kinematics: None,
                }],
            ),
            browser_seg(
                160,
                195,
                12,
                vec![InputBucket {
                    occurred_at: ts(175),
                    duration: Duration::from_secs(10),
                    keypress_count: 22,
                    mouse_click_count: 3,
                    mouse_move_count: 18,
                    kinematics: None,
                }],
            ),
        ];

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

        assert_eq!(verdict.human_confidence, 0.0);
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

        assert_eq!(verdict.human_confidence, 0.0);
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
