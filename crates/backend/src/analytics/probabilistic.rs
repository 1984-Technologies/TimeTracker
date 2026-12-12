use std::collections::{BTreeSet, HashMap};

use time::{Duration, OffsetDateTime};

use super::model::{
    ActivityCategory, ActivitySegment, AnomalyFlag, ConfidenceTimelinePoint, DetectorVerdict,
    DistributionPoint, HumanConfidenceDistribution, InputBucket, KinematicDistributionBucket,
    KinematicDistributions, KinematicFeatures, ProjectTimeDistribution,
};

const ANCHOR_DECAY_SECONDS: f64 = 180.0;
const GRID_STEPS: usize = 20;

/// Вычисляет вероятностное распределение времени и доли активной работы по проектам.
pub fn compute_project_distributions(
    segments: &[ActivitySegment],
    active_work_ms: u64,
) -> Vec<ProjectTimeDistribution> {
    if active_work_ms == 0 {
        return Vec::new();
    }

    struct AnchorInfo {
        start: OffsetDateTime,
        end: OffsetDateTime,
        project_key: String,
    }

    let mut project_names: HashMap<String, String> = HashMap::new();
    let mut anchors: Vec<AnchorInfo> = Vec::new();

    for seg in segments {
        if seg.is_idle {
            continue;
        }
        if let ActivityCategory::DeepWork {
            project: Some(name),
        } = &seg.category
        {
            let key = name.to_ascii_lowercase();
            project_names
                .entry(key.clone())
                .or_insert_with(|| name.clone());
            anchors.push(AnchorInfo {
                start: seg.start,
                end: seg.end,
                project_key: key,
            });
        }
    }

    if anchors.is_empty() {
        return Vec::new();
    }

    #[derive(Default)]
    struct ProjectAcc {
        direct_ms: f64,
        expected_ms: f64,
        variance_ms2: f64,
    }

    let mut acc: HashMap<String, ProjectAcc> = HashMap::new();
    for key in project_names.keys() {
        acc.insert(key.clone(), ProjectAcc::default());
    }

    for seg in segments {
        if seg.is_idle {
            continue;
        }
        let d_ms = seg.duration().as_secs_f64() * 1000.0;
        if d_ms <= 0.0 {
            continue;
        }

        match &seg.category {
            ActivityCategory::DeepWork {
                project: Some(name),
            } => {
                let key = name.to_ascii_lowercase();
                if let Some(entry) = acc.get_mut(&key) {
                    entry.direct_ms += d_ms;
                    entry.expected_ms += d_ms;
                }
            }
            ActivityCategory::DeepWork { project: None } | ActivityCategory::Uncategorized => {
                let w0 = if matches!(seg.category, ActivityCategory::DeepWork { project: None }) {
                    0.20
                } else {
                    0.60
                };

                let prev_anchor = anchors.iter().rfind(|a| a.end <= seg.start);
                let next_anchor = anchors.iter().find(|a| a.start >= seg.end);

                let mut weights: HashMap<&str, f64> = HashMap::new();
                if let Some(prev) = prev_anchor {
                    let dt = (seg.start - prev.end).as_seconds_f64().max(0.0);
                    *weights.entry(prev.project_key.as_str()).or_insert(0.0) +=
                        (-dt / ANCHOR_DECAY_SECONDS).exp();
                }
                if let Some(next) = next_anchor {
                    let dt = (next.start - seg.end).as_seconds_f64().max(0.0);
                    *weights.entry(next.project_key.as_str()).or_insert(0.0) +=
                        (-dt / ANCHOR_DECAY_SECONDS).exp();
                }

                let weight_sum: f64 = weights.values().sum();
                if weight_sum <= 0.0 {
                    continue;
                }

                let total_w = w0 + weight_sum;
                for (key, w) in weights {
                    let p = (w / total_w).clamp(0.0, 1.0);
                    if let Some(entry) = acc.get_mut(key) {
                        entry.expected_ms += d_ms * p;
                        entry.variance_ms2 += d_ms * d_ms * p * (1.0 - p);
                    }
                }
            }
            ActivityCategory::Communication | ActivityCategory::Distraction => {}
        }
    }

    let active_f = active_work_ms as f64;
    let mut results: Vec<ProjectTimeDistribution> = acc
        .into_iter()
        .filter_map(|(key, stats)| {
            let name = project_names.get(&key)?.clone();
            let direct_ms = stats.direct_ms.round().clamp(0.0, active_f);
            let mu = stats.expected_ms.clamp(direct_ms, active_f);
            let sigma = stats.variance_ms2.max(0.0).sqrt();

            const Z10: f64 = -1.281_551_565_544_600_4;
            const Z90: f64 = 1.281_551_565_544_600_4;

            let p10 = (mu + Z10 * sigma).clamp(direct_ms, mu);
            let p50 = mu;
            let p90 = (mu + Z90 * sigma).clamp(mu, active_f);

            let expected_share = (mu / active_f).clamp(0.0, 1.0);
            let p10_share = (p10 / active_f).clamp(0.0, 1.0);
            let p90_share = (p90 / active_f).clamp(0.0, 1.0);

            let curve_sigma_s = (sigma / active_f).max(0.02 * expected_share).max(0.008);
            let share_distribution = build_normal_share_curve(expected_share, curve_sigma_s);

            Some(ProjectTimeDistribution {
                project: name,
                direct_duration_ms: direct_ms as u64,
                expected_duration_ms: mu.round() as u64,
                std_dev_ms: sigma.round() as u64,
                p10_duration_ms: p10.round() as u64,
                p50_duration_ms: p50.round() as u64,
                p90_duration_ms: p90.round() as u64,
                expected_share,
                p10_share,
                p90_share,
                share_distribution,
            })
        })
        .collect();

    results.sort_by(|a, b| {
        b.expected_duration_ms
            .cmp(&a.expected_duration_ms)
            .then_with(|| a.project.cmp(&b.project))
    });

    results
}

fn build_normal_share_curve(mu_s: f64, sigma_s: f64) -> Vec<DistributionPoint> {
    let mut raw_points = Vec::with_capacity(GRID_STEPS + 1);
    let mut max_pdf = 0.0f64;

    for i in 0..=GRID_STEPS {
        let x = (i as f64) / (GRID_STEPS as f64);
        let z = (x - mu_s) / sigma_s;
        let pdf = (-0.5 * z * z).exp();
        if pdf > max_pdf {
            max_pdf = pdf;
        }
        let prob_at_least = (1.0 - normal_cdf(z)).clamp(0.0, 1.0);
        raw_points.push((x, pdf, prob_at_least));
    }

    let norm = if max_pdf > 0.0 { max_pdf } else { 1.0 };
    raw_points
        .into_iter()
        .map(|(x, pdf, prob_at_least)| DistributionPoint {
            x,
            density: (pdf / norm).clamp(0.0, 1.0),
            prob_at_least,
        })
        .collect()
}

/// Аппроксимация функции ошибок erf(x) (Abramowitz & Stegun 7.1.26) и стандартной нормальной CDF.
fn erf_approx(x: f64) -> f64 {
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let ax = x.abs();
    let t = 1.0 / (1.0 + 0.327_591_1 * ax);
    let poly = ((((1.061_405_429 * t - 1.453_152_027) * t + 1.421_413_741) * t
        - 0.284_496_736)
        * t
        + 0.254_829_592)
        * t;
    sign * (1.0 - poly * (-ax * ax).exp())
}

fn normal_cdf(z: f64) -> f64 {
    0.5 * (1.0 + erf_approx(z / std::f64::consts::SQRT_2))
}

/// Строит временной ряд вероятности P(human | t) по окнам (60с / 300с / 900с).
pub fn compute_confidence_timeline(
    segments: &[ActivitySegment],
    verdicts: &[DetectorVerdict],
    range_start: OffsetDateTime,
    range_end: OffsetDateTime,
) -> Vec<ConfidenceTimelinePoint> {
    if range_start >= range_end {
        return Vec::new();
    }

    let active_buckets: Vec<&InputBucket> = segments
        .iter()
        .filter(|seg| !seg.is_idle)
        .flat_map(|seg| seg.buckets.iter())
        .collect();

    if active_buckets.is_empty() {
        return Vec::new();
    }

    let first_ts = active_buckets
        .iter()
        .map(|b| b.occurred_at)
        .min()
        .unwrap_or(range_start);
    let last_ts = active_buckets
        .iter()
        .map(|b| b.occurred_at)
        .max()
        .unwrap_or(range_end);

    let span_secs = (last_ts - first_ts).whole_seconds().max(0);
    let step_secs = if span_secs <= 3_600 {
        60
    } else if span_secs <= 21_600 {
        300
    } else {
        900
    };
    let step = Duration::seconds(step_secs);

    let aligned_unix = first_ts.unix_timestamp().div_euclid(step_secs) * step_secs;
    let aligned_start = OffsetDateTime::from_unix_timestamp(aligned_unix)
        .unwrap_or(range_start)
        .max(range_start);

    let all_flags: Vec<&AnomalyFlag> = verdicts.iter().flat_map(|v| v.flags.iter()).collect();
    let mut timeline = Vec::new();
    let mut win_start = aligned_start;

    while win_start < range_end && win_start <= last_ts {
        let win_end = (win_start + step).min(range_end);
        let is_last = win_end == range_end;

        let bucket_count = active_buckets
            .iter()
            .filter(|b| {
                b.occurred_at >= win_start
                    && (b.occurred_at < win_end || (is_last && b.occurred_at <= win_end))
            })
            .count();

        if bucket_count > 0 {
            let mut codes = BTreeSet::new();
            for flag in &all_flags {
                let overlaps = (flag.start < win_end && flag.end > win_start)
                    || (flag.start == flag.end && flag.start >= win_start && flag.start < win_end);
                if overlaps {
                    codes.insert(flag.code.clone());
                }
            }

            let flag_codes: Vec<String> = codes.into_iter().collect();
            let human_probability = if flag_codes.is_empty() {
                1.0
            } else if flag_codes.len() >= 2 {
                0.0
            } else if is_hard_bot_flag(&flag_codes[0]) {
                0.05
            } else {
                0.20
            };

            timeline.push(ConfidenceTimelinePoint {
                start: win_start,
                end: win_end,
                human_probability,
                bucket_count: u32::try_from(bucket_count).unwrap_or(u32::MAX),
                flag_codes,
            });
        }

        win_start = win_end;
    }

    timeline
}

fn is_hard_bot_flag(code: &str) -> bool {
    matches!(
        code,
        "periodic_mouse_jiggler"
            | "replay_zero_tp_variance"
            | "unnaturally_straight_trajectories"
            | "robotic_pre_click_hover"
    )
}

/// Строит апостериорное Beta(alpha, beta)-распределение уверенности, что активность принадлежит человеку.
pub fn compute_human_confidence_distribution(
    segments: &[ActivitySegment],
    overall_confidence: Option<f64>,
) -> Option<HumanConfidenceDistribution> {
    let conf = overall_confidence?.clamp(0.0, 1.0);
    let sample_buckets: usize = segments
        .iter()
        .filter(|seg| !seg.is_idle)
        .map(|seg| seg.buckets.len())
        .sum();

    if sample_buckets == 0 {
        return None;
    }

    let n_eff = (sample_buckets as f64).clamp(4.0, 120.0);
    let alpha = 1.0 + conf * n_eff;
    let beta = 1.0 + (1.0 - conf) * n_eff;
    let mean = alpha / (alpha + beta);

    const FINE_STEPS: usize = 200;
    let mut log_vals = Vec::with_capacity(FINE_STEPS + 1);
    let mut max_log = f64::NEG_INFINITY;

    for i in 0..=FINE_STEPS {
        let x = (i as f64) / (FINE_STEPS as f64);
        let lv = log_unnorm_beta(x, alpha, beta);
        if lv.is_finite() && lv > max_log {
            max_log = lv;
        }
        log_vals.push(lv);
    }

    let raw_pdf: Vec<f64> = log_vals
        .into_iter()
        .map(|lv| {
            if lv.is_finite() && max_log.is_finite() {
                (lv - max_log).exp()
            } else {
                0.0
            }
        })
        .collect();

    let dx = 1.0 / (FINE_STEPS as f64);
    let mut cum_area = Vec::with_capacity(FINE_STEPS + 1);
    cum_area.push(0.0);
    let mut acc = 0.0;
    for pair in raw_pdf.windows(2) {
        acc += 0.5 * (pair[0] + pair[1]) * dx;
        cum_area.push(acc);
    }

    let total_area = if acc > 0.0 { acc } else { 1.0 };
    let cdf: Vec<f64> = cum_area
        .into_iter()
        .map(|a| (a / total_area).clamp(0.0, 1.0))
        .collect();

    let p10 = interpolate_quantile(&cdf, 0.10);
    let p90 = interpolate_quantile(&cdf, 0.90);

    let step_ratio = FINE_STEPS / GRID_STEPS;
    let mut max_grid_pdf = 0.0f64;
    for i in 0..=GRID_STEPS {
        let val = raw_pdf[i * step_ratio];
        if val > max_grid_pdf {
            max_grid_pdf = val;
        }
    }
    let pdf_norm = if max_grid_pdf > 0.0 {
        max_grid_pdf
    } else {
        1.0
    };

    let curve = (0..=GRID_STEPS)
        .map(|i| {
            let idx = i * step_ratio;
            DistributionPoint {
                x: (i as f64) / (GRID_STEPS as f64),
                density: (raw_pdf[idx] / pdf_norm).clamp(0.0, 1.0),
                prob_at_least: (1.0 - cdf[idx]).clamp(0.0, 1.0),
            }
        })
        .collect();

    Some(HumanConfidenceDistribution {
        alpha,
        beta,
        mean,
        p10,
        p90,
        sample_buckets: u32::try_from(sample_buckets).unwrap_or(u32::MAX),
        curve,
    })
}

fn log_unnorm_beta(x: f64, alpha: f64, beta: f64) -> f64 {
    let t1 = if x <= 0.0 {
        if (alpha - 1.0).abs() < 1e-12 {
            0.0
        } else {
            f64::NEG_INFINITY
        }
    } else {
        (alpha - 1.0) * x.ln()
    };

    let t2 = if x >= 1.0 {
        if (beta - 1.0).abs() < 1e-12 {
            0.0
        } else {
            f64::NEG_INFINITY
        }
    } else {
        (beta - 1.0) * (1.0 - x).ln()
    };

    if t1.is_finite() && t2.is_finite() {
        t1 + t2
    } else {
        f64::NEG_INFINITY
    }
}

fn interpolate_quantile(cdf: &[f64], target: f64) -> f64 {
    let steps = cdf.len().saturating_sub(1);
    if steps == 0 {
        return target;
    }
    for i in 1..cdf.len() {
        if cdf[i] >= target {
            let span = cdf[i] - cdf[i - 1];
            let frac = if span > 1e-12 {
                (target - cdf[i - 1]) / span
            } else {
                0.0
            };
            return (((i - 1) as f64 + frac) / (steps as f64)).clamp(0.0, 1.0);
        }
    }
    1.0
}

/// Собирает гистограммы распределения кинематических признаков курсора.
pub fn compute_kinematic_distributions(
    segments: &[ActivitySegment],
) -> Option<KinematicDistributions> {
    let samples: Vec<(&InputBucket, &KinematicFeatures)> = segments
        .iter()
        .filter(|seg| !seg.is_idle)
        .flat_map(|seg| seg.buckets.iter())
        .filter_map(|b| b.kinematics.as_ref().map(|k| (b, k)))
        .collect();

    if samples.is_empty() {
        return None;
    }

    let mut asym = [0u32; 5];
    let mut tp = [0u32; 5];
    let mut straight = [0u32; 4];
    let mut hover = [0u32; 4];

    for (bucket, k) in &samples {
        let a_idx = if k.mean_velocity_asymmetry < 0.25 {
            0
        } else if k.mean_velocity_asymmetry < 0.42 {
            1
        } else if k.mean_velocity_asymmetry < 0.45 {
            2
        } else if k.mean_velocity_asymmetry <= 0.55 {
            3
        } else {
            4
        };
        asym[a_idx] += 1;

        let t_idx = if k.mean_throughput_bps < 1.5 {
            0
        } else if k.mean_throughput_bps < 5.0 {
            1
        } else if k.mean_throughput_bps < 10.0 {
            2
        } else if k.mean_throughput_bps <= 18.0 {
            3
        } else {
            4
        };
        tp[t_idx] += 1;

        let s_idx = if k.mean_straightness_ratio < 1.02 {
            0
        } else if k.mean_straightness_ratio < 1.10 {
            1
        } else if k.mean_straightness_ratio <= 1.25 {
            2
        } else {
            3
        };
        straight[s_idx] += 1;

        if bucket.mouse_click_count > 0 {
            let h_idx = if k.mean_pre_click_hover_ms < 15.0 {
                0
            } else if k.mean_pre_click_hover_ms < 50.0 {
                1
            } else if k.mean_pre_click_hover_ms <= 200.0 {
                2
            } else {
                3
            };
            hover[h_idx] += 1;
        }
    }

    Some(KinematicDistributions {
        total_samples: u32::try_from(samples.len()).unwrap_or(u32::MAX),
        asymmetry_bins: vec![
            bin("0.00–0.25", asym[0], false),
            bin("0.25–0.42", asym[1], true),
            bin("0.42–0.45", asym[2], false),
            bin("0.45–0.55", asym[3], false),
            bin("0.55–1.00", asym[4], false),
        ],
        throughput_bins: vec![
            bin("< 1.5", tp[0], false),
            bin("1.5–5.0", tp[1], true),
            bin("5.0–10.0", tp[2], true),
            bin("10.0–18.0", tp[3], true),
            bin("> 18.0", tp[4], false),
        ],
        straightness_bins: vec![
            bin("< 1.02", straight[0], false),
            bin("1.02–1.10", straight[1], true),
            bin("1.10–1.25", straight[2], true),
            bin("> 1.25", straight[3], false),
        ],
        hover_ms_bins: vec![
            bin("< 15 ms", hover[0], false),
            bin("15–50 ms", hover[1], true),
            bin("50–200 ms", hover[2], true),
            bin("> 200 ms", hover[3], true),
        ],
    })
}

fn bin(label: &str, count: u32, is_human_zone: bool) -> KinematicDistributionBucket {
    KinematicDistributionBucket {
        label: label.to_owned(),
        count,
        is_human_zone,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::analytics::model::WorkContext;

    fn ts(sec: i64) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(sec).unwrap()
    }

    fn seg(
        start: i64,
        end: i64,
        category: ActivityCategory,
        buckets: Vec<InputBucket>,
    ) -> ActivitySegment {
        ActivitySegment {
            start: ts(start),
            end: ts(end),
            is_idle: false,
            context: Some(WorkContext {
                app_id: "code".to_owned(),
                window_title: None,
                browser_domain: None,
                browser_title: None,
            }),
            category,
            buckets,
        }
    }

    #[test]
    fn attributes_adjacent_unclassified_work_probabilistically_to_project() {
        let segments = vec![
            seg(
                0,
                100,
                ActivityCategory::DeepWork {
                    project: Some("TimeTracker".to_owned()),
                },
                vec![],
            ),
            // Терминал / документация без явного имени проекта сразу после IDE
            seg(
                100,
                200,
                ActivityCategory::DeepWork { project: None },
                vec![],
            ),
            // Коммуникация не должна получать вес проекта
            seg(200, 300, ActivityCategory::Communication, vec![]),
        ];

        let dists = compute_project_distributions(&segments, 300_000);
        assert_eq!(dists.len(), 1);
        let tt = &dists[0];
        assert_eq!(tt.project, "TimeTracker");
        assert_eq!(tt.direct_duration_ms, 100_000);
        assert!(tt.expected_duration_ms > tt.direct_duration_ms);
        assert!(tt.p10_duration_ms <= tt.p50_duration_ms);
        assert!(tt.p50_duration_ms <= tt.p90_duration_ms);
        assert_eq!(tt.share_distribution.len(), 21);

        // Хвостовая вероятность P(share >= x) должна монотонно не возрастать
        for pair in tt.share_distribution.windows(2) {
            assert!(pair[0].prob_at_least >= pair[1].prob_at_least);
        }
    }

    #[test]
    fn builds_confidence_timeline_across_mixed_shift() {
        let human_buckets: Vec<InputBucket> = (0..4)
            .map(|i| InputBucket {
                occurred_at: ts(10 + i * 10),
                duration: Duration::from_secs(10),
                keypress_count: 20,
                mouse_click_count: 1,
                mouse_move_count: 15,
                kinematics: None,
            })
            .collect();
        let bot_buckets: Vec<InputBucket> = (0..4)
            .map(|i| InputBucket {
                occurred_at: ts(70 + i * 10),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 2,
                mouse_move_count: 45,
                kinematics: None,
            })
            .collect();

        let segments = vec![
            seg(
                0,
                60,
                ActivityCategory::DeepWork { project: None },
                human_buckets,
            ),
            seg(
                60,
                120,
                ActivityCategory::DeepWork { project: None },
                bot_buckets,
            ),
        ];

        let verdicts = vec![DetectorVerdict {
            detector: "fitts_kinematic_detector".to_owned(),
            human_confidence: 0.0,
            flags: vec![
                AnomalyFlag {
                    start: ts(60),
                    end: ts(120),
                    code: "symmetric_velocity_profile".to_owned(),
                    description: "bot".to_owned(),
                },
                AnomalyFlag {
                    start: ts(60),
                    end: ts(120),
                    code: "robotic_pre_click_hover".to_owned(),
                    description: "bot".to_owned(),
                },
            ],
        }];

        let timeline = compute_confidence_timeline(&segments, &verdicts, ts(0), ts(120));
        assert_eq!(timeline.len(), 2);
        assert_eq!(timeline[0].human_probability, 1.0);
        assert!(timeline[0].flag_codes.is_empty());
        assert_eq!(timeline[1].human_probability, 0.0);
        assert_eq!(timeline[1].flag_codes.len(), 2);
    }

    #[test]
    fn computes_beta_distribution_for_extreme_confidences() {
        let buckets: Vec<InputBucket> = (0..30)
            .map(|i| InputBucket {
                occurred_at: ts(100 + i * 10),
                duration: Duration::from_secs(10),
                keypress_count: 10,
                mouse_click_count: 1,
                mouse_move_count: 20,
                kinematics: None,
            })
            .collect();
        let segments = vec![seg(
            100,
            400,
            ActivityCategory::DeepWork { project: None },
            buckets,
        )];

        let bot_dist = compute_human_confidence_distribution(&segments, Some(0.0))
            .expect("bot beta dist must exist");
        assert!(bot_dist.p90 < 0.25, "expected p90 < 0.25, got {}", bot_dist.p90);

        let human_dist = compute_human_confidence_distribution(&segments, Some(1.0))
            .expect("human beta dist must exist");
        assert!(
            human_dist.p10 > 0.75,
            "expected p10 > 0.75, got {}",
            human_dist.p10
        );
    }

    #[test]
    fn aggregates_kinematic_histograms() {
        let buckets = vec![
            InputBucket {
                occurred_at: ts(10),
                duration: Duration::from_secs(10),
                keypress_count: 10,
                mouse_click_count: 1,
                mouse_move_count: 20,
                kinematics: Some(KinematicFeatures {
                    trajectory_count: 2,
                    mean_throughput_bps: 4.1,
                    throughput_variance: 0.4,
                    mean_velocity_asymmetry: 0.32,
                    mean_straightness_ratio: 1.08,
                    mean_pre_click_hover_ms: 85.0,
                    approach_angle_alignment: 0.7,
                }),
            },
            InputBucket {
                occurred_at: ts(20),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 2,
                mouse_move_count: 45,
                kinematics: Some(KinematicFeatures {
                    trajectory_count: 4,
                    mean_throughput_bps: 8.8,
                    throughput_variance: 0.01,
                    mean_velocity_asymmetry: 0.50,
                    mean_straightness_ratio: 1.005,
                    mean_pre_click_hover_ms: 3.0,
                    approach_angle_alignment: 0.1,
                }),
            },
        ];

        let segments = vec![seg(
            0,
            30,
            ActivityCategory::DeepWork { project: None },
            buckets,
        )];

        let kin_dist = compute_kinematic_distributions(&segments).expect("kinematic dist");
        assert_eq!(kin_dist.total_samples, 2);
        assert_eq!(kin_dist.asymmetry_bins[1].count, 1);
        assert!(kin_dist.asymmetry_bins[1].is_human_zone);
        assert_eq!(kin_dist.asymmetry_bins[3].count, 1);
        assert!(!kin_dist.asymmetry_bins[3].is_human_zone);
        assert_eq!(kin_dist.hover_ms_bins[0].count, 1);
        assert_eq!(kin_dist.hover_ms_bins[2].count, 1);
    }

    #[test]
    fn uses_minute_windows_for_short_activity_inside_24h_range() {
        // Имитация 10-минутной сессии внутри 24-часового окна фильтра UI
        let range_start = ts(1_700_000_000);
        let range_end = range_start + time::Duration::hours(24);
        let session_start = range_end - time::Duration::minutes(10);

        let buckets: Vec<InputBucket> = (0..10)
            .map(|i| InputBucket {
                occurred_at: session_start + time::Duration::minutes(i) + time::Duration::seconds(10),
                duration: Duration::from_secs(10),
                keypress_count: 20,
                mouse_click_count: 1,
                mouse_move_count: 15,
                kinematics: None,
            })
            .collect();

        let segments = vec![seg(
            session_start.unix_timestamp(),
            range_end.unix_timestamp(),
            ActivityCategory::DeepWork { project: None },
            buckets,
        )];

        let timeline = compute_confidence_timeline(&segments, &[], range_start, range_end);
        assert_eq!(timeline.len(), 10);
        assert!(timeline.iter().all(|pt| (pt.end - pt.start) <= time::Duration::seconds(60)));
    }
}
