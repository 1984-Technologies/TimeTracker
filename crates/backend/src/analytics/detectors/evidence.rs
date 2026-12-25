use std::collections::{BTreeMap, BTreeSet};

use time::{Duration, OffsetDateTime};

use crate::analytics::model::{AnomalyFlag, DetectorVerdict};

/// Независимые поведенческие семейства признаков для дедупликации коррелирующих сигналов.
///
/// Внутри одного семейства берётся максимум Evidence; между различными семействами
/// применяется выбранная стратегия агрегации [`AggregationStrategy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SignalFamily {
    Rhythm,
    MouseOnly,
    Trajectory,
    ClickTargeting,
    Navigation,
    Replay,
}

impl SignalFamily {
    const COUNT: usize = 6;

    const fn index(self) -> usize {
        match self {
            Self::Rhythm => 0,
            Self::MouseOnly => 1,
            Self::Trajectory => 2,
            Self::ClickTargeting => 3,
            Self::Navigation => 4,
            Self::Replay => 5,
        }
    }

    /// Определяет семейство по коду аномалии.
    ///
    /// `sustained_mouse_only_no_keyboard` и `static_browser_tab_synthetic_motion`
    /// намеренно сведены в одно семейство [`SignalFamily::MouseOnly`], чтобы
    /// исключить двойной учёт одного и того же поведения.
    pub fn from_flag_code(code: &str) -> Self {
        match code {
            "periodic_mouse_jiggler" | "uniform_synthetic_motion" => Self::Rhythm,
            "sustained_mouse_only_no_keyboard" | "static_browser_tab_synthetic_motion" => {
                Self::MouseOnly
            }
            "symmetric_velocity_profile"
            | "replay_zero_tp_variance"
            | "unnaturally_straight_trajectories"
            | "superhuman_throughput"
            | "parametric_zero_click_wandering" => Self::Trajectory,
            "robotic_pre_click_hover" | "unaligned_click_scatter" => Self::ClickTargeting,
            "periodic_tab_switching" => Self::Navigation,
            "cyclic_replay_pattern" => Self::Replay,
            _ => Self::Rhythm,
        }
    }
}

/// Стратегия объединения Evidence от различных семейств на одном элементарном интервале.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AggregationStrategy {
    /// Строгий максимум по семействам (без взаимного усиления).
    Max,
    /// Классический Noisy-OR: `1 - prod(1 - E_g)`.
    NoisyOr,
    /// Взвешенный Noisy-OR: доминирующее семейство входит целиком, вторичные — с весом `secondary_weight`.
    WeightedNoisyOr { secondary_weight: f64 },
}

/// Конфигурация Evidence-модели уверенности.
///
/// Все численные параметры являются **предварительными некалиброванными эвристиками**,
/// вынесенными в единую структуру для последующей экспериментальной калибровки и benchmark.
/// Параметр `noise_floor` создаёт жёсткий порог отсечения: интервалы с `evidence < noise_floor`
/// полностью исключаются из расчёта (`H = 1.0`).
#[derive(Clone, Debug, PartialEq)]
pub struct ConfidenceConfig {
    /// Предварительная стратегия агрегации (`secondary_weight = 0.4` требует benchmark-калибровки).
    pub strategy: AggregationStrategy,
    /// Предварительный порог отсечения шума (создаёт ступеньку: ниже — полностью игнорируется).
    pub noise_floor: f64,
    // Cadence caps
    pub cap_periodic_jiggler: f64,
    pub cap_uniform_motion: f64,
    pub cap_sustained_mouse_only: f64,
    pub cap_cyclic_replay: f64,
    // Kinematics caps
    pub cap_symmetric_velocity: f64,
    pub cap_low_tp_variance: f64,
    pub cap_straight_trajectories: f64,
    pub cap_robotic_hover: f64,
    pub cap_unaligned_clicks: f64,
    pub cap_superhuman_tp: f64,
    pub cap_parametric_wandering: f64,
    // Browser caps
    pub cap_periodic_tab_switching: f64,
    pub cap_static_tab_motion: f64,
}

impl Default for ConfidenceConfig {
    fn default() -> Self {
        Self {
            // Предварительные некалиброванные гипотезы до полевой калибровки на реальном датасете.
            // Уровни вклада одиночных свидетельств:
            //   слабое: <= 0.30 (чистая мышь без независимых подтверждений)
            //   среднее: 0.50–0.60 (изолированные кинематические признаки)
            //   сильное: <= 0.85 (устойчивая периодичность / равномерность / блуждание)
            //   очень сильное: <= 0.97 (повторение сложной последовательности / идеальная прямая / телепорт)
            strategy: AggregationStrategy::WeightedNoisyOr {
                secondary_weight: 0.4,
            },
            noise_floor: 0.18,
            // Strong (<= 0.85) / Very strong (<= 0.97) / Weak (<= 0.30)
            cap_periodic_jiggler: 0.85,
            cap_uniform_motion: 0.85,
            cap_sustained_mouse_only: 0.30,
            cap_cyclic_replay: 0.97,
            // Medium (0.50–0.60) / Very strong (<= 0.97) / Strong (<= 0.85)
            cap_symmetric_velocity: 0.50,
            cap_low_tp_variance: 0.50,
            cap_straight_trajectories: 0.97,
            cap_robotic_hover: 0.60,
            cap_unaligned_clicks: 0.55,
            cap_superhuman_tp: 0.97,
            cap_parametric_wandering: 0.85,
            // Strong (<= 0.85) / Weak (<= 0.30)
            cap_periodic_tab_switching: 0.85,
            cap_static_tab_motion: 0.30,
        }
    }
}

/// Внутреннее представление одного подозрительного эпизода с полуоткрытым интервалом `[start, end)`.
#[derive(Clone, Debug, PartialEq)]
pub struct EvidenceInterval {
    pub start: OffsetDateTime,
    pub end: OffsetDateTime,
    pub family: SignalFamily,
    pub evidence: f64,
    pub flag: AnomalyFlag,
}

/// Результат sweep-line агрегации на элементарном полуоткрытом интервале `[start, end)`.
#[derive(Clone, Debug, PartialEq)]
pub struct ElementaryEvidence {
    pub start: OffsetDateTime,
    pub end: OffsetDateTime,
    pub evidence: f64,
    pub flag_codes: Vec<String>,
}

/// Линейная возрастающая рампа `[low, high] -> [0, 1]`.
pub fn linear_ramp(value: f64, low: f64, high: f64) -> f64 {
    if !value.is_finite() || !low.is_finite() || !high.is_finite() {
        return 0.0;
    }
    if high <= low {
        return if value >= high { 1.0 } else { 0.0 };
    }
    ((value - low) / (high - low)).clamp(0.0, 1.0)
}

/// Линейная убывающая рампа `[low_one, high_zero] -> [1, 0]`.
pub fn linear_ramp_down(value: f64, high_zero: f64, low_one: f64) -> f64 {
    if !value.is_finite() || !high_zero.is_finite() || !low_one.is_finite() {
        return 0.0;
    }
    if high_zero <= low_one {
        return if value <= low_one { 1.0 } else { 0.0 };
    }
    ((high_zero - value) / (high_zero - low_one)).clamp(0.0, 1.0)
}

/// Объединяет Evidence от различных семейств на одном моменте времени.
///
/// Гарантирует:
/// - санитизацию `NaN`/`Inf` и ограничение `[0, 1]`;
/// - независимость от порядка аргументов;
/// - `Max == WeightedNoisyOr(0.0) <= WeightedNoisyOr(w) <= WeightedNoisyOr(1.0) == NoisyOr`.
pub fn combine_family_evidences(evidences: &[f64], strategy: AggregationStrategy) -> f64 {
    let mut clean: Vec<f64> = evidences
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, 1.0))
        .filter(|&v| v > 0.0)
        .collect();

    if clean.is_empty() {
        return 0.0;
    }

    clean.sort_by(|a, b| b.total_cmp(a));

    match strategy {
        AggregationStrategy::Max => clean[0],
        AggregationStrategy::NoisyOr => {
            let survival = clean.iter().fold(1.0_f64, |acc, &e| acc * (1.0 - e));
            (1.0 - survival).clamp(0.0, 1.0)
        }
        AggregationStrategy::WeightedNoisyOr { secondary_weight } => {
            let w = if secondary_weight.is_finite() {
                secondary_weight.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let primary = clean[0];
            let survival = clean[1..]
                .iter()
                .fold(1.0 - primary, |acc, &e| acc * (1.0 - w * e));
            (1.0 - survival).clamp(0.0, 1.0)
        }
    }
}

/// Выполняет точную sweep-line агрегацию на полуоткрытых интервалах `[start, end)`.
///
/// На каждой уникальной границе `t_k` сначала удаляются все интервалы с `end == t_k`,
/// затем добавляются все интервалы с `start == t_k`, что обеспечивает строгую изоляцию
/// смежных интервалов и точное восстановление вложенных сигналов.
///
/// Примечание: масштабная инвариантность гарантируется на фиксированном наборе `EvidenceInterval`;
/// независимость генерации самих интервалов от границ `From`/`To` относится к этапу P1.
pub fn evaluate_elementary_evidence(
    intervals: &[EvidenceInterval],
    config: &ConfidenceConfig,
) -> Vec<ElementaryEvidence> {
    let noise_floor = if config.noise_floor.is_finite() {
        config.noise_floor.clamp(0.0, 1.0)
    } else {
        0.0
    };

    struct CleanInterval<'a> {
        family: SignalFamily,
        evidence: f64,
        code: &'a str,
    }

    let mut clean: Vec<CleanInterval<'_>> = Vec::with_capacity(intervals.len());
    let mut starts: BTreeMap<OffsetDateTime, Vec<usize>> = BTreeMap::new();
    let mut ends: BTreeMap<OffsetDateTime, Vec<usize>> = BTreeMap::new();
    let mut boundaries: Vec<OffsetDateTime> = Vec::with_capacity(intervals.len() * 2);

    for iv in intervals {
        if !iv.evidence.is_finite() || iv.end <= iv.start {
            continue;
        }
        let clamped = iv.evidence.clamp(0.0, 1.0);
        if clamped <= 0.0 || clamped < noise_floor {
            continue;
        }
        let idx = clean.len();
        clean.push(CleanInterval {
            family: iv.family,
            evidence: clamped,
            code: iv.flag.code.as_str(),
        });
        starts.entry(iv.start).or_default().push(idx);
        ends.entry(iv.end).or_default().push(idx);
        boundaries.push(iv.start);
        boundaries.push(iv.end);
    }

    if clean.is_empty() {
        return Vec::new();
    }

    boundaries.sort_unstable();
    boundaries.dedup();

    let mut active: BTreeSet<usize> = BTreeSet::new();
    let mut out: Vec<ElementaryEvidence> = Vec::new();

    for pair in boundaries.windows(2) {
        let t_start = pair[0];
        let t_end = pair[1];

        // Сначала закрываем завершённые интервалы, затем открываем новые (полуоткрытые [start, end)).
        if let Some(closing) = ends.get(&t_start) {
            for idx in closing {
                active.remove(idx);
            }
        }
        if let Some(opening) = starts.get(&t_start) {
            for idx in opening {
                active.insert(*idx);
            }
        }

        if active.is_empty() || t_end <= t_start {
            continue;
        }

        let mut family_max = [0.0_f64; SignalFamily::COUNT];
        let mut codes: BTreeSet<&str> = BTreeSet::new();
        for &idx in &active {
            let item = &clean[idx];
            let slot = &mut family_max[item.family.index()];
            if item.evidence > *slot {
                *slot = item.evidence;
            }
            codes.insert(item.code);
        }

        let evidence = combine_family_evidences(&family_max, config.strategy);
        if evidence <= 0.0 {
            continue;
        }

        let flag_codes: Vec<String> = codes.into_iter().map(str::to_owned).collect();
        if let Some(last) = out.last_mut()
            && last.end == t_start
            && (last.evidence - evidence).abs() <= 1e-12
            && last.flag_codes == flag_codes
        {
            last.end = t_end;
        } else {
            out.push(ElementaryEvidence {
                start: t_start,
                end: t_end,
                evidence,
                flag_codes,
            });
        }
    }

    out
}

/// Собирает [`EvidenceInterval`] из списка вердиктов детекторов.
///
/// Для совместимости с устаревшими или вручную собранными вердиктами без `evidence_intervals`,
/// но с непустыми `flags`, синтезирует интервалы из `1.0 - verdict.human_confidence`.
pub fn collect_verdict_evidence(verdicts: &[DetectorVerdict]) -> Vec<EvidenceInterval> {
    let mut intervals = Vec::new();
    for verdict in verdicts {
        if !verdict.evidence_intervals.is_empty() {
            intervals.extend(verdict.evidence_intervals.iter().cloned());
        } else if !verdict.flags.is_empty() {
            let fallback_e = if verdict.human_confidence.is_finite() {
                (1.0 - verdict.human_confidence).clamp(0.0, 1.0)
            } else {
                0.0
            };
            for flag in &verdict.flags {
                let end = if flag.end <= flag.start {
                    flag.start + Duration::seconds(1)
                } else {
                    flag.end
                };
                intervals.push(EvidenceInterval {
                    start: flag.start,
                    end,
                    family: SignalFamily::from_flag_code(&flag.code),
                    evidence: fallback_e,
                    flag: flag.clone(),
                });
            }
        }
    }
    intervals
}

/// Итоговая уверенность `H = 1 - max_t E(t)` по набору `EvidenceInterval`.
pub fn overall_confidence_for_intervals(
    intervals: &[EvidenceInterval],
    config: &ConfidenceConfig,
) -> f64 {
    let elementary = evaluate_elementary_evidence(intervals, config);
    let max_e = elementary
        .iter()
        .map(|e| e.evidence)
        .fold(0.0_f64, f64::max);
    (1.0 - max_e).clamp(0.0, 1.0)
}

/// Итоговая уверенность по вердиктам всех детекторов одного устройства.
///
/// Возвращает `None`, если ни один детектор не смог вынести вердикт.
/// Для обратной совместимости с вердиктами без `evidence_intervals` и без `flags`,
/// но с `human_confidence < 1.0`, дополнительно применяется `min`.
pub fn overall_confidence(verdicts: &[DetectorVerdict], config: &ConfidenceConfig) -> Option<f64> {
    if verdicts.is_empty() {
        return None;
    }

    let intervals = collect_verdict_evidence(verdicts);
    let evidence_conf = overall_confidence_for_intervals(&intervals, config);

    let legacy_min = verdicts
        .iter()
        .filter(|v| v.evidence_intervals.is_empty() && v.flags.is_empty())
        .map(|v| {
            if v.human_confidence.is_finite() {
                v.human_confidence.clamp(0.0, 1.0)
            } else {
                0.0
            }
        })
        .fold(1.0_f64, f64::min);

    Some(evidence_conf.min(legacy_min).clamp(0.0, 1.0))
}

/// Возвращает границы `[min_start, max_end)` доминирующих исходных `EvidenceInterval`,
/// порождающих каждую связную максимальную компоненту (в пределах `1e-9` от `max_evidence`).
///
/// Интервалы ниже `config.noise_floor` и более слабые фоновые интервалы игнорируются,
/// чтобы короткий сильный пик не расширялся на часы фоновой активности.
pub fn peak_episode_bounds(
    intervals: &[EvidenceInterval],
    elementary: &[ElementaryEvidence],
    config: &ConfidenceConfig,
) -> Vec<(OffsetDateTime, OffsetDateTime)> {
    let max_e = elementary
        .iter()
        .map(|e| e.evidence)
        .fold(0.0_f64, f64::max);
    if max_e <= 0.0 {
        return Vec::new();
    }

    let noise_floor = if config.noise_floor.is_finite() {
        config.noise_floor.clamp(0.0, 1.0)
    } else {
        0.0
    };

    let valid: Vec<(OffsetDateTime, OffsetDateTime, f64)> = intervals
        .iter()
        .filter_map(|iv| {
            if !iv.evidence.is_finite() || iv.end <= iv.start {
                return None;
            }
            let e = iv.evidence.clamp(0.0, 1.0);
            (e > 0.0 && e >= noise_floor).then_some((iv.start, iv.end, e))
        })
        .collect();

    let mut components: Vec<(OffsetDateTime, OffsetDateTime)> = Vec::new();
    for elem in elementary {
        if (elem.evidence - max_e).abs() > 1e-9 {
            continue;
        }
        if let Some(last) = components.last_mut()
            && elem.start <= last.1
        {
            if elem.end > last.1 {
                last.1 = elem.end;
            }
        } else {
            components.push((elem.start, elem.end));
        }
    }

    let mut bounds: Vec<(OffsetDateTime, OffsetDateTime)> = Vec::with_capacity(components.len());
    for (c_start, c_end) in components {
        let overlapping: Vec<(OffsetDateTime, OffsetDateTime, f64)> = valid
            .iter()
            .copied()
            .filter(|&(s, e, _)| s < c_end && e > c_start)
            .collect();
        let dom_e = overlapping
            .iter()
            .map(|&(_, _, ev)| ev)
            .fold(0.0_f64, f64::max);
        let mut min_start: Option<OffsetDateTime> = None;
        let mut max_end: Option<OffsetDateTime> = None;
        for (s, e, ev) in overlapping {
            if (ev - dom_e).abs() <= 1e-9 {
                min_start = Some(min_start.map_or(s, |cur| cur.min(s)));
                max_end = Some(max_end.map_or(e, |cur| cur.max(e)));
            }
        }
        bounds.push((min_start.unwrap_or(c_start), max_end.unwrap_or(c_end)));
    }

    bounds.sort_unstable();
    bounds.dedup();
    bounds
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::{
        model::{ActivityCategory, ActivitySegment, InputBucket},
        probabilistic::{compute_confidence_timeline, compute_confidence_timeline_with_config},
    };

    /// Детерминированный SplitMix64 ГПСЧ для генеративных property-тестов без внешних зависимостей.
    struct SplitMix64(u64);

    impl SplitMix64 {
        fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn gen_range(&mut self, upper: usize) -> usize {
            (self.next_u64() as usize) % upper
        }

        fn gen_f64(&mut self) -> f64 {
            ((self.next_u64() >> 11) as f64) / ((1u64 << 53) as f64)
        }

        fn shuffle<T>(&mut self, slice: &mut [T]) {
            for i in (1..slice.len()).rev() {
                let j = self.gen_range(i + 1);
                slice.swap(i, j);
            }
        }
    }

    const ALL_FLAG_CODES: &[&str] = &[
        "periodic_mouse_jiggler",
        "uniform_synthetic_motion",
        "sustained_mouse_only_no_keyboard",
        "static_browser_tab_synthetic_motion",
        "symmetric_velocity_profile",
        "replay_zero_tp_variance",
        "unnaturally_straight_trajectories",
        "superhuman_throughput",
        "parametric_zero_click_wandering",
        "robotic_pre_click_hover",
        "unaligned_click_scatter",
        "periodic_tab_switching",
        "cyclic_replay_pattern",
    ];

    fn random_config(rng: &mut SplitMix64) -> ConfidenceConfig {
        let strategy = match rng.gen_range(3) {
            0 => AggregationStrategy::Max,
            1 => AggregationStrategy::NoisyOr,
            _ => AggregationStrategy::WeightedNoisyOr {
                secondary_weight: rng.gen_f64(),
            },
        };
        ConfidenceConfig {
            strategy,
            noise_floor: rng.gen_f64() * 0.45,
            ..ConfidenceConfig::default()
        }
    }

    fn random_intervals(
        rng: &mut SplitMix64,
        max_t: usize,
        max_count: usize,
    ) -> Vec<EvidenceInterval> {
        let count = rng.gen_range(max_count + 1);
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            let a = rng.gen_range(max_t) as i64;
            let b = match rng.gen_range(10) {
                0 => a, // zero-duration edge case
                _ => (a + 1 + rng.gen_range(max_t - a as usize) as i64).min(max_t as i64),
            };
            let code = ALL_FLAG_CODES[rng.gen_range(ALL_FLAG_CODES.len())];
            let ev = rng.gen_f64();
            out.push(iv(a, b, code, ev));
        }
        // Sometimes inject an exact duplicate or adjacent half-open partner.
        if !out.is_empty() && rng.gen_range(2) == 0 {
            let dup = out[rng.gen_range(out.len())].clone();
            out.push(dup);
        }
        out
    }

    fn ts(sec: i64) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(sec).unwrap()
    }

    fn iv(start: i64, end: i64, code: &str, evidence: f64) -> EvidenceInterval {
        EvidenceInterval {
            start: ts(start),
            end: ts(end),
            family: SignalFamily::from_flag_code(code),
            evidence,
            flag: AnomalyFlag {
                start: ts(start),
                end: ts(end),
                code: code.to_owned(),
                description: code.to_owned(),
            },
        }
    }

    fn cfg() -> ConfidenceConfig {
        ConfidenceConfig::default()
    }

    #[test]
    fn invariant_boundedness_and_non_finite_sanitization() {
        let inputs = vec![
            iv(0, 10, "periodic_mouse_jiggler", f64::NAN),
            iv(0, 10, "periodic_tab_switching", f64::INFINITY),
            iv(0, 10, "cyclic_replay_pattern", f64::NEG_INFINITY),
            iv(0, 10, "robotic_pre_click_hover", -0.5),
            iv(10, 20, "superhuman_throughput", 2.5),
        ];
        let conf = overall_confidence_for_intervals(&inputs, &cfg());
        assert!((0.0..=1.0).contains(&conf));
        assert_eq!(conf, 0.0);

        let sanitized_only = vec![
            iv(0, 10, "periodic_mouse_jiggler", f64::NAN),
            iv(0, 10, "robotic_pre_click_hover", -0.5),
        ];
        assert_eq!(
            overall_confidence_for_intervals(&sanitized_only, &cfg()),
            1.0
        );
        assert_eq!(
            combine_family_evidences(&[f64::NAN, -1.0, 2.0], AggregationStrategy::NoisyOr),
            1.0
        );
        assert_eq!(
            combine_family_evidences(
                &[0.5, 0.4],
                AggregationStrategy::WeightedNoisyOr {
                    secondary_weight: f64::NAN
                }
            ),
            0.5
        );
    }

    #[test]
    fn invariant_permutation_invariance() {
        let base = vec![
            iv(0, 60, "symmetric_velocity_profile", 0.55),
            iv(30, 90, "robotic_pre_click_hover", 0.45),
            iv(40, 80, "periodic_tab_switching", 0.65),
            iv(120, 180, "cyclic_replay_pattern", 0.50),
        ];
        let mut rev = base.clone();
        rev.reverse();
        let mut mixed = vec![
            base[2].clone(),
            base[0].clone(),
            base[3].clone(),
            base[1].clone(),
        ];

        let e_base = evaluate_elementary_evidence(&base, &cfg());
        let e_rev = evaluate_elementary_evidence(&rev, &cfg());
        let e_mixed = evaluate_elementary_evidence(&mixed, &cfg());
        assert_eq!(e_base, e_rev);
        assert_eq!(e_base, e_mixed);
        mixed.rotate_left(1);
        assert_eq!(e_base, evaluate_elementary_evidence(&mixed, &cfg()));
    }

    #[test]
    fn invariant_idempotence() {
        let single = vec![
            iv(0, 60, "symmetric_velocity_profile", 0.52),
            iv(30, 90, "periodic_tab_switching", 0.60),
        ];
        let mut dup = single.clone();
        dup.extend(single.clone());

        assert_eq!(
            evaluate_elementary_evidence(&single, &cfg()),
            evaluate_elementary_evidence(&dup, &cfg())
        );
        assert_eq!(
            overall_confidence_for_intervals(&single, &cfg()),
            overall_confidence_for_intervals(&dup, &cfg())
        );
    }

    #[test]
    fn invariant_family_deduplication_mouse_only() {
        assert_eq!(
            SignalFamily::from_flag_code("sustained_mouse_only_no_keyboard"),
            SignalFamily::MouseOnly
        );
        assert_eq!(
            SignalFamily::from_flag_code("static_browser_tab_synthetic_motion"),
            SignalFamily::MouseOnly
        );

        let intervals = vec![
            iv(0, 60, "sustained_mouse_only_no_keyboard", 0.60),
            iv(0, 60, "static_browser_tab_synthetic_motion", 0.50),
        ];
        let conf = overall_confidence_for_intervals(&intervals, &cfg());
        assert!((conf - 0.40).abs() < 1e-12, "expected 0.40, got {conf}");
    }

    #[test]
    fn invariant_temporal_isolation_half_open_boundaries() {
        // Adjacent [0, 10) and [10, 20) from distinct families must NOT combine.
        let intervals = vec![
            iv(0, 10, "periodic_mouse_jiggler", 0.50),
            iv(10, 20, "periodic_tab_switching", 0.50),
        ];
        let elem = evaluate_elementary_evidence(&intervals, &cfg());
        assert_eq!(elem.len(), 2);
        assert!((elem[0].evidence - 0.50).abs() < 1e-12);
        assert!((elem[1].evidence - 0.50).abs() < 1e-12);
        assert!((overall_confidence_for_intervals(&intervals, &cfg()) - 0.50).abs() < 1e-12);
    }

    #[test]
    fn invariant_nested_interval_restoration() {
        // Outer weak interval [0, 100) encloses inner strong interval [30, 60).
        // After t=60, evidence must drop back down to the outer signal's 0.40.
        let intervals = vec![
            iv(0, 100, "symmetric_velocity_profile", 0.40),
            iv(30, 60, "periodic_tab_switching", 0.80),
        ];
        let elem = evaluate_elementary_evidence(&intervals, &cfg());
        assert_eq!(elem.len(), 3);
        assert_eq!((elem[0].start, elem[0].end), (ts(0), ts(30)));
        assert!((elem[0].evidence - 0.40).abs() < 1e-12);
        assert_eq!((elem[1].start, elem[1].end), (ts(30), ts(60)));
        assert!(elem[1].evidence > 0.80);
        assert_eq!((elem[2].start, elem[2].end), (ts(60), ts(100)));
        assert!((elem[2].evidence - 0.40).abs() < 1e-12);
    }

    #[test]
    fn invariant_monotonicity() {
        let mut prev_conf = 1.0_f64;
        for step in 2..=9 {
            let e = step as f64 * 0.1;
            let conf = overall_confidence_for_intervals(
                &[
                    iv(0, 60, "symmetric_velocity_profile", 0.35),
                    iv(20, 50, "periodic_tab_switching", e),
                ],
                &cfg(),
            );
            assert!(
                conf <= prev_conf + 1e-12,
                "monotonicity violated at e={e}: {conf} > {prev_conf}"
            );
            prev_conf = conf;
        }
    }

    #[test]
    fn invariant_strategy_ordering_and_weight_limits() {
        let vals = [0.60, 0.45, 0.30];
        let max_e = combine_family_evidences(&vals, AggregationStrategy::Max);
        let w0 = combine_family_evidences(
            &vals,
            AggregationStrategy::WeightedNoisyOr {
                secondary_weight: 0.0,
            },
        );
        let w04 = combine_family_evidences(
            &vals,
            AggregationStrategy::WeightedNoisyOr {
                secondary_weight: 0.4,
            },
        );
        let w1 = combine_family_evidences(
            &vals,
            AggregationStrategy::WeightedNoisyOr {
                secondary_weight: 1.0,
            },
        );
        let noisy_or = combine_family_evidences(&vals, AggregationStrategy::NoisyOr);

        assert!((max_e - w0).abs() < 1e-12);
        assert!((w1 - noisy_or).abs() < 1e-12);
        assert!(max_e <= w04 + 1e-12);
        assert!(w04 <= noisy_or + 1e-12);
    }

    #[test]
    fn invariant_noise_floor_cutoff_boundary() {
        let config = cfg();
        let below = config.noise_floor - 1e-6;
        let at = config.noise_floor;

        assert_eq!(
            overall_confidence_for_intervals(
                &[iv(0, 60, "periodic_mouse_jiggler", below)],
                &config
            ),
            1.0
        );
        assert_eq!(
            overall_confidence_for_intervals(&[iv(0, 60, "periodic_mouse_jiggler", 0.08)], &config),
            1.0
        );
        let at_conf =
            overall_confidence_for_intervals(&[iv(0, 60, "periodic_mouse_jiggler", at)], &config);
        assert!((at_conf - (1.0 - at)).abs() < 1e-12);
    }

    #[test]
    fn invariant_interval_splitting() {
        let whole = vec![iv(0, 120, "cyclic_replay_pattern", 0.72)];
        let split = vec![
            iv(0, 40, "cyclic_replay_pattern", 0.72),
            iv(40, 80, "cyclic_replay_pattern", 0.72),
            iv(80, 120, "cyclic_replay_pattern", 0.72),
        ];
        assert_eq!(
            evaluate_elementary_evidence(&whole, &cfg()),
            evaluate_elementary_evidence(&split, &cfg())
        );
        assert_eq!(
            overall_confidence_for_intervals(&whole, &cfg()),
            overall_confidence_for_intervals(&split, &cfg())
        );
    }

    #[test]
    fn invariant_missing_data_returns_none() {
        assert_eq!(overall_confidence(&[], &cfg()), None);
    }

    #[test]
    fn invariant_chart_consistency_and_resolution_invariance_including_browser_only() {
        let interval = iv(120, 160, "periodic_tab_switching", 0.77);
        let verdict = DetectorVerdict {
            detector: "browser_behavior_detector".to_owned(),
            human_confidence: overall_confidence_for_intervals(
                std::slice::from_ref(&interval),
                &cfg(),
            ),
            flags: vec![interval.flag.clone()],
            evidence_intervals: vec![interval.clone()],
        };
        let expected = overall_confidence(std::slice::from_ref(&verdict), &cfg()).unwrap();

        // Case 1: browser-only evidence with ZERO InputBuckets.
        let browser_only_timeline =
            compute_confidence_timeline(&[], std::slice::from_ref(&verdict), ts(0), ts(300));
        assert!(!browser_only_timeline.is_empty());
        let browser_min = browser_only_timeline
            .iter()
            .map(|p| p.human_probability)
            .fold(1.0_f64, f64::min);
        assert!((browser_min - expected).abs() < 1e-12);

        // Case 2: resolution invariance across 60s (<=1h), 300s (<=6h), and 900s (>6h) spans.
        for span_end in [1_800_i64, 10_000, 30_000] {
            let segs = vec![
                ActivitySegment {
                    start: ts(0),
                    end: ts(20),
                    is_idle: false,
                    context: None,
                    category: ActivityCategory::Uncategorized,
                    buckets: vec![InputBucket {
                        occurred_at: ts(10),
                        duration: std::time::Duration::from_secs(10),
                        keypress_count: 5,
                        mouse_click_count: 1,
                        mouse_move_count: 10,
                        kinematics: None,
                    }],
                },
                ActivitySegment {
                    start: ts(span_end - 20),
                    end: ts(span_end),
                    is_idle: false,
                    context: None,
                    category: ActivityCategory::Uncategorized,
                    buckets: vec![InputBucket {
                        occurred_at: ts(span_end - 10),
                        duration: std::time::Duration::from_secs(10),
                        keypress_count: 5,
                        mouse_click_count: 1,
                        mouse_move_count: 10,
                        kinematics: None,
                    }],
                },
            ];
            let tl = compute_confidence_timeline(
                &segs,
                std::slice::from_ref(&verdict),
                ts(0),
                ts(span_end),
            );
            let tl_min = tl
                .iter()
                .map(|p| p.human_probability)
                .fold(1.0_f64, f64::min);
            assert!(
                (tl_min - expected).abs() < 1e-12,
                "span_end={span_end}: expected {expected}, got {tl_min}"
            );
        }
    }

    #[test]
    fn invariant_cross_device_isolation() {
        // Independent overlapping episodes on device A and device B must NOT amplify each other.
        let dev_a = DetectorVerdict {
            detector: "cadence".to_owned(),
            human_confidence: 0.45,
            flags: vec![iv(0, 60, "periodic_mouse_jiggler", 0.55).flag],
            evidence_intervals: vec![iv(0, 60, "periodic_mouse_jiggler", 0.55)],
        };
        let dev_b = DetectorVerdict {
            detector: "browser".to_owned(),
            human_confidence: 0.45,
            flags: vec![iv(0, 60, "periodic_tab_switching", 0.55).flag],
            evidence_intervals: vec![iv(0, 60, "periodic_tab_switching", 0.55)],
        };

        let conf_a = overall_confidence(&[dev_a], &cfg()).unwrap();
        let conf_b = overall_confidence(&[dev_b], &cfg()).unwrap();
        let multi_device = conf_a.min(conf_b);
        assert!((multi_device - 0.45).abs() < 1e-12);
    }

    #[test]
    fn peak_episode_bounds_ignores_sub_noise_floor_and_weak_background() {
        let config = cfg();
        let intervals = vec![
            // 4-hour sub-noise-floor interval (0.10 < 0.18).
            iv(0, 14_400, "symmetric_velocity_profile", 0.10),
            // 2-hour weak background interval (0.25).
            iv(1_000, 8_200, "robotic_pre_click_hover", 0.25),
            // 2-minute strong peak (0.95) nested inside both.
            iv(3_600, 3_720, "periodic_tab_switching", 0.95),
        ];
        let elementary = evaluate_elementary_evidence(&intervals, &config);
        let bounds = peak_episode_bounds(&intervals, &elementary, &config);
        assert_eq!(bounds, vec![(ts(3_600), ts(3_720))]);
    }

    #[test]
    fn prop_sweep_line_matches_pointwise_reference_oracle() {
        let mut rng = SplitMix64::new(0xC0FF_EE42_1337_0001);
        const HORIZON: usize = 100;

        for case in 0..240 {
            let config = random_config(&mut rng);
            let mut intervals = random_intervals(&mut rng, HORIZON, 16);
            // Periodically inject non-finite / out-of-range values to stress sanitization.
            if case % 5 == 0 {
                intervals.push(iv(5, 15, "periodic_mouse_jiggler", f64::NAN));
                intervals.push(iv(10, 20, "periodic_tab_switching", -0.3));
                intervals.push(iv(20, 20, "cyclic_replay_pattern", 0.9));
            }
            let elementary = evaluate_elementary_evidence(&intervals, &config);

            // Verify elementary intervals are sorted, non-empty, and strictly disjoint.
            for elem in &elementary {
                assert!(elem.end > elem.start, "case {case}: empty elementary span");
            }
            for pair in elementary.windows(2) {
                assert!(
                    pair[0].end <= pair[1].start,
                    "case {case}: overlapping elementary spans"
                );
            }

            // Brute-force per-second reference oracle on [0, HORIZON).
            let nf = config.noise_floor.clamp(0.0, 1.0);
            for t in 0..HORIZON {
                let pt = ts(t as i64);
                let mut family_max = [0.0_f64; SignalFamily::COUNT];
                let mut oracle_codes = BTreeSet::new();
                for iv in &intervals {
                    if !iv.evidence.is_finite() || iv.end <= iv.start {
                        continue;
                    }
                    let e = iv.evidence.clamp(0.0, 1.0);
                    if e <= 0.0 || e < nf {
                        continue;
                    }
                    if iv.start <= pt && pt < iv.end {
                        let slot = &mut family_max[iv.family.index()];
                        if e > *slot {
                            *slot = e;
                        }
                        oracle_codes.insert(iv.flag.code.clone());
                    }
                }
                let oracle_e = combine_family_evidences(&family_max, config.strategy);
                let oracle_codes_vec: Vec<String> = oracle_codes.into_iter().collect();

                let found = elementary.iter().find(|e| e.start <= pt && pt < e.end);
                match found {
                    None => {
                        assert!(
                            oracle_e <= 1e-12,
                            "case {case} t={t}: sweep missed oracle_e={oracle_e}"
                        );
                        assert!(
                            oracle_codes_vec.is_empty(),
                            "case {case} t={t}: sweep missed codes={oracle_codes_vec:?}"
                        );
                    }
                    Some(elem) => {
                        assert!(
                            (elem.evidence - oracle_e).abs() <= 1e-12,
                            "case {case} t={t}: sweep={} oracle={oracle_e}",
                            elem.evidence
                        );
                        assert_eq!(
                            elem.flag_codes, oracle_codes_vec,
                            "case {case} t={t}: flag codes mismatch"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn prop_boundedness_permutation_idempotence_monotonicity_splitting() {
        let mut rng = SplitMix64::new(0xBEEF_CAFE_7788_0002);

        for case in 0..240 {
            let config = random_config(&mut rng);
            let intervals = random_intervals(&mut rng, 120, 14);
            let base_elem = evaluate_elementary_evidence(&intervals, &config);
            let base_conf = overall_confidence_for_intervals(&intervals, &config);

            // 1. Boundedness.
            assert!(
                base_conf.is_finite() && (0.0..=1.0).contains(&base_conf),
                "case {case}: out of bounds conf={base_conf}"
            );

            // 2. Permutation invariance.
            let mut shuffled = intervals.clone();
            rng.shuffle(&mut shuffled);
            assert_eq!(
                base_elem,
                evaluate_elementary_evidence(&shuffled, &config),
                "case {case}: permutation changed elementary evidence"
            );

            // 3. Idempotence.
            let mut dup = intervals.clone();
            dup.extend(intervals.iter().cloned());
            assert_eq!(
                base_elem,
                evaluate_elementary_evidence(&dup, &config),
                "case {case}: duplication changed elementary evidence"
            );

            // 4. Monotonicity when adding a valid interval.
            let mut added = intervals.clone();
            let a = rng.gen_range(120) as i64;
            let b = (a + 1 + rng.gen_range(120 - a as usize) as i64).min(120);
            let extra_code = ALL_FLAG_CODES[rng.gen_range(ALL_FLAG_CODES.len())];
            added.push(iv(a, b, extra_code, rng.gen_f64()));
            let added_conf = overall_confidence_for_intervals(&added, &config);
            assert!(
                added_conf <= base_conf + 1e-12,
                "case {case}: monotonicity violated ({added_conf} > {base_conf})"
            );

            // 5. Interval splitting invariance.
            let mut split_all = Vec::with_capacity(intervals.len() * 2);
            for item in &intervals {
                let dur = (item.end - item.start).whole_seconds();
                if dur >= 2 {
                    let cut = 1 + rng.gen_range((dur - 1) as usize) as i64;
                    let mid = item.start + Duration::seconds(cut);
                    let mut left = item.clone();
                    left.end = mid;
                    left.flag.end = mid;
                    let mut right = item.clone();
                    right.start = mid;
                    right.flag.start = mid;
                    split_all.push(left);
                    split_all.push(right);
                } else {
                    split_all.push(item.clone());
                }
            }
            assert_eq!(
                base_elem,
                evaluate_elementary_evidence(&split_all, &config),
                "case {case}: splitting changed elementary evidence"
            );

            // 6. Strategy weight ordering: Max == W(0) <= W(w1) <= W(w2) <= W(1) == NoisyOr.
            let mut w1 = rng.gen_f64();
            let mut w2 = rng.gen_f64();
            if w1 > w2 {
                std::mem::swap(&mut w1, &mut w2);
            }
            let e_max = overall_confidence_for_intervals(
                &intervals,
                &ConfidenceConfig {
                    strategy: AggregationStrategy::Max,
                    ..config.clone()
                },
            );
            let e_w0 = overall_confidence_for_intervals(
                &intervals,
                &ConfidenceConfig {
                    strategy: AggregationStrategy::WeightedNoisyOr {
                        secondary_weight: 0.0,
                    },
                    ..config.clone()
                },
            );
            let e_w1 = overall_confidence_for_intervals(
                &intervals,
                &ConfidenceConfig {
                    strategy: AggregationStrategy::WeightedNoisyOr {
                        secondary_weight: w1,
                    },
                    ..config.clone()
                },
            );
            let e_w2 = overall_confidence_for_intervals(
                &intervals,
                &ConfidenceConfig {
                    strategy: AggregationStrategy::WeightedNoisyOr {
                        secondary_weight: w2,
                    },
                    ..config.clone()
                },
            );
            let e_w1_full = overall_confidence_for_intervals(
                &intervals,
                &ConfidenceConfig {
                    strategy: AggregationStrategy::WeightedNoisyOr {
                        secondary_weight: 1.0,
                    },
                    ..config.clone()
                },
            );
            let e_or = overall_confidence_for_intervals(
                &intervals,
                &ConfidenceConfig {
                    strategy: AggregationStrategy::NoisyOr,
                    ..config.clone()
                },
            );
            // Note: conf = 1 - E, so order reverses: max >= w1 >= w2 >= noisy_or.
            assert!((e_max - e_w0).abs() <= 1e-12);
            assert!((e_w1_full - e_or).abs() <= 1e-12);
            assert!(e_max + 1e-12 >= e_w1);
            assert!(e_w1 + 1e-12 >= e_w2);
            assert!(e_w2 + 1e-12 >= e_or);
        }
    }

    #[test]
    fn prop_chart_consistency_across_configs_and_resolutions() {
        let mut rng = SplitMix64::new(0x1234_5678_9ABC_0003);
        let spans = [1_200_i64, 10_000, 30_000];

        for case in 0..180 {
            let config = random_config(&mut rng);
            let span_end = spans[rng.gen_range(spans.len())];
            let max_t = span_end as usize;
            let count = rng.gen_range(12);
            let mut intervals = Vec::with_capacity(count);
            for _ in 0..count {
                let a = rng.gen_range(max_t) as i64;
                let width = 1 + rng.gen_range(600.min(max_t - a as usize)) as i64;
                let b = (a + width).min(span_end);
                let code = ALL_FLAG_CODES[rng.gen_range(ALL_FLAG_CODES.len())];
                intervals.push(iv(a, b, code, rng.gen_f64()));
            }
            let expected = overall_confidence_for_intervals(&intervals, &config);
            let verdict = DetectorVerdict {
                detector: "gen".to_owned(),
                human_confidence: expected,
                flags: intervals.iter().map(|i| i.flag.clone()).collect(),
                evidence_intervals: intervals,
            };

            // Include zero-bucket (browser-only) cases every 3rd iteration.
            let segs = if case % 3 == 0 {
                Vec::new()
            } else {
                let b_count = 1 + rng.gen_range(8);
                let mut buckets = Vec::with_capacity(b_count);
                for _ in 0..b_count {
                    let close_t = 10 + rng.gen_range((max_t.saturating_sub(10)).max(1)) as i64;
                    buckets.push(InputBucket {
                        occurred_at: ts(close_t),
                        duration: std::time::Duration::from_secs(10),
                        keypress_count: 5,
                        mouse_click_count: 1,
                        mouse_move_count: 10,
                        kinematics: None,
                    });
                }
                vec![ActivitySegment {
                    start: ts(0),
                    end: ts(span_end),
                    is_idle: false,
                    context: None,
                    category: ActivityCategory::Uncategorized,
                    buckets,
                }]
            };

            let tl = compute_confidence_timeline_with_config(
                &segs,
                std::slice::from_ref(&verdict),
                ts(0),
                ts(span_end),
                &config,
            );
            if expected < 1.0 - 1e-12 {
                assert!(
                    !tl.is_empty(),
                    "case {case}: non-1.0 confidence produced empty timeline"
                );
                let tl_min = tl
                    .iter()
                    .map(|p| p.human_probability)
                    .fold(1.0_f64, f64::min);
                assert!(
                    (tl_min - expected).abs() <= 1e-12,
                    "case {case}: tl_min={tl_min} expected={expected}"
                );
            } else if !tl.is_empty() {
                assert!(
                    tl.iter()
                        .all(|p| (p.human_probability - 1.0).abs() <= 1e-12)
                );
            }
        }
    }
}
