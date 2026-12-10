use std::collections::HashSet;

use time::OffsetDateTime;

use crate::analytics::{
    model::{ActivitySegment, AnomalyFlag, DetectorVerdict, InputBucket, KinematicFeatures},
    ports::AuthenticityDetector,
};

/// Детектор биометрии и физики движений курсора (MacKenzie, Grossman & Balakrishnan, Yu et al.).
/// Анализирует поток в скользящем окне бакетов, чтобы отлавливать подмену человека ботом
/// даже на части рабочей смены.
#[derive(Clone, Debug)]
pub struct FittsKinematicDetector {
    /// Размер скользящего окна в бакетах (8 бакетов ≈ 80–120 секунд активной работы).
    pub window_size: usize,
}

impl Default for FittsKinematicDetector {
    fn default() -> Self {
        Self { window_size: 8 }
    }
}

impl AuthenticityDetector for FittsKinematicDetector {
    fn name(&self) -> &'static str {
        "fitts_kinematic_detector"
    }

    fn evaluate(&self, timeline: &[ActivitySegment]) -> Option<DetectorVerdict> {
        let samples: Vec<(&InputBucket, &KinematicFeatures)> = timeline
            .iter()
            .filter(|seg| !seg.is_idle)
            .flat_map(|seg| seg.buckets.iter())
            .filter_map(|b| b.kinematics.as_ref().map(|k| (b, k)))
            .collect();

        if samples.len() < 5 {
            return None;
        }

        let win_len = self.window_size.min(samples.len()).max(5);
        let mut raw_flags: Vec<AnomalyFlag> = Vec::new();
        let mut infected_indices: HashSet<usize> = HashSet::new();

        for start_idx in 0..=samples.len().saturating_sub(win_len) {
            let window = &samples[start_idx..start_idx + win_len];
            let win_start = window.first().unwrap().0.occurred_at;
            let win_end =
                window.last().unwrap().0.occurred_at + window.last().unwrap().0.duration;
            let n = window.len() as f64;

            let mean_asymmetry = window
                .iter()
                .map(|(_, k)| k.mean_velocity_asymmetry)
                .sum::<f64>()
                / n;

            let mean_tp_var = window
                .iter()
                .map(|(_, k)| k.throughput_variance)
                .sum::<f64>()
                / n;

            let mean_alignment = window
                .iter()
                .map(|(_, k)| k.approach_angle_alignment)
                .sum::<f64>()
                / n;

            let mut window_anomalous = false;

            // 1. Симметричный профиль скорости (MacKenzie / Yu): кривые Безье дают t_peak/MT ≈ 0.50
            if (0.46..=0.54).contains(&mean_asymmetry) {
                window_anomalous = true;
                raw_flags.push(AnomalyFlag {
                    start: win_start,
                    end: win_end,
                    code: "symmetric_velocity_profile".to_owned(),
                    description: format!(
                        "Симметричный профиль скорости траекторий (t_peak/MT={mean_asymmetry:.2}): отсутствует фаза зрительной доводки по закону Фиттса"
                    ),
                });
            }

            // 2. Нулевая дисперсия пропускной способности (Yu / MacKenzie): признак зацикленного реплея
            if mean_tp_var < 0.02 {
                window_anomalous = true;
                raw_flags.push(AnomalyFlag {
                    start: win_start,
                    end: win_end,
                    code: "replay_zero_tp_variance".to_owned(),
                    description: format!(
                        "Нулевая вариативность пропускной способности (var_TP={mean_tp_var:.4}): признак зацикленного реплея"
                    ),
                });
            }

            // 3. Несогласованный разброс кликов (Grossman & Balakrishnan)
            if mean_alignment < 0.25 {
                window_anomalous = true;
                raw_flags.push(AnomalyFlag {
                    start: win_start,
                    end: win_end,
                    code: "unaligned_click_scatter".to_owned(),
                    description: format!(
                        "Разброс кликов не коррелирует с вектором подхода курсора (alignment={mean_alignment:.2})"
                    ),
                });
            }

            if window_anomalous {
                for idx in start_idx..start_idx + win_len {
                    infected_indices.insert(idx);
                }
            }
        }

        let flags = merge_overlapping_flags(raw_flags);

        let confidence = if flags.is_empty() {
            1.0
        } else {
            let distinct_codes: HashSet<&str> = flags.iter().map(|f| f.code.as_str()).collect();
            let infected_ratio =
                (infected_indices.len() as f64 / samples.len() as f64).clamp(0.0, 1.0);

            // Базовый штраф за доказанную синтетику + штраф за число нарушенных законов + доля смены
            let severity_penalty =
                0.35 + 0.15 * (distinct_codes.len() as f64) + 0.45 * infected_ratio;
            (1.0 - severity_penalty).clamp(0.0, 1.0)
        };

        Some(DetectorVerdict {
            detector: self.name().to_owned(),
            human_confidence: confidence,
            flags,
        })
    }
}

/// Объединяет перекрывающиеся или смежные окна с одинаковым кодом аномалии в единый интервал.
fn merge_overlapping_flags(mut flags: Vec<AnomalyFlag>) -> Vec<AnomalyFlag> {
    if flags.is_empty() {
        return flags;
    }

    flags.sort_by(|a, b| a.code.cmp(&b.code).then_with(|| a.start.cmp(&b.start)));

    let mut merged: Vec<AnomalyFlag> = Vec::with_capacity(flags.len());
    for flag in flags {
        if let Some(last) = merged.last_mut()
            && last.code == flag.code
            && flag.start <= last.end
        {
            if flag.end > last.end {
                last.end = flag.end;
            }
            // Оставляем описание последнего (наиболее свежих) значений метрик
            last.description = flag.description;
            continue;
        }
        merged.push(flag);
    }

    // Сортируем итоговые флаги хронологически для отображения в UI
    merged.sort_by_key(|f| (f.start, f.code.clone()));
    merged
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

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
}