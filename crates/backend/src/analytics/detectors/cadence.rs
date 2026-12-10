use crate::analytics::{
    model::{ActivitySegment, AnomalyFlag, DetectorVerdict, InputBucket},
    ports::AuthenticityDetector,
};

/// Детектор аномалий временного ритма (каденса) по 10-секундным бакетам ввода.
/// Работает на текущих данных (keypress_count, mouse_click_count, mouse_move_count).
#[derive(Clone, Debug)]
pub struct BucketCadenceDetector {
    /// Минимальное число изолированных пульсов для вывода о периодическом джиггере.
    pub min_jiggler_pulses: usize,
    /// Порог коэффициента вариации (sigma / mean) пауз для джиггера.
    pub max_jiggler_cv: f64,
    /// Минимальная длина непрерывной серии бакетов (12 бакетов ≈ 2 минуты) для проверки равномерности.
    pub min_uniform_run_buckets: usize,
    /// Порог коэффициента вариации интенсивности движений (ниже — подозрение на smooth_wander).
    pub max_uniform_cv: f64,
}

impl Default for BucketCadenceDetector {
    fn default() -> Self {
        Self {
            min_jiggler_pulses: 5,
            max_jiggler_cv: 0.15,
            min_uniform_run_buckets: 12,
            max_uniform_cv: 0.25,
        }
    }
}

impl AuthenticityDetector for BucketCadenceDetector {
    fn name(&self) -> &'static str {
        "bucket_cadence_detector"
    }

    fn evaluate(&self, timeline: &[ActivitySegment]) -> Option<DetectorVerdict> {
        let mut active_buckets: Vec<&InputBucket> = Vec::new();
        let mut total_active_ms: u64 = 0;

        for seg in timeline {
            if !seg.is_idle {
                total_active_ms = total_active_ms
                    .saturating_add(u64::try_from(seg.duration().as_millis()).unwrap_or(0));
                active_buckets.extend(seg.buckets.iter());
            }
        }

        // Если активных бакетов слишком мало (меньше минуты активности), статистику строить рано
        if active_buckets.len() < 6 || total_active_ms == 0 {
            return None;
        }

        let mut flags = Vec::new();

        if let Some(flag) = self.detect_periodic_jiggler(&active_buckets) {
            flags.push(flag);
        }

        flags.extend(self.detect_uniform_synthetic_motion(&active_buckets));

        // Вычисляем итоговую уверенность: штрафуем пропорционально доле аномального времени
        let anomaly_ms: u64 = flags
            .iter()
            .map(|f| u64::try_from((f.end - f.start).whole_milliseconds()).unwrap_or(0))
            .sum();

        let anomalous_bucket_count = active_buckets
            .iter()
            .filter(|b| {
                flags
                    .iter()
                    .any(|f| b.occurred_at >= f.start && b.occurred_at <= f.end)
            })
            .count();

        let anomaly_ratio =
            (anomalous_bucket_count as f64 / active_buckets.len() as f64).clamp(0.0, 1.0);
        let confidence = if flags.is_empty() {
            1.0
        } else {
            (1.0 - 0.35 - 0.65 * anomaly_ratio).clamp(0.0, 1.0)
        };
        Some(DetectorVerdict {
            detector: self.name().to_owned(),
            human_confidence: confidence,
            flags,
        })
    }
}

impl BucketCadenceDetector {
    /// Проверка 1: Поиск регулярных импульсов мыши без кликов и клавиатуры (USB-джиггер / таймер).
    fn detect_periodic_jiggler(&self, buckets: &[&InputBucket]) -> Option<AnomalyFlag> {
        // Оставляем только бакеты, где была исключительно активность мыши (без кликов и клавиш)
        let mouse_only: Vec<&InputBucket> = buckets
            .iter()
            .copied()
            .filter(|b| b.mouse_move_count > 0 && b.keypress_count == 0 && b.mouse_click_count == 0)
            .collect();

        if mouse_only.len() < self.min_jiggler_pulses {
            return None;
        }

        // Считаем интервалы между такими импульсами в секундах (от 20с до 10 мин — типичный шаг anti-idle)
        let mut intervals_sec = Vec::new();
        for pair in mouse_only.windows(2) {
            let dt = (pair[1].occurred_at - pair[0].occurred_at).as_seconds_f64();
            if (20.0..=600.0).contains(&dt) {
                intervals_sec.push(dt);
            }
        }

        if intervals_sec.len() + 1 < self.min_jiggler_pulses {
            return None;
        }

        let (mean, std_dev) = mean_and_std(&intervals_sec);
        if mean <= 0.0 {
            return None;
        }

        let cv = std_dev / mean;
        if cv <= self.max_jiggler_cv {
            let first = mouse_only.first().unwrap().occurred_at;
            let last = mouse_only.last().unwrap().occurred_at;
            return Some(AnomalyFlag {
                start: first,
                end: last,
                code: "periodic_mouse_jiggler".to_owned(),
                description: format!(
                    "Обнаружены периодические движения мыши без кликов и ввода с интервалом ~{mean:.1}с (CV={cv:.3})"
                ),
            });
        }

        None
    }

    /// Проверка 2: Поиск длительных отрезков неестественно равномерного движения курсора (smooth_wander).
    fn detect_uniform_synthetic_motion(&self, buckets: &[&InputBucket]) -> Vec<AnomalyFlag> {
        let mut flags = Vec::new();
        let mut run: Vec<&InputBucket> = Vec::new();

        for &bucket in buckets {
            let is_pure_motion = bucket.mouse_move_count >= 5
                && bucket.keypress_count == 0
                && bucket.mouse_click_count == 0;

            if is_pure_motion {
                run.push(bucket);
            } else {
                if let Some(flag) = self.evaluate_motion_run(&run) {
                    flags.push(flag);
                }
                run.clear();
            }
        }

        if let Some(flag) = self.evaluate_motion_run(&run) {
            flags.push(flag);
        }

        flags
    }

    fn evaluate_motion_run(&self, run: &[&InputBucket]) -> Option<AnomalyFlag> {
        if run.len() < self.min_uniform_run_buckets {
            return None;
        }

        let counts: Vec<f64> = run.iter().map(|b| b.mouse_move_count as f64).collect();
        let (mean, std_dev) = mean_and_std(&counts);
        if mean <= 0.0 {
            return None;
        }

        let cv = std_dev / mean;
        if cv <= self.max_uniform_cv {
            let start = run.first().unwrap().occurred_at;
            let end = run.last().unwrap().occurred_at + run.last().unwrap().duration;
            return Some(AnomalyFlag {
                start,
                end,
                code: "uniform_synthetic_motion".to_owned(),
                description: format!(
                    "Неестественно равномерная плотность движений мыши (~{mean:.1} событий/10с, CV={cv:.3}) без клавиатуры и кликов"
                ),
            });
        }

        None
    }
}

fn mean_and_std(values: &[f64]) -> (f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0);
    }
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let variance = values
        .iter()
        .map(|v| {
            let diff = v - mean;
            diff * diff
        })
        .sum::<f64>()
        / n;
    (mean, variance.sqrt())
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

    fn make_segment(buckets: Vec<InputBucket>) -> ActivitySegment {
        let start = buckets.first().unwrap().occurred_at;
        let end = buckets.last().unwrap().occurred_at + Duration::from_secs(10);
        ActivitySegment {
            start,
            end,
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        }
    }

    #[test]
    fn flags_periodic_jiggler_every_60_seconds() {
        // Имитация скрипта: каждые 60 секунд 3 движения мыши, ни одного клика и нажатия клавиши
        let buckets: Vec<InputBucket> = (0..6)
            .map(|i| InputBucket {
                occurred_at: ts(1000 + i * 60),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 3,
                kinematics: None,
            })
            .collect();

        let verdict = BucketCadenceDetector::default()
            .evaluate(&[make_segment(buckets)])
            .expect("verdict must be produced");

        assert!(verdict.human_confidence < 0.7);
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "periodic_mouse_jiggler")
        );
    }

    #[test]
    fn flags_smooth_wander_bot_with_constant_rate() {
        // Имитация busymonkey smooth_wander: 15 бакетов подряд по ~40 движений каждые 10с
        let buckets: Vec<InputBucket> = (0..15)
            .map(|i| InputBucket {
                occurred_at: ts(1000 + i * 10),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: if i % 2 == 0 { 40 } else { 42 },
                kinematics: None,
            })
            .collect();

        let verdict = BucketCadenceDetector::default()
            .evaluate(&[make_segment(buckets)])
            .expect("verdict must be produced");

        assert!(verdict.human_confidence < 0.4);
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "uniform_synthetic_motion")
        );
    }

    #[test]
    fn passes_natural_human_developer_workflow() {
        // Живой разработчик: всплески печати, клики, неровные движения мыши
        let pattern = [
            (35, 1, 28),
            (48, 0, 2),
            (52, 0, 0),
            (10, 2, 65),
            (0, 1, 14),
            (41, 0, 4),
            (29, 1, 31),
        ];

        let buckets: Vec<InputBucket> = pattern
            .iter()
            .enumerate()
            .map(|(i, &(keys, clicks, moves))| InputBucket {
                occurred_at: ts(1000 + (i as i64) * 10),
                duration: Duration::from_secs(10),
                keypress_count: keys,
                mouse_click_count: clicks,
                mouse_move_count: moves,
                kinematics: None,
            })
            .collect();

        let verdict = BucketCadenceDetector::default()
            .evaluate(&[make_segment(buckets)])
            .expect("verdict must be produced");

        assert_eq!(verdict.human_confidence, 1.0);
        assert!(verdict.flags.is_empty());
    }
}
