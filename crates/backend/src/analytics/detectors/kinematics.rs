use std::collections::BTreeMap;

use time::OffsetDateTime;

use crate::analytics::{
    detectors::evidence::{
        ConfidenceConfig, EvidenceInterval, SignalFamily, linear_ramp, linear_ramp_down,
        overall_confidence_for_intervals,
    },
    model::{ActivitySegment, AnomalyFlag, DetectorVerdict, InputBucket, KinematicFeatures},
    ports::AuthenticityDetector,
};

/// Детектор биометрии и физики движений курсора (MacKenzie, Grossman & Balakrishnan, Yu et al.).
/// Анализирует поток в скользящем окне бакетов внутри каждого непрерывного участка наблюдений,
/// чтобы отлавливать подмену человека ботом и не склеивать окна через длительные разрывы.
#[derive(Clone, Debug)]
pub struct FittsKinematicDetector {
    /// Размер скользящего окна в бакетах (8 бакетов ≈ 80–120 секунд активной работы).
    pub window_size: usize,
    /// Максимально допустимый разрыв между соседними бакетами внутри одного участка (секунды).
    pub max_sample_gap_sec: f64,
    /// Предварительная некалиброванная конфигурация Evidence-модели.
    pub config: ConfidenceConfig,
}

impl Default for FittsKinematicDetector {
    fn default() -> Self {
        Self {
            window_size: 8,
            max_sample_gap_sec: 120.0,
            config: ConfidenceConfig::default(),
        }
    }
}

impl AuthenticityDetector for FittsKinematicDetector {
    fn name(&self) -> &'static str {
        "fitts_kinematic_detector"
    }

    fn evaluate(&self, timeline: &[ActivitySegment]) -> Option<DetectorVerdict> {
        // Разбиваем наблюдения на непрерывные участки: сбрасываем серию на idle-сегментах
        // и при разрывах между бакетами свыше `max_sample_gap_sec`.
        let mut runs: Vec<Vec<(&InputBucket, &KinematicFeatures)>> = Vec::new();
        let mut current: Vec<(&InputBucket, &KinematicFeatures)> = Vec::new();

        for seg in timeline {
            if seg.is_idle {
                if current.len() >= 5 {
                    runs.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
                continue;
            }
            for bucket in &seg.buckets {
                let Some(k) = bucket.kinematics.as_ref() else {
                    continue;
                };
                if let Some((prev, _)) = current.last()
                    && (bucket.start() - prev.end()).as_seconds_f64() > self.max_sample_gap_sec
                {
                    if current.len() >= 5 {
                        runs.push(std::mem::take(&mut current));
                    } else {
                        current.clear();
                    }
                }
                current.push((bucket, k));
            }
        }
        if current.len() >= 5 {
            runs.push(current);
        }

        if runs.is_empty() {
            return None;
        }

        struct WindowHit {
            run_idx: usize,
            start_idx: usize,
            end_idx: usize,
            start: OffsetDateTime,
            end: OffsetDateTime,
            cap: f64,
            raw_strength: f64,
            description: String,
        }

        let mut hits_by_code: BTreeMap<&'static str, Vec<WindowHit>> = BTreeMap::new();

        for (run_idx, samples) in runs.iter().enumerate() {
            let win_len = self.window_size.min(samples.len()).max(5);

            for start_idx in 0..=samples.len().saturating_sub(win_len) {
                let end_idx = start_idx + win_len;
                let window = &samples[start_idx..end_idx];
                let win_start = window.first().unwrap().0.start();
                let win_end = window.last().unwrap().0.end();
                let n = window.len() as f64;

                let asymmetry_values: Vec<f64> = window
                    .iter()
                    .map(|(_, k)| k.mean_velocity_asymmetry)
                    .collect();
                let (mean_asymmetry, asymmetry_std) = super::mean_and_std(&asymmetry_values);
                let is_symmetric = (0.48..=0.52).contains(&mean_asymmetry) && asymmetry_std < 0.038;

                let mean_tp = window
                    .iter()
                    .map(|(_, k)| k.mean_throughput_bps)
                    .sum::<f64>()
                    / n;
                let cross_var_tp = window
                    .iter()
                    .map(|(_, k)| {
                        let d = k.mean_throughput_bps - mean_tp;
                        d * d
                    })
                    .sum::<f64>()
                    / n;
                let cv_tp = cross_var_tp.sqrt() / mean_tp.max(0.1);

                let multi_traj_vars: Vec<f64> = window
                    .iter()
                    .filter(|(_, k)| k.trajectory_count >= 2)
                    .map(|(_, k)| k.throughput_variance)
                    .collect();
                let within_var_tp = if multi_traj_vars.len() >= 3 {
                    Some(multi_traj_vars.iter().sum::<f64>() / (multi_traj_vars.len() as f64))
                } else {
                    None
                };

                let mean_straightness = window
                    .iter()
                    .map(|(_, k)| k.mean_straightness_ratio)
                    .sum::<f64>()
                    / n;

                let click_hovers: Vec<f64> = window
                    .iter()
                    .filter(|(b, _)| b.mouse_click_count > 0)
                    .map(|(_, k)| k.mean_pre_click_hover_ms)
                    .collect();
                let mean_hover_ms = if click_hovers.len() >= 3 {
                    Some(click_hovers.iter().sum::<f64>() / (click_hovers.len() as f64))
                } else {
                    None
                };

                let mean_alignment = window
                    .iter()
                    .map(|(_, k)| k.approach_angle_alignment)
                    .sum::<f64>()
                    / n;

                let mut push_hit =
                    |code: &'static str, cap: f64, raw_strength: f64, description: String| {
                        hits_by_code.entry(code).or_default().push(WindowHit {
                            run_idx,
                            start_idx,
                            end_idx,
                            start: win_start,
                            end: win_end,
                            cap,
                            raw_strength: raw_strength.clamp(0.0, 1.0),
                            description,
                        });
                    };

                // 1. Симметричный профиль скорости (MacKenzie / Yu): кривые Безье дают стабильный пик ~0.50 с малым разбросом
                if is_symmetric {
                    let center_s = linear_ramp_down((mean_asymmetry - 0.50).abs(), 0.02, 0.0);
                    let std_s = linear_ramp_down(asymmetry_std, 0.038, 0.0);
                    let raw_strength = 0.45 + 0.55 * 0.5 * (center_s + std_s);
                    push_hit(
                        "symmetric_velocity_profile",
                        self.config.cap_symmetric_velocity,
                        raw_strength,
                        format!(
                            "Symmetric trajectory speed profile (t_peak/MT={mean_asymmetry:.2}, std={asymmetry_std:.3}): no visual correction phase detected"
                        ),
                    );
                }

                // 2. Низкая дисперсия пропускной способности с учётом внутрибакетной вариативности
                // и размера выборки (защита от ложных срабатываний в узком диапазоне живых скоростей).
                let is_low_tp_variance = match within_var_tp {
                    Some(w_var) => {
                        (w_var < 0.15 && cross_var_tp < 0.03 && cv_tp < 0.06)
                            || (w_var < 0.04 && cross_var_tp < 0.20 && cv_tp < 0.12)
                    }
                    None => cross_var_tp < 0.015 && cv_tp < 0.04,
                };
                if is_low_tp_variance {
                    let cross_s = linear_ramp_down(cv_tp, 0.12, 0.0);
                    let within_s =
                        within_var_tp.map_or(cross_s, |w| linear_ramp_down(w, 0.04, 0.0));
                    let raw_strength = 0.45 + 0.55 * cross_s.max(within_s);
                    push_hit(
                        "replay_zero_tp_variance",
                        self.config.cap_low_tp_variance,
                        raw_strength,
                        format!(
                            "Low throughput variability (cross_var_TP={cross_var_tp:.4}, CV_TP={cv_tp:.3}): possible repeated playback"
                        ),
                    );
                }

                let has_other_kinematic_anomaly =
                    is_symmetric || is_low_tp_variance || mean_alignment < 0.30;

                // 3. Неестественно прямые траектории: ужесточённый автономный порог < 1.003;
                // зона 1.003..1.02 требует подтверждения другой аномалией кинематики.
                let is_straight_synthetic = mean_straightness < 1.003
                    || (mean_straightness < 1.02 && has_other_kinematic_anomaly);
                if is_straight_synthetic {
                    let raw_strength = if mean_straightness < 1.003 {
                        0.70 + 0.30 * linear_ramp_down(mean_straightness, 1.003, 1.000)
                    } else {
                        0.35 + 0.35 * linear_ramp_down(mean_straightness, 1.02, 1.003)
                    };
                    push_hit(
                        "unnaturally_straight_trajectories",
                        self.config.cap_straight_trajectories,
                        raw_strength,
                        format!(
                            "Unnaturally straight trajectories (L/A={mean_straightness:.3}): no natural arc detected"
                        ),
                    );
                }

                // 4. Отсутствие паузы зрительной доводки перед кликами, подтвержденное кинематикой
                if let Some(hover_ms) = mean_hover_ms
                    && hover_ms < 10.0
                    && (mean_straightness < 1.015
                        || is_symmetric
                        || mean_alignment < 0.30
                        || is_low_tp_variance)
                {
                    let raw_strength = 0.45 + 0.55 * linear_ramp_down(hover_ms, 10.0, 0.0);
                    push_hit(
                        "robotic_pre_click_hover",
                        self.config.cap_robotic_hover,
                        raw_strength,
                        format!(
                            "Possible synthetic click without an aiming phase (mean hover={hover_ms:.1} ms)"
                        ),
                    );
                }

                // 5. Несогласованный разброс кликов (Grossman & Balakrishnan)
                if mean_alignment < 0.30 {
                    let raw_strength = 0.45 + 0.55 * linear_ramp_down(mean_alignment, 0.30, 0.0);
                    push_hit(
                        "unaligned_click_scatter",
                        self.config.cap_unaligned_clicks,
                        raw_strength,
                        format!(
                            "Click dispersion does not correlate with the cursor approach direction (alignment={mean_alignment:.2})"
                        ),
                    );
                }

                // 6. Сверхчеловеческая пропускная способность: либо явный телепорт (> 35 бит/с),
                // либо быстрые перелёты (> 8 бит/с) в сочетании с независимым признаком синтетики.
                let is_superhuman_tp = mean_tp > 35.0
                    || (mean_tp > 8.0
                        && (is_symmetric || mean_straightness < 1.003 || is_low_tp_variance));
                if is_superhuman_tp {
                    let raw_strength = if mean_tp > 35.0 {
                        0.75 + 0.25 * linear_ramp(mean_tp, 35.0, 60.0)
                    } else {
                        0.45 + 0.40 * linear_ramp(mean_tp, 8.0, 20.0)
                    };
                    push_hit(
                        "superhuman_throughput",
                        self.config.cap_superhuman_tp,
                        raw_strength,
                        format!(
                            "Unusually high throughput (mean_TP={mean_tp:.2} bits/s, L/A={mean_straightness:.3})"
                        ),
                    );
                }

                // 7. Параметрическое блуждание без кликов (LogNormal + Bezier с линейной скоростью, например BusyMonkey):
                // срабатывает даже если скрипт нажимает CapsLock/Alt+Tab (keypress_count > 0).
                if window.len() >= 8 {
                    let total_clicks: u64 = window.iter().map(|(b, _)| b.mouse_click_count).sum();
                    let total_trajectories: u32 =
                        window.iter().map(|(_, k)| k.trajectory_count).sum();
                    let straightness_values: Vec<f64> = window
                        .iter()
                        .map(|(_, k)| k.mean_straightness_ratio)
                        .collect();
                    let (_, straightness_std) = super::mean_and_std(&straightness_values);

                    let is_parametric_wandering = total_clicks == 0
                        && total_trajectories >= 12
                        && mean_tp <= 5.0
                        && cross_var_tp < 0.65
                        && asymmetry_std < 0.030
                        && mean_straightness <= 1.12
                        && straightness_std < 0.030;
                    if is_parametric_wandering {
                        let asym_s = linear_ramp_down(asymmetry_std, 0.030, 0.005);
                        let str_s = linear_ramp_down(straightness_std, 0.030, 0.005);
                        let raw_strength = 0.50 + 0.50 * 0.5 * (asym_s + str_s);
                        push_hit(
                            "parametric_zero_click_wandering",
                            self.config.cap_parametric_wandering,
                            raw_strength,
                            format!(
                                "Parametric ballistic cursor wandering without clicks (mean_TP={mean_tp:.2} bits/s, asym_std={asymmetry_std:.3}, L/A_std={straightness_std:.3})"
                            ),
                        );
                    }
                }
            }
        }

        // Учитываем корреляцию перекрывающихся скользящих окон строго внутри каждого непрерывного участка:
        // duration_factor считается по числу уникальных индексов бакетов в каждом связном эпизоде.
        let mut evidence_intervals: Vec<EvidenceInterval> = Vec::new();
        for (code, hits) in hits_by_code {
            let family = SignalFamily::from_flag_code(code);
            let mut i = 0;
            while i < hits.len() {
                let group_run_idx = hits[i].run_idx;
                let group_start_idx = hits[i].start_idx;
                let mut group_end_idx = hits[i].end_idx;
                let mut j = i + 1;
                while j < hits.len()
                    && hits[j].run_idx == group_run_idx
                    && hits[j].start_idx <= group_end_idx
                {
                    if hits[j].end_idx > group_end_idx {
                        group_end_idx = hits[j].end_idx;
                    }
                    j += 1;
                }
                let unique_buckets = group_end_idx.saturating_sub(group_start_idx);
                let duration_factor = 0.50 + 0.50 * linear_ramp(unique_buckets as f64, 8.0, 24.0);
                for hit in &hits[i..j] {
                    if hit.end <= hit.start {
                        continue;
                    }
                    let evidence = (hit.cap * hit.raw_strength * duration_factor).clamp(0.0, 1.0);
                    if evidence < self.config.noise_floor {
                        continue;
                    }
                    evidence_intervals.push(EvidenceInterval {
                        start: hit.start,
                        end: hit.end,
                        family,
                        evidence,
                        flag: AnomalyFlag {
                            start: hit.start,
                            end: hit.end,
                            code: code.to_owned(),
                            description: hit.description.clone(),
                        },
                    });
                }
                i = j;
            }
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

#[cfg(test)]
mod tests {
    use std::time::Duration;
    use time::OffsetDateTime;

    use super::*;
    use crate::analytics::model::ActivityCategory;

    fn ts(sec: i64) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(sec).unwrap()
    }

    fn bucket(sec: i64, k: KinematicFeatures) -> InputBucket {
        InputBucket {
            occurred_at: ts(sec),
            duration: Duration::from_secs(10),
            keypress_count: 10,
            mouse_click_count: 1,
            mouse_move_count: 30,
            kinematics: Some(k),
        }
    }

    fn human_features(i: usize) -> KinematicFeatures {
        KinematicFeatures {
            trajectory_count: 4,
            mean_throughput_bps: 3.8 + (i % 4) as f64 * 0.25,
            throughput_variance: 0.65 + (i % 3) as f64 * 0.1,
            mean_velocity_asymmetry: 0.31 + (i % 3) as f64 * 0.02,
            mean_straightness_ratio: 1.09,
            mean_pre_click_hover_ms: 85.0,
            approach_angle_alignment: 0.74,
        }
    }

    fn bot_features() -> KinematicFeatures {
        KinematicFeatures {
            trajectory_count: 4,
            mean_throughput_bps: 9.2,
            throughput_variance: 0.005,
            mean_velocity_asymmetry: 0.50,
            mean_straightness_ratio: 1.00,
            mean_pre_click_hover_ms: 0.0,
            approach_angle_alignment: 0.0,
        }
    }

    #[test]
    fn detects_bot_takeover_in_second_half_of_mixed_shift() {
        let mut buckets = Vec::new();
        // Первые 12 бакетов — живой человек
        for i in 0..12 {
            buckets.push(bucket(1000 + (i as i64) * 10, human_features(i)));
        }
        // Следующие 12 бакетов — подмена ботом
        for i in 12..24 {
            buckets.push(bucket(1000 + (i as i64) * 10, bot_features()));
        }

        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1240),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };

        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");

        assert!(
            verdict.human_confidence < 0.35,
            "expected low confidence on mixed shift, got {}",
            verdict.human_confidence
        );
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "symmetric_velocity_profile")
        );
        // Граница флага должна начинаться не с 1000с (где работал человек), а ближе к 1120с
        let first_flag_start = verdict.flags.iter().map(|f| f.start).min().unwrap();
        assert!(first_flag_start >= ts(1080));
    }

    #[test]
    fn does_not_false_positive_on_single_trajectory_human_buckets() {
        let mut buckets = Vec::new();
        // 10 бакетов живого человека, где в каждом окне была ровно 1 траектория (внутрибакетная var_tp == 0.0),
        // но разный throughput между бакетами.
        let tps = [3.1, 4.4, 2.8, 4.9, 3.6, 5.1, 3.3, 4.2, 2.9, 4.7];
        for (i, &tp) in tps.iter().enumerate() {
            buckets.push(bucket(
                1000 + (i as i64) * 10,
                KinematicFeatures {
                    trajectory_count: 1,
                    mean_throughput_bps: tp,
                    throughput_variance: 0.0,
                    mean_velocity_asymmetry: 0.30 + (i % 4) as f64 * 0.02,
                    mean_straightness_ratio: 1.08 + (i % 3) as f64 * 0.02,
                    mean_pre_click_hover_ms: 75.0 + (i % 3) as f64 * 15.0,
                    approach_angle_alignment: 0.72,
                },
            ));
        }

        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1100),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };

        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");

        assert_eq!(verdict.human_confidence, 1.0);
        assert!(verdict.flags.is_empty());
    }

    #[test]
    fn hits_zero_confidence_on_noisy_bezier_bot() {
        let mut buckets = Vec::new();
        for i in 0..10 {
            buckets.push(bucket(
                1000 + (i as i64) * 10,
                KinematicFeatures {
                    trajectory_count: 4,
                    mean_throughput_bps: 7.8 + (i % 3) as f64 * 0.6,
                    throughput_variance: 0.32,
                    mean_velocity_asymmetry: 0.48 + (i % 3) as f64 * 0.02,
                    mean_straightness_ratio: 1.008 + (i % 2) as f64 * 0.005,
                    mean_pre_click_hover_ms: 4.0 + (i % 3) as f64 * 2.0,
                    approach_angle_alignment: 0.22 + (i % 2) as f64 * 0.04,
                },
            ));
        }

        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1100),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };

        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");

        assert!(
            verdict.human_confidence < 0.70,
            "expected drop on noisy bezier bot, got {}",
            verdict.human_confidence
        );
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "unnaturally_straight_trajectories")
        );
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "robotic_pre_click_hover")
        );
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "superhuman_throughput")
        );
    }

    #[test]
    fn does_not_false_positive_on_fast_human_mouse_sweeps() {
        let mut buckets = Vec::new();
        // Быстрые перелёты курсора реального разработчика (11..14 бит/с), но с естественной дугой,
        // ранним пиком скорости, нормальной паузой перед кликом и разбросом кликов.
        for i in 0..10 {
            buckets.push(bucket(
                1000 + (i as i64) * 10,
                KinematicFeatures {
                    trajectory_count: 4,
                    mean_throughput_bps: 11.0 + (i % 4) as f64 * 0.8,
                    throughput_variance: 2.1 + (i % 3) as f64 * 0.5,
                    mean_velocity_asymmetry: 0.29 + (i % 4) as f64 * 0.02,
                    mean_straightness_ratio: 1.07 + (i % 3) as f64 * 0.03,
                    mean_pre_click_hover_ms: 65.0 + (i % 4) as f64 * 15.0,
                    approach_angle_alignment: 0.68 + (i % 3) as f64 * 0.04,
                },
            ));
        }

        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1100),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };

        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");

        assert_eq!(verdict.human_confidence, 1.0);
        assert!(verdict.flags.is_empty());
    }

    #[test]
    fn does_not_false_positive_on_wayland_on_the_fly_clicks() {
        let mut buckets = Vec::new();
        // На 60Hz Wayland (шаг 16мс) клики «на лету» дают hover 12..15мс при полностью живой траектории
        for i in 0..10 {
            buckets.push(bucket(
                1000 + (i as i64) * 10,
                KinematicFeatures {
                    trajectory_count: 4,
                    mean_throughput_bps: 4.5 + (i % 4) as f64 * 0.7,
                    throughput_variance: 1.4 + (i % 3) as f64 * 0.3,
                    mean_velocity_asymmetry: 0.30 + (i % 4) as f64 * 0.02,
                    mean_straightness_ratio: 1.06 + (i % 3) as f64 * 0.02,
                    mean_pre_click_hover_ms: 12.0 + (i % 4) as f64,
                    approach_angle_alignment: 0.65 + (i % 3) as f64 * 0.04,
                },
            ));
        }

        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1100),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };

        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");

        assert_eq!(verdict.human_confidence, 1.0);
        assert!(verdict.flags.is_empty());
    }

    #[test]
    fn does_not_flag_high_variance_human_asymmetry_averaging_near_half() {
        // Живые траектории с большим разбросом асимметрии (0.28..0.68), случайно дающие среднее ~0.49
        let asymmetries = [0.28, 0.67, 0.31, 0.65, 0.34, 0.66, 0.30, 0.68, 0.35, 0.64];
        let buckets: Vec<InputBucket> = asymmetries
            .iter()
            .enumerate()
            .map(|(i, &asym)| {
                bucket(
                    1000 + (i as i64) * 10,
                    KinematicFeatures {
                        trajectory_count: 3,
                        mean_throughput_bps: 4.1 + (i % 4) as f64 * 0.6,
                        throughput_variance: 1.2,
                        mean_velocity_asymmetry: asym,
                        mean_straightness_ratio: 1.09,
                        mean_pre_click_hover_ms: 70.0,
                        approach_angle_alignment: 0.72,
                    },
                )
            })
            .collect();

        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1100),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };

        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");

        assert_eq!(verdict.human_confidence, 1.0);
        assert!(verdict.flags.is_empty());
    }

    #[test]
    fn does_not_flag_in_place_clicks_with_zero_hover() {
        // Клики на месте без длинной траектории до клика дают mean_pre_click_hover_ms = 0,
        // при этом остальные траектории в бакете полностью живые.
        let buckets: Vec<InputBucket> = (0..10)
            .map(|i| {
                bucket(
                    1000 + (i as i64) * 10,
                    KinematicFeatures {
                        trajectory_count: 2,
                        mean_throughput_bps: 3.8 + (i % 4) as f64 * 0.5,
                        throughput_variance: 0.9,
                        mean_velocity_asymmetry: 0.31 + (i % 3) as f64 * 0.03,
                        mean_straightness_ratio: 1.08,
                        mean_pre_click_hover_ms: 0.0,
                        approach_angle_alignment: 0.75,
                    },
                )
            })
            .collect();

        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1100),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };

        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");

        assert_eq!(verdict.human_confidence, 1.0);
        assert!(verdict.flags.is_empty());
    }

    #[test]
    fn does_not_false_positive_on_high_sensitivity_touchpad() {
        // Прямые быстрые свайпы на чувствительном тачпаде (L/A 1.010..1.018, TP 12..24 бит/с),
        // но с живой асимметрией скорости, дисперсией TP, паузой перед кликом и нормальным alignment.
        let buckets: Vec<InputBucket> = (0..12)
            .map(|i| {
                bucket(
                    1000 + (i as i64) * 10,
                    KinematicFeatures {
                        trajectory_count: 4,
                        mean_throughput_bps: 12.0 + (i % 5) as f64 * 3.0,
                        throughput_variance: 3.5 + (i % 3) as f64 * 0.8,
                        mean_velocity_asymmetry: 0.26 + (i % 4) as f64 * 0.04,
                        mean_straightness_ratio: 1.010 + (i % 5) as f64 * 0.002,
                        mean_pre_click_hover_ms: 45.0 + (i % 4) as f64 * 20.0,
                        approach_angle_alignment: 0.65 + (i % 3) as f64 * 0.05,
                    },
                )
            })
            .collect();

        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1120),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };

        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");

        assert_eq!(verdict.human_confidence, 1.0);
        assert!(verdict.flags.is_empty());
    }

    #[test]
    fn still_catches_ideal_straight_line_bot_even_with_faked_asymmetry() {
        // Бот с подделанной асимметрией, паузой и разбросом, но идеальной прямой L/A < 1.005
        let buckets: Vec<InputBucket> = (0..10)
            .map(|i| {
                bucket(
                    1000 + (i as i64) * 10,
                    KinematicFeatures {
                        trajectory_count: 4,
                        mean_throughput_bps: 4.5 + (i % 4) as f64 * 0.8,
                        throughput_variance: 1.2 + (i % 3) as f64 * 0.3,
                        mean_velocity_asymmetry: 0.30 + (i % 4) as f64 * 0.03,
                        mean_straightness_ratio: 1.000 + (i % 3) as f64 * 0.001,
                        mean_pre_click_hover_ms: 70.0 + (i % 3) as f64 * 15.0,
                        approach_angle_alignment: 0.72,
                    },
                )
            })
            .collect();

        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1100),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };

        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");

        assert!(
            verdict.human_confidence < 0.60,
            "expected drop on ideal straight line bot, got {}",
            verdict.human_confidence
        );
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "unnaturally_straight_trajectories")
        );
    }

    #[test]
    fn still_catches_teleport_bot_without_clicks() {
        let buckets: Vec<InputBucket> = (0..10)
            .map(|i| InputBucket {
                occurred_at: ts(1000 + (i as i64) * 10),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 25,
                kinematics: Some(KinematicFeatures {
                    trajectory_count: 4,
                    mean_throughput_bps: 42.0,
                    throughput_variance: 4.0,
                    mean_velocity_asymmetry: 0.31,
                    mean_straightness_ratio: 1.08,
                    mean_pre_click_hover_ms: 0.0,
                    approach_angle_alignment: 0.72,
                }),
            })
            .collect();

        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1100),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };

        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");

        assert!(
            verdict.human_confidence < 0.60,
            "expected drop on teleport bot, got {}",
            verdict.human_confidence
        );
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "superhuman_throughput")
        );
    }

    #[test]
    fn still_catches_macro_replay_bot_with_human_trajectories() {
        // Реплей записанной живой траектории: дуга/асимметрия/пауза человеческие,
        // но нулевая дисперсия TP и клик в тот же пиксель (alignment = 0.0).
        let buckets: Vec<InputBucket> = (0..10)
            .map(|i| {
                bucket(
                    1000 + (i as i64) * 10,
                    KinematicFeatures {
                        trajectory_count: 4,
                        mean_throughput_bps: 4.3,
                        throughput_variance: 0.005,
                        mean_velocity_asymmetry: 0.32,
                        mean_straightness_ratio: 1.08,
                        mean_pre_click_hover_ms: 75.0,
                        approach_angle_alignment: 0.0,
                    },
                )
            })
            .collect();

        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1100),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };

        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");

        assert!(
            verdict.human_confidence < 0.70,
            "expected drop on macro replay bot, got {}",
            verdict.human_confidence
        );
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "replay_zero_tp_variance")
        );
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "unaligned_click_scatter")
        );
    }

    #[test]
    fn isolated_single_flag_blip_does_not_collapse_long_human_session() {
        let make_buckets = |anomalous_count: usize| -> Vec<InputBucket> {
            (0..40)
                .map(|i| {
                    let features = if i >= 10 && i < 10 + anomalous_count {
                        KinematicFeatures {
                            trajectory_count: 4,
                            mean_throughput_bps: 4.5 + (i % 4) as f64 * 0.8,
                            throughput_variance: 1.2 + (i % 3) as f64 * 0.3,
                            mean_velocity_asymmetry: 0.31 + (i % 3) as f64 * 0.02,
                            mean_straightness_ratio: 1.002,
                            mean_pre_click_hover_ms: 80.0,
                            approach_angle_alignment: 0.72,
                        }
                    } else {
                        human_features(i)
                    };
                    bucket(1000 + (i as i64) * 10, features)
                })
                .collect()
        };

        // Короткий одиночный выброс (8/40 = 20%) не должен валить всю сессию до ~15%
        let short_seg = ActivitySegment {
            start: ts(1000),
            end: ts(1400),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets: make_buckets(8),
        };
        let short_verdict = FittsKinematicDetector::default()
            .evaluate(&[short_seg])
            .expect("short verdict");
        assert!(
            short_verdict.human_confidence >= 0.50,
            "expected short blip confidence >= 0.50, got {}",
            short_verdict.human_confidence
        );

        // Длительная однофакторная аномалия (20/40 = 50%) по-прежнему жёстко роняет скор
        let long_seg = ActivitySegment {
            start: ts(1000),
            end: ts(1400),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets: make_buckets(20),
        };
        let long_verdict = FittsKinematicDetector::default()
            .evaluate(&[long_seg])
            .expect("long verdict");
        assert!(
            long_verdict.human_confidence < 0.35,
            "expected sustained anomaly confidence < 0.35, got {}",
            long_verdict.human_confidence
        );
        assert!(long_verdict.human_confidence < short_verdict.human_confidence);
    }

    #[test]
    fn does_not_false_positive_on_high_sensitivity_mouse_with_in_place_clicks() {
        // Регрессия по реальному кейсу коллеги: высокая чувствительность мыши (TP ~12..20 бит/с),
        // живой профиль скорости и разброс кликов, но одно 8-бакетное окно с L/A=1.0196, TP=17.89
        // и кликами на месте (mean_pre_click_hover_ms = 0.0).
        let buckets: Vec<InputBucket> = (0..60)
            .map(|i| {
                let tp_offsets = [-3.0, 2.5, -1.5, 4.0, -2.0, 1.0, -3.5, 2.5];
                let features = if (25..33).contains(&i) {
                    KinematicFeatures {
                        trajectory_count: 4,
                        mean_throughput_bps: 17.89 + tp_offsets[i - 25],
                        throughput_variance: 2.4 + (i % 3) as f64 * 0.4,
                        mean_velocity_asymmetry: 0.30 + (i % 4) as f64 * 0.03,
                        mean_straightness_ratio: 1.0196,
                        mean_pre_click_hover_ms: 0.0,
                        approach_angle_alignment: 0.70 + (i % 3) as f64 * 0.03,
                    }
                } else {
                    KinematicFeatures {
                        trajectory_count: 4,
                        mean_throughput_bps: 12.0 + (i % 5) as f64 * 2.0,
                        throughput_variance: 2.8 + (i % 3) as f64 * 0.6,
                        mean_velocity_asymmetry: 0.25 + (i % 4) as f64 * 0.04,
                        mean_straightness_ratio: 1.04 + (i % 4) as f64 * 0.02,
                        mean_pre_click_hover_ms: 55.0 + (i % 4) as f64 * 20.0,
                        approach_angle_alignment: 0.65 + (i % 4) as f64 * 0.05,
                    }
                };
                bucket(1000 + (i as i64) * 10, features)
            })
            .collect();

        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1600),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };

        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");

        assert_eq!(verdict.human_confidence, 1.0);
        assert!(verdict.flags.is_empty());
    }

    #[test]
    fn brief_two_flag_blip_scales_smoothly_while_real_takeover_collapses() {
        let eval_with_bot_count = |bot_count: usize| -> DetectorVerdict {
            let buckets: Vec<InputBucket> = (0..200)
                .map(|i| {
                    let features = if i >= 50 && i < 50 + bot_count {
                        // 2 независимых флага: replay_zero_tp_variance + unaligned_click_scatter
                        KinematicFeatures {
                            trajectory_count: 4,
                            mean_throughput_bps: 4.3,
                            throughput_variance: 0.005,
                            mean_velocity_asymmetry: 0.32,
                            mean_straightness_ratio: 1.08,
                            mean_pre_click_hover_ms: 75.0,
                            approach_angle_alignment: 0.0,
                        }
                    } else {
                        human_features(i)
                    };
                    bucket(1000 + (i as i64) * 10, features)
                })
                .collect();

            let seg = ActivitySegment {
                start: ts(1000),
                end: ts(3000),
                is_idle: false,
                context: None,
                category: ActivityCategory::DeepWork { project: None },
                buckets,
            };

            FittsKinematicDetector::default()
                .evaluate(&[seg])
                .expect("verdict must be produced")
        };

        // Короткий эпизод (8 бакетов в смене из 200; из-за скользящего окна заражено ~7.5%):
        // флаги есть, но итоговая оценка не обваливается сразу до 15%
        let blip = eval_with_bot_count(8);
        assert!(!blip.flags.is_empty());
        assert!(
            blip.human_confidence > 0.35,
            "expected brief blip confidence > 0.35, got {}",
            blip.human_confidence
        );

        // Реальная подмена (35 бакетов): уверенность заметно ниже короткого эпизода (< 0.45)
        let takeover = eval_with_bot_count(35);
        assert!(
            takeover.human_confidence < 0.45,
            "expected 35-bucket takeover confidence < 0.45, got {}",
            takeover.human_confidence
        );
        assert!(takeover.human_confidence < blip.human_confidence);

        // Половина смены (100/200 = 50%): сохраняет масштабную инвариантность относительно 35 бакетов
        let half = eval_with_bot_count(100);
        assert!(
            half.human_confidence < 0.45,
            "expected sustained takeover confidence < 0.45, got {}",
            half.human_confidence
        );
        assert!((half.human_confidence - takeover.human_confidence).abs() < 1e-12);
    }

    #[test]
    fn does_not_flag_borderline_human_asymmetry_047_std_049() {
        // Real human sample observed around t_peak/MT=0.47, std=0.049
        let asymmetries = [0.42, 0.52, 0.41, 0.53, 0.42, 0.52, 0.42, 0.52, 0.41, 0.53];
        let buckets: Vec<InputBucket> = asymmetries
            .iter()
            .enumerate()
            .map(|(i, &asym)| {
                bucket(
                    1000 + (i as i64) * 10,
                    KinematicFeatures {
                        trajectory_count: 4,
                        mean_throughput_bps: 4.5 + (i % 4) as f64 * 0.6,
                        throughput_variance: 1.1,
                        mean_velocity_asymmetry: asym,
                        mean_straightness_ratio: 1.08,
                        mean_pre_click_hover_ms: 65.0,
                        approach_angle_alignment: 0.72,
                    },
                )
            })
            .collect();

        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1100),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };

        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");

        assert_eq!(verdict.human_confidence, 1.0);
        assert!(verdict.flags.is_empty());
    }

    #[test]
    fn flags_busymonkey_lognormal_bezier_wandering_even_with_capslock() {
        // Simulates BusyMonkey SmoothWander (LogNormal + Bezier + CapsLock, zero clicks)
        let tps = [2.1, 2.7, 3.1, 2.4, 3.3, 2.6, 2.9, 2.2, 3.4, 2.8];
        let buckets: Vec<InputBucket> = tps
            .iter()
            .enumerate()
            .map(|(i, &tp)| InputBucket {
                occurred_at: ts(1000 + (i as i64) * 10),
                duration: Duration::from_secs(10),
                keypress_count: 2, // CapsLock presses
                mouse_click_count: 0,
                mouse_move_count: 65,
                kinematics: Some(KinematicFeatures {
                    trajectory_count: 3,
                    mean_throughput_bps: tp,
                    throughput_variance: 0.25,
                    mean_velocity_asymmetry: 0.26 + if i % 2 == 0 { -0.01 } else { 0.01 },
                    mean_straightness_ratio: 1.04 + if i % 2 == 0 { -0.015 } else { 0.015 },
                    mean_pre_click_hover_ms: 0.0,
                    approach_angle_alignment: 0.78,
                }),
            })
            .collect();

        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1100),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };

        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");

        assert!(
            verdict.human_confidence < 0.65,
            "expected drop on parametric wandering, got {}",
            verdict.human_confidence
        );
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "parametric_zero_click_wandering")
        );
    }

    #[test]
    fn does_not_flag_slow_touchpad_with_low_abs_var_but_normal_cv_tp() {
        // Медленный тачпад: mean_TP ~ 1.8 бит/с, cross_var_TP < 0.03,
        // но относительный разброс CV_TP >= 0.06 -> не должен срабатывать replay_zero_tp_variance.
        let tps = [1.65, 1.95, 1.70, 1.92, 1.62, 1.98, 1.68, 1.94, 1.66, 1.96];
        let buckets: Vec<InputBucket> = tps
            .iter()
            .enumerate()
            .map(|(i, &tp)| {
                bucket(
                    1000 + (i as i64) * 10,
                    KinematicFeatures {
                        trajectory_count: 3,
                        mean_throughput_bps: tp,
                        throughput_variance: 0.12,
                        mean_velocity_asymmetry: 0.31 + (i % 3) as f64 * 0.02,
                        mean_straightness_ratio: 1.08,
                        mean_pre_click_hover_ms: 75.0,
                        approach_angle_alignment: 0.72,
                    },
                )
            })
            .collect();

        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1100),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };

        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");

        assert!(
            !verdict
                .flags
                .iter()
                .any(|f| f.code == "replay_zero_tp_variance")
        );
        assert_eq!(verdict.human_confidence, 1.0);
    }

    #[test]
    fn does_not_bridge_kinematic_windows_across_long_gaps() {
        // Case A: 4 bot buckets before + 4 bot buckets after a 60-minute gap (80s total telemetry).
        // Must NOT merge into a single 61-minute suspicious interval.
        let mut short_split = Vec::new();
        for i in 0..4 {
            short_split.push(bucket(10 + i * 10, bot_features()));
        }
        for i in 0..4 {
            short_split.push(bucket(3_610 + i * 10, bot_features()));
        }
        let seg_a = ActivitySegment {
            start: ts(0),
            end: ts(3_650),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets: short_split,
        };
        assert!(
            FittsKinematicDetector::default()
                .evaluate(&[seg_a])
                .is_none()
        );

        // Case B: 5 bot buckets before + 60-minute gap + 5 bot buckets after.
        // Produces two separate localized intervals, each <= 50s.
        let mut long_split = Vec::new();
        for i in 0..5 {
            long_split.push(bucket(10 + i * 10, bot_features()));
        }
        for i in 0..5 {
            long_split.push(bucket(3_610 + i * 10, bot_features()));
        }
        let seg_b = ActivitySegment {
            start: ts(0),
            end: ts(3_660),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets: long_split,
        };
        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg_b])
            .expect("verdict for two 5-bucket runs");
        assert!(!verdict.flags.is_empty());
        for flag in &verdict.flags {
            let dur_s = (flag.end - flag.start).as_seconds_f64();
            assert!(
                dur_s <= 50.0,
                "flag {} bridged gap: duration={dur_s}s ({:?}..{:?})",
                flag.code,
                flag.start,
                flag.end
            );
        }
    }

    #[test]
    fn does_not_bridge_kinematic_windows_across_idle_and_respects_bucket_bounds() {
        // 4 bot buckets before a short 10s Idle + 4 bot buckets after Idle -> must return None.
        let before: Vec<InputBucket> = (0..4)
            .map(|i| bucket(10 + i * 10, bot_features()))
            .collect();
        let after: Vec<InputBucket> = (0..4)
            .map(|i| bucket(60 + i * 10, bot_features()))
            .collect();
        let idle_split = vec![
            ActivitySegment {
                start: ts(0),
                end: ts(40),
                is_idle: false,
                context: None,
                category: ActivityCategory::DeepWork { project: None },
                buckets: before,
            },
            ActivitySegment {
                start: ts(40),
                end: ts(50),
                is_idle: true,
                context: None,
                category: ActivityCategory::Uncategorized,
                buckets: Vec::new(),
            },
            ActivitySegment {
                start: ts(50),
                end: ts(90),
                is_idle: false,
                context: None,
                category: ActivityCategory::DeepWork { project: None },
                buckets: after,
            },
        ];
        assert!(
            FittsKinematicDetector::default()
                .evaluate(&idle_split)
                .is_none()
        );

        // 8-bucket bot run with occurred_at = 1010..=1080 (dur=10s) -> exact [1000, 1080).
        let run: Vec<InputBucket> = (0..8)
            .map(|i| bucket(1010 + i * 10, bot_features()))
            .collect();
        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1080),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets: run,
        };
        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");
        assert!(!verdict.flags.is_empty());
        for flag in &verdict.flags {
            assert_eq!(flag.start, ts(1000), "unexpected start for {}", flag.code);
            assert_eq!(flag.end, ts(1080), "unexpected end for {}", flag.code);
        }
    }

    #[test]
    fn does_not_flag_narrow_human_tp_band_when_within_bucket_variance_is_healthy() {
        // Репро kincontrol: узкий межбакетный диапазон mean_TP (3.6..4.6 бит/с),
        // но живой внутрибакетный разброс (throughput_variance = 0.65..0.85).
        let buckets: Vec<InputBucket> = (0..30)
            .map(|i| {
                bucket(
                    1010 + (i as i64) * 10,
                    KinematicFeatures {
                        trajectory_count: 4,
                        mean_throughput_bps: 3.6 + ((i * 37) % 100) as f64 / 100.0,
                        throughput_variance: 0.65 + ((i * 13) % 20) as f64 / 100.0,
                        mean_velocity_asymmetry: 0.31 + (i % 6) as f64 / 100.0,
                        mean_straightness_ratio: 1.09,
                        mean_pre_click_hover_ms: 85.0,
                        approach_angle_alignment: 0.74,
                    },
                )
            })
            .collect();
        let seg = ActivitySegment {
            start: ts(1000),
            end: ts(1300),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };
        let verdict = FittsKinematicDetector::default()
            .evaluate(&[seg])
            .expect("verdict must be produced");
        assert!(
            !verdict
                .flags
                .iter()
                .any(|f| f.code == "replay_zero_tp_variance")
        );
        assert_eq!(verdict.human_confidence, 1.0);
    }
}
