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

/// Детектор аномалий временного ритма (каденса) по 10-секундным бакетам ввода.
/// Работает на текущих данных (keypress_count, mouse_click_count, mouse_move_count).
#[derive(Clone, Debug)]
pub struct BucketCadenceDetector {
    /// Минимальное число изолированных пульсов для вывода о периодическом джиггере.
    pub min_jiggler_pulses: usize,
    /// Порог коэффициента вариации (sigma / mean) пауз для джиггера.
    pub max_jiggler_cv: f64,
    /// Повышенный порог CV пауз для микро-импульсов (среднее mouse_move_count <= 10).
    pub max_micro_jiggler_cv: f64,
    /// Минимальная длина непрерывной серии бакетов (12 бакетов ≈ 2 минуты) для проверки равномерности.
    pub min_uniform_run_buckets: usize,
    /// Порог коэффициента вариации интенсивности движений (ниже — подозрение на smooth_wander).
    pub max_uniform_cv: f64,
    /// Минимальное число активных бакетов чистой мыши без кликов и клавиш.
    pub min_sustained_mouse_only_buckets: usize,
    /// Максимальная тихая пауза внутри серии чистой мыши (например, Wait-скрипт).
    pub max_mouse_only_gap_sec: f64,
    /// Предварительная некалиброванная конфигурация Evidence-модели.
    pub config: ConfidenceConfig,
}

impl Default for BucketCadenceDetector {
    fn default() -> Self {
        Self {
            min_jiggler_pulses: 5,
            max_jiggler_cv: 0.18,
            max_micro_jiggler_cv: 0.18,
            min_uniform_run_buckets: 12,
            max_uniform_cv: 0.35,
            min_sustained_mouse_only_buckets: 15,
            max_mouse_only_gap_sec: 120.0,
            config: ConfidenceConfig::default(),
        }
    }
}

impl AuthenticityDetector for BucketCadenceDetector {
    fn name(&self) -> &'static str {
        "bucket_cadence_detector"
    }

    fn evaluate(&self, timeline: &[ActivitySegment]) -> Option<DetectorVerdict> {
        // Разбиваем активную телеметрию на непрерывные участки: не склеиваем серии
        // через Idle-сегменты или оффлайн-разрывы между активными сегментами.
        let mut active_runs: Vec<Vec<&InputBucket>> = Vec::new();
        let mut current_run: Vec<&InputBucket> = Vec::new();
        let mut prev_active_end: Option<OffsetDateTime> = None;
        let mut total_active_buckets: usize = 0;
        let mut total_active_ms: u64 = 0;

        for seg in timeline {
            if seg.is_idle {
                if !current_run.is_empty() {
                    active_runs.push(std::mem::take(&mut current_run));
                }
                prev_active_end = None;
                continue;
            }
            if prev_active_end.is_some_and(|prev_end| seg.start > prev_end)
                && !current_run.is_empty()
            {
                active_runs.push(std::mem::take(&mut current_run));
            }
            total_active_ms = total_active_ms
                .saturating_add(u64::try_from(seg.duration().as_millis()).unwrap_or(0));
            total_active_buckets += seg.buckets.len();
            current_run.extend(seg.buckets.iter());
            prev_active_end = Some(seg.end);
        }
        if !current_run.is_empty() {
            active_runs.push(current_run);
        }

        // Если активных бакетов слишком мало (меньше минуты активности), статистику строить рано.
        let min_evaluable_run = self.min_jiggler_pulses.clamp(3, 6);
        if total_active_buckets < 6
            || total_active_ms == 0
            || active_runs.iter().all(|run| run.len() < min_evaluable_run)
        {
            return None;
        }

        let mut evidence_intervals: Vec<EvidenceInterval> = Vec::new();
        for run in &active_runs {
            evidence_intervals.extend(self.detect_periodic_jiggler(run));
            evidence_intervals.extend(self.detect_uniform_synthetic_motion(run));
            evidence_intervals.extend(self.detect_sustained_mouse_only(run));
            evidence_intervals.extend(self.detect_cyclic_replay(run));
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

impl BucketCadenceDetector {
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

    /// Проверка 1: Поиск регулярных импульсов мыши без кликов и клавиатуры в скользящем окне
    /// (USB-джиггер / таймер с возможным джиттером интервала).
    fn detect_periodic_jiggler(&self, buckets: &[&InputBucket]) -> Vec<EvidenceInterval> {
        let mouse_only: Vec<&InputBucket> = buckets
            .iter()
            .copied()
            .filter(|b| b.mouse_move_count > 0 && b.keypress_count == 0 && b.mouse_click_count == 0)
            .collect();

        let win_size = self.min_jiggler_pulses.max(3);
        let fast_win_size = self.min_jiggler_pulses.max(7);
        if mouse_only.len() < win_size {
            return Vec::new();
        }

        let mut real_input_times: Vec<OffsetDateTime> = buckets
            .iter()
            .filter(|b| b.keypress_count > 0 || b.mouse_click_count > 0)
            .map(|b| b.occurred_at)
            .collect();
        real_input_times.sort_unstable();

        struct JigglerHit {
            start: OffsetDateTime,
            end: OffsetDateTime,
            pulse_times: Vec<OffsetDateTime>,
            strength: f64,
            mean: f64,
            cv: f64,
        }

        let collect_hits = |local_win: usize, fast_mode: bool, hits: &mut Vec<JigglerHit>| {
            if mouse_only.len() < local_win {
                return;
            }
            for window in mouse_only.windows(local_win) {
                let mut intervals_sec = Vec::with_capacity(local_win - 1);
                let mut valid_step = true;
                for pair in window.windows(2) {
                    let dt = (pair[1].occurred_at - pair[0].occurred_at).as_seconds_f64();
                    if (20.0..=600.0).contains(&dt) {
                        intervals_sec.push(dt);
                    } else {
                        valid_step = false;
                        break;
                    }
                }
                if !valid_step || intervals_sec.len() + 1 < local_win {
                    continue;
                }

                let (mean, std_dev) = super::mean_and_std(&intervals_sec);
                if mean <= 0.0 {
                    continue;
                }
                // На коротких периодах (< 35с) 10-секундная дискретизация создаёт случайные
                // 5-импульсные совпадения, поэтому требуем локально >= 7 импульсов и более строгий CV.
                if fast_mode && mean >= 35.0 {
                    continue;
                }
                if !fast_mode && mean < 35.0 {
                    continue;
                }

                let first_bucket = window.first().unwrap();
                let first = first_bucket.occurred_at;
                let last_bucket = window.last().unwrap();
                let last_at = last_bucket.occurred_at;
                let start = first_bucket.start();
                let end = last_bucket.end();

                // Если внутри интервала между пульсами были реальные нажатия клавиш или клики,
                // это естественные паузы между набором текста, а не изолированный джиггер.
                let idx = real_input_times.partition_point(|&t| t < first);
                let has_real_input_inside =
                    real_input_times.get(idx).is_some_and(|&t| t <= last_at);
                if has_real_input_inside {
                    continue;
                }

                let mean_moves = window
                    .iter()
                    .map(|b| b.mouse_move_count as f64)
                    .sum::<f64>()
                    / (window.len() as f64);
                let base_cv_threshold = if mean_moves <= 10.0 {
                    self.max_micro_jiggler_cv
                } else {
                    self.max_jiggler_cv
                };
                let cv_threshold = if fast_mode {
                    base_cv_threshold.min(0.12)
                } else {
                    base_cv_threshold
                };

                let cv = std_dev / mean;
                if cv <= cv_threshold {
                    let strength = linear_ramp_down(cv, cv_threshold, 0.0).max(0.35);
                    hits.push(JigglerHit {
                        start,
                        end,
                        pulse_times: window.iter().map(|b| b.occurred_at).collect(),
                        strength,
                        mean,
                        cv,
                    });
                }
            }
        };

        let mut hits: Vec<JigglerHit> = Vec::new();
        collect_hits(win_size, false, &mut hits);
        collect_hits(fast_win_size, true, &mut hits);
        hits.sort_by_key(|h| (h.start, h.end));

        let n_trials = mouse_only.len().saturating_sub(win_size) + 1;

        // Группируем перекрывающиеся окна и считаем уникальные пульсы внутри каждого эпизода.
        let mut out = Vec::new();
        let mut i = 0;
        while i < hits.len() {
            let mut group_end = hits[i].end;
            let mut unique_pulses: HashSet<OffsetDateTime> =
                hits[i].pulse_times.iter().copied().collect();
            let mut j = i + 1;
            while j < hits.len() && hits[j].start <= group_end {
                if hits[j].end > group_end {
                    group_end = hits[j].end;
                }
                unique_pulses.extend(hits[j].pulse_times.iter().copied());
                j += 1;
            }
            let pulse_count = unique_pulses.len() as f64;
            let duration_factor = 0.45 + 0.55 * linear_ramp(pulse_count, 5.0, 12.0);
            // Поправка на вероятность случайного короткого совпадения в длинных сессиях:
            // для устойчивых серий (>= 9 уникальных пульсов) штраф равен 1.0 (без потери чувствительности).
            let short_run_weight = 1.0 - linear_ramp(pulse_count, 5.0, 9.0);
            let trial_penalty =
                1.0 / (1.0 + 0.22 * (n_trials as f64).ln().max(0.0) * short_run_weight);
            for hit in &hits[i..j] {
                let evidence = self.config.cap_periodic_jiggler
                    * hit.strength
                    * duration_factor
                    * trial_penalty;
                if let Some(iv) = self.build_evidence(
                    hit.start,
                    hit.end,
                    "periodic_mouse_jiggler",
                    format!(
                        "Periodic mouse movement without clicks or keyboard input at ~{:.1} s intervals (CV={:.3})",
                        hit.mean, hit.cv
                    ),
                    evidence,
                ) {
                    out.push(iv);
                }
            }
            i = j;
        }

        out
    }

    /// Проверка 2: Поиск длительных отрезков неестественно равномерного движения курсора (smooth_wander),
    /// допускает до 1 изолированного клика внутри серии без клавиатуры.
    fn detect_uniform_synthetic_motion(&self, buckets: &[&InputBucket]) -> Vec<EvidenceInterval> {
        let mut out = Vec::new();
        let mut run: Vec<&InputBucket> = Vec::new();
        let mut clicks_in_run = 0usize;

        for &bucket in buckets {
            if run
                .last()
                .is_some_and(|prev| (bucket.start() - prev.end()).as_seconds_f64() > 15.0)
            {
                if let Some(iv) = self.evaluate_motion_run(&run) {
                    out.push(iv);
                }
                run.clear();
                clicks_in_run = 0;
            }

            if bucket.keypress_count == 0
                && bucket.mouse_click_count == 0
                && bucket.mouse_move_count >= 5
            {
                run.push(bucket);
            } else if bucket.keypress_count == 0
                && bucket.mouse_click_count == 1
                && clicks_in_run == 0
                && !run.is_empty()
            {
                clicks_in_run = 1;
                run.push(bucket);
            } else {
                if let Some(iv) = self.evaluate_motion_run(&run) {
                    out.push(iv);
                }
                run.clear();
                clicks_in_run = 0;
            }
        }

        if let Some(iv) = self.evaluate_motion_run(&run) {
            out.push(iv);
        }

        out
    }

    fn evaluate_motion_run(&self, run: &[&InputBucket]) -> Option<EvidenceInterval> {
        let motion_buckets: Vec<&InputBucket> = run
            .iter()
            .copied()
            .filter(|b| b.mouse_move_count >= 5 && b.mouse_click_count == 0)
            .collect();

        if motion_buckets.len() < self.min_uniform_run_buckets {
            return None;
        }

        let counts: Vec<f64> = motion_buckets
            .iter()
            .map(|b| b.mouse_move_count as f64)
            .collect();
        let (mean, std_dev) = super::mean_and_std(&counts);
        if mean <= 0.0 {
            return None;
        }

        let cv = std_dev / mean;
        if cv <= self.max_uniform_cv {
            let start = run.first().unwrap().start();
            let end = run.last().unwrap().end();
            let strength = linear_ramp_down(cv, self.max_uniform_cv, 0.05).max(0.40);
            let duration_factor =
                0.55 + 0.45 * linear_ramp(motion_buckets.len() as f64, 12.0, 24.0);
            let evidence = self.config.cap_uniform_motion * strength * duration_factor;
            return self.build_evidence(
                start,
                end,
                "uniform_synthetic_motion",
                format!(
                    "Unusually uniform mouse movement (~{mean:.1} events/10 s, CV={cv:.3}) without keyboard input"
                ),
                evidence,
            );
        }

        None
    }

    /// Проверка 3: Длительная серия активной мыши без кликов и клавиатуры; допускает паузы Wait до `max_mouse_only_gap_sec`.
    fn detect_sustained_mouse_only(&self, buckets: &[&InputBucket]) -> Vec<EvidenceInterval> {
        let mut out = Vec::new();
        let mut run: Vec<&InputBucket> = Vec::new();

        for &bucket in buckets {
            if run.last().is_some_and(|prev| {
                (bucket.start() - prev.end()).as_seconds_f64() > self.max_mouse_only_gap_sec
            }) {
                if let Some(iv) = self.evaluate_mouse_only_run(&run) {
                    out.push(iv);
                }
                run.clear();
            }

            if bucket.keypress_count > 0 || bucket.mouse_click_count > 0 {
                if let Some(iv) = self.evaluate_mouse_only_run(&run) {
                    out.push(iv);
                }
                run.clear();
            } else if bucket.mouse_move_count >= 5 {
                run.push(bucket);
            }
        }

        if let Some(iv) = self.evaluate_mouse_only_run(&run) {
            out.push(iv);
        }

        out
    }

    fn evaluate_mouse_only_run(&self, run: &[&InputBucket]) -> Option<EvidenceInterval> {
        if run.len() < self.min_sustained_mouse_only_buckets {
            return None;
        }
        let start = run.first().unwrap().start();
        let end = run.last().unwrap().end();
        let total_span_sec = (end - start).as_seconds_f64().max(10.0);
        let density = (run.len() as f64 * 10.0) / total_span_sec;
        let counts: Vec<f64> = run.iter().map(|b| b.mouse_move_count as f64).collect();
        let (mean_moves, std_moves) = super::mean_and_std(&counts);
        let move_cv = std_moves / mean_moves.max(1.0);

        // Защита от ложноположительных срабатываний на редких движениях при чтении PDF/документации.
        if density < 0.45 || mean_moves < 15.0 {
            return None;
        }

        let density_strength = linear_ramp(density, 0.45, 0.90);
        let move_strength = linear_ramp(mean_moves, 15.0, 45.0);
        let regularity_strength = linear_ramp_down(move_cv, 0.70, 0.25);
        let strength = (0.35
            + 0.65 * (0.40 * density_strength + 0.25 * move_strength + 0.35 * regularity_strength))
            .clamp(0.0, 1.0);
        let duration_factor = 0.60 + 0.40 * linear_ramp(run.len() as f64, 15.0, 30.0);
        let evidence = self.config.cap_sustained_mouse_only * strength * duration_factor;

        self.build_evidence(
            start,
            end,
            "sustained_mouse_only_no_keyboard",
            format!(
                "Extended continuous mouse-only activity ({} consecutive intervals) without keystrokes or clicks",
                run.len()
            ),
            evidence,
        )
    }

    /// Проверка 4: Автокорреляция зацикленного записанного сценария (RecordedScriptCfg) по 10-секундной сетке.
    ///
    /// Для локализации короткого реплея внутри длинной живой смены оценивает скользящие окна
    /// и подрезает несовпадающие края до фактических границ повторяющегося фрагмента.
    fn detect_cyclic_replay(&self, buckets: &[&InputBucket]) -> Vec<EvidenceInterval> {
        if buckets.len() < 12 {
            return Vec::new();
        }

        // Split buckets into contiguous active blocks (gap <= 120s).
        let mut blocks: Vec<Vec<&InputBucket>> = Vec::new();
        let mut current: Vec<&InputBucket> = Vec::new();

        for &bucket in buckets {
            if current
                .last()
                .is_some_and(|prev| (bucket.start() - prev.end()).as_seconds_f64() > 120.0)
            {
                blocks.push(std::mem::take(&mut current));
            }
            current.push(bucket);
        }
        if !current.is_empty() {
            blocks.push(current);
        }

        let mut flags = Vec::new();
        let mut seen_spans: HashSet<(OffsetDateTime, OffsetDateTime, usize)> = HashSet::new();

        for block in blocks {
            let start_slot = block
                .iter()
                .map(|b| b.start().unix_timestamp().div_euclid(10))
                .min()
                .unwrap();
            let end_slot = block
                .iter()
                .map(|b| b.start().unix_timestamp().div_euclid(10))
                .max()
                .unwrap();
            if end_slot < start_slot {
                continue;
            }
            let n = (end_slot - start_slot + 1) as usize;
            if n < 24 {
                continue;
            }

            let mut raw = vec![[0_u64; 3]; n];
            let mut active = vec![false; n];
            let mut slot_bounds: Vec<Option<(OffsetDateTime, OffsetDateTime)>> = vec![None; n];
            for bucket in &block {
                let slot = (bucket.start().unix_timestamp().div_euclid(10) - start_slot) as usize;
                if slot < n {
                    raw[slot][0] = raw[slot][0].saturating_add(bucket.keypress_count);
                    raw[slot][1] = raw[slot][1].saturating_add(bucket.mouse_click_count);
                    raw[slot][2] = raw[slot][2].saturating_add(bucket.mouse_move_count);
                    active[slot] = raw[slot][0] > 0 || raw[slot][1] > 0 || raw[slot][2] > 0;
                    let b_start = bucket.start();
                    let b_end = bucket.end();
                    slot_bounds[slot] = Some(match slot_bounds[slot] {
                        Some((s, e)) => (s.min(b_start), e.max(b_end)),
                        None => (b_start, b_end),
                    });
                }
            }

            let features: Vec<[f64; 3]> = raw
                .iter()
                .map(|c| {
                    [
                        (1.0 + c[0] as f64).ln(),
                        (1.0 + c[1] as f64).ln(),
                        (1.0 + c[2] as f64).ln(),
                    ]
                })
                .collect();

            let autocorr_slice = |lo: usize, hi: usize, lag: usize| -> Option<(f64, usize)> {
                let len = hi.saturating_sub(lo);
                if lag == 0 || lag >= len {
                    return None;
                }
                let overlap = len - lag;
                if overlap < 12 {
                    return None;
                }
                let nz_a = active[lo..lo + overlap].iter().filter(|&&x| x).count();
                let nz_b = active[lo + lag..hi].iter().filter(|&&x| x).count();
                if nz_a < 8 || nz_b < 8 {
                    return None;
                }

                let mut corr_sum = 0.0;
                let mut active_channels = 0usize;
                let mut has_strong_channel = false;

                for ch in 0..3 {
                    let mean_a = features[lo..lo + overlap]
                        .iter()
                        .map(|v| v[ch])
                        .sum::<f64>()
                        / (overlap as f64);
                    let mean_b = features[lo + lag..hi].iter().map(|v| v[ch]).sum::<f64>()
                        / (overlap as f64);

                    let mut var_a = 0.0;
                    let mut var_b = 0.0;
                    let mut cov = 0.0;
                    for t in 0..overlap {
                        let da = features[lo + t][ch] - mean_a;
                        let db = features[lo + t + lag][ch] - mean_b;
                        var_a += da * da;
                        var_b += db * db;
                        cov += da * db;
                    }
                    var_a /= overlap as f64;
                    var_b /= overlap as f64;
                    cov /= overlap as f64;

                    if var_a < 1e-6 || var_b < 1e-6 {
                        continue;
                    }
                    if var_a > 0.15 && var_b > 0.15 {
                        has_strong_channel = true;
                    }
                    let denom = (var_a * var_b).sqrt();
                    if denom > 1e-9 {
                        corr_sum += (cov / denom).clamp(-1.0, 1.0);
                        active_channels += 1;
                    }
                }

                if active_channels == 0 || !has_strong_channel {
                    return None;
                }
                Some((corr_sum / (active_channels as f64), active_channels))
            };

            let eval_subrange =
                |lo: usize, hi: usize, fixed_lag: Option<usize>| -> Option<(usize, f64)> {
                    let len = hi.saturating_sub(lo);
                    if len < 24 {
                        return None;
                    }
                    let max_lag = len.min(72) / 2;
                    if max_lag < 3 {
                        return None;
                    }

                    let check_lag = |lag: usize| -> Option<f64> {
                        if lag < 3 || lag > max_lag {
                            return None;
                        }
                        let (corr, active_channels) = autocorr_slice(lo, hi, lag)?;
                        if corr < 0.85 {
                            return None;
                        }
                        let overlap = len - lag;
                        // Для одноканальной активности (только мышь без кликов/клавиш) не разрешаем
                        // укороченное перекрытие 12..17 слотов.
                        let min_overlap_ok = if active_channels == 1 {
                            overlap >= 18
                        } else {
                            overlap >= 18 || (overlap >= 12 && corr >= 0.90)
                        };
                        if !min_overlap_ok {
                            return None;
                        }
                        let prev_corr = autocorr_slice(lo, hi, lag - 1).map_or(0.0, |(c, _)| c);
                        if corr - prev_corr < 0.15 {
                            return None;
                        }
                        if lag < max_lag {
                            let next_corr = autocorr_slice(lo, hi, lag + 1).map_or(0.0, |(c, _)| c);
                            if corr - next_corr < 0.15 {
                                return None;
                            }
                        }

                        // Cycle richness guard: require at least 3 distinct quantized non-zero shapes in the first cycle
                        // so uniform/binary typing rhythms do not trigger false positives.
                        let shapes: HashSet<(u64, u64, u64)> = raw[lo..lo + lag]
                            .iter()
                            .enumerate()
                            .filter(|(idx, _)| active[lo + *idx])
                            .map(|(_, c)| (c[0] / 5, c[1], c[2] / 10))
                            .collect();
                        if shapes.len() < 3 {
                            return None;
                        }
                        Some(corr)
                    };

                    if let Some(lag) = fixed_lag {
                        return check_lag(lag).map(|corr| (lag, corr));
                    }

                    let mut best: Option<(usize, f64)> = None;
                    for lag in 3..=max_lag {
                        let Some(corr) = check_lag(lag) else {
                            continue;
                        };
                        if best.is_none_or(|(_, best_corr)| corr > best_corr) {
                            best = Some((lag, corr));
                        }
                    }
                    best
                };

            let mut windows: Vec<(usize, usize)> = Vec::new();
            if n <= 36 {
                windows.push((0, n));
            } else {
                let mut add_sliding = |win_len: usize, step: usize| {
                    if win_len > n {
                        return;
                    }
                    let mut start = 0;
                    while start + win_len <= n {
                        windows.push((start, start + win_len));
                        start += step;
                    }
                    let tail = (n - win_len, n);
                    if windows.last().copied() != Some(tail) {
                        windows.push(tail);
                    }
                };
                add_sliding(24, 6);
                add_sliding(36, 6);
                if n >= 48 {
                    add_sliding(72.min(n), 12);
                }
            }

            for (w_lo, w_hi) in windows {
                let Some((best_lag, initial_corr)) = eval_subrange(w_lo, w_hi, None) else {
                    continue;
                };

                let mut sub_lo = w_lo;
                let mut sub_hi = w_hi;
                let mut curr_corr = initial_corr;
                let min_len = (2 * best_lag).max(24);

                while sub_lo < sub_hi && !active[sub_lo] {
                    sub_lo += 1;
                }
                while sub_hi > sub_lo && !active[sub_hi - 1] {
                    sub_hi -= 1;
                }

                // Подрезаем несовпадающие края, пока это строго улучшает корреляцию на выбранном лаге.
                loop {
                    let mut trimmed = false;
                    if sub_hi.saturating_sub(sub_lo) > min_len
                        && let Some((_, c)) = eval_subrange(sub_lo + 1, sub_hi, Some(best_lag))
                        && c > curr_corr + 1e-6
                    {
                        sub_lo += 1;
                        curr_corr = c;
                        trimmed = true;
                    }
                    if sub_hi.saturating_sub(sub_lo) > min_len
                        && let Some((_, c)) = eval_subrange(sub_lo, sub_hi - 1, Some(best_lag))
                        && c > curr_corr + 1e-6
                    {
                        sub_hi -= 1;
                        curr_corr = c;
                        trimmed = true;
                    }
                    if !trimmed {
                        break;
                    }
                }

                while sub_lo < sub_hi && !active[sub_lo] {
                    sub_lo += 1;
                }
                while sub_hi > sub_lo && !active[sub_hi - 1] {
                    sub_hi -= 1;
                }
                if sub_lo >= sub_hi {
                    continue;
                }

                let mut ev_start: Option<OffsetDateTime> = None;
                let mut ev_end: Option<OffsetDateTime> = None;
                for item in &slot_bounds[sub_lo..sub_hi] {
                    if let Some((s, e)) = *item {
                        ev_start = Some(ev_start.map_or(s, |cur| cur.min(s)));
                        ev_end = Some(ev_end.map_or(e, |cur| cur.max(e)));
                    }
                }
                let (Some(start), Some(end)) = (ev_start, ev_end) else {
                    continue;
                };
                if !seen_spans.insert((start, end, best_lag)) {
                    continue;
                }

                let strength = 0.45 + 0.55 * linear_ramp(curr_corr, 0.85, 0.97);
                let sub_len = sub_hi - sub_lo;
                let cycles = sub_len.saturating_sub(best_lag) as f64 / (best_lag as f64);
                let duration_factor = 0.65 + 0.35 * linear_ramp(cycles, 1.5, 3.0);
                let evidence = self.config.cap_cyclic_replay * strength * duration_factor;
                if let Some(iv) = self.build_evidence(
                    start,
                    end,
                    "cyclic_replay_pattern",
                    format!(
                        "Repeating input sequence detected (period ~{} s, correlation={curr_corr:.2}): possible looped macro or recorded replay",
                        best_lag * 10
                    ),
                    evidence,
                ) {
                    flags.push(iv);
                }
            }
        }

        flags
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

        assert!(
            verdict.human_confidence < 0.50,
            "expected drop for uniform synthetic motion, got {}",
            verdict.human_confidence
        );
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

    #[test]
    fn flags_noisy_jittered_jiggler_in_mixed_shift() {
        let mut buckets = Vec::new();
        // Сначала живая работа человека (8 бакетов)
        for i in 0..8 {
            buckets.push(InputBucket {
                occurred_at: ts(1000 + i * 10),
                duration: Duration::from_secs(10),
                keypress_count: 25 + (i as u64 % 4) * 5,
                mouse_click_count: (i as u64) % 2,
                mouse_move_count: 15 + (i as u64 % 3) * 10,
                kinematics: None,
            });
        }
        // Затем микро-джиггер с джиттером интервала (60с ± 10с) и малым шумом движений (2..4)
        let mut t = 1150;
        let offsets = [52, 68, 55, 64, 58, 63];
        for (idx, dt) in offsets.into_iter().enumerate() {
            t += dt;
            buckets.push(InputBucket {
                occurred_at: ts(t),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 2 + (idx as u64 % 3),
                kinematics: None,
            });
        }

        let verdict = BucketCadenceDetector::default()
            .evaluate(&[make_segment(buckets)])
            .expect("verdict must be produced");

        assert!(
            verdict.human_confidence < 0.85,
            "expected continuous drop for jittered jiggler, got {}",
            verdict.human_confidence
        );
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "periodic_mouse_jiggler")
        );
    }

    #[test]
    fn flags_noisy_smooth_wander_with_occasional_click() {
        let mut buckets = Vec::new();
        for i in 0..14 {
            let is_click = i == 7;
            buckets.push(InputBucket {
                occurred_at: ts(1000 + i * 10),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: u64::from(is_click),
                mouse_move_count: 30 + ((i * 7) % 15) as u64, // шумная плотность (CV ~ 0.12-0.25)
                kinematics: None,
            });
        }

        let verdict = BucketCadenceDetector::default()
            .evaluate(&[make_segment(buckets)])
            .expect("verdict must be produced");

        assert!(
            verdict.human_confidence < 0.65,
            "expected continuous drop for uniform motion, got {}",
            verdict.human_confidence
        );
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "uniform_synthetic_motion")
        );
    }

    #[test]
    fn does_not_flag_reading_pauses_between_active_typing_as_jiggler() {
        // Раз в минуту человек на 10с отрывается от печати, чтобы почитать код и чуть сдвинуть мышь,
        // а между этими моментами активно печатает.
        let mut buckets = Vec::new();
        for cycle in 0..6 {
            let base = 1000 + cycle * 60;
            buckets.push(InputBucket {
                occurred_at: ts(base),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 8,
                kinematics: None,
            });
            for k in 1..=3 {
                buckets.push(InputBucket {
                    occurred_at: ts(base + k * 10),
                    duration: Duration::from_secs(10),
                    keypress_count: 35,
                    mouse_click_count: 1,
                    mouse_move_count: 10,
                    kinematics: None,
                });
            }
        }

        let verdict = BucketCadenceDetector::default()
            .evaluate(&[make_segment(buckets)])
            .expect("verdict must be produced");

        assert_eq!(verdict.human_confidence, 1.0);
        assert!(verdict.flags.is_empty());
    }

    #[test]
    fn does_not_merge_sparse_mouse_buckets_across_long_gaps_as_continuous_run() {
        // Разрозненные бакеты с шагом 60 секунд не должны склеиваться в непрерывную серию smooth_wander
        let buckets: Vec<InputBucket> = (0..14)
            .map(|i| InputBucket {
                occurred_at: ts(1000 + i * 60),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 18,
                kinematics: None,
            })
            .collect();

        let verdict = BucketCadenceDetector::default()
            .evaluate(&[make_segment(buckets)])
            .expect("verdict must be produced");

        assert!(
            !verdict
                .flags
                .iter()
                .any(|f| f.code == "uniform_synthetic_motion")
        );
    }

    #[test]
    fn periodic_jiggler_respects_real_input_at_window_boundaries() {
        let jiggler_buckets = |extra: Option<i64>| {
            let mut buckets: Vec<InputBucket> = (0..5)
                .map(|i| InputBucket {
                    occurred_at: ts(1000 + i * 60),
                    duration: Duration::from_secs(10),
                    keypress_count: 0,
                    mouse_click_count: 0,
                    mouse_move_count: 5,
                    kinematics: None,
                })
                .collect();
            if let Some(t) = extra {
                buckets.push(InputBucket {
                    occurred_at: ts(t),
                    duration: Duration::from_secs(10),
                    keypress_count: 1,
                    mouse_click_count: 0,
                    mouse_move_count: 0,
                    kinematics: None,
                });
                buckets.sort_by_key(|b| b.occurred_at);
            }
            buckets
        };

        // Outside the [1000, 1240] pulse window => still flagged as jiggler.
        let outside = BucketCadenceDetector::default()
            .evaluate(&[make_segment(jiggler_buckets(Some(999)))])
            .unwrap();
        assert!(
            outside
                .flags
                .iter()
                .any(|f| f.code == "periodic_mouse_jiggler")
        );

        // At exact start, middle, and exact end of [1000, 1240] => suppressed.
        for t in [1000, 1120, 1240] {
            let verdict = BucketCadenceDetector::default()
                .evaluate(&[make_segment(jiggler_buckets(Some(t)))])
                .unwrap();
            assert!(
                !verdict
                    .flags
                    .iter()
                    .any(|f| f.code == "periodic_mouse_jiggler"),
                "expected jiggler suppressed for real input at t={t}"
            );
        }
    }

    #[test]
    fn flags_busymonkey_smooth_wander_with_wait_gaps() {
        let mut buckets = Vec::new();
        let mut t = 1000;
        let moves = [
            22, 48, 35, 80, 19, 64, 52, 27, 73, 41, 33, 88, 16, 59, 44, 71, 29, 63, 38, 67, 45, 76,
            24, 58, 49, 69, 31, 61, 42, 55,
        ];
        for (i, &mv) in moves.iter().enumerate() {
            // Insert 35-45s Wait gaps mid-run
            if i == 5 || i == 18 {
                t += 40;
            } else if i == 11 || i == 24 {
                t += 45;
            } else if i > 0 {
                t += 10;
            }
            buckets.push(InputBucket {
                occurred_at: ts(t),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: mv,
                kinematics: None,
            });
        }

        let verdict = BucketCadenceDetector::default()
            .evaluate(&[make_segment(buckets)])
            .expect("verdict must be produced");

        // Изолированный mouse-only ограничен слабым уровнем свидетельства (cap = 0.30 -> H >= 0.70).
        assert!(
            verdict.human_confidence >= 0.70 && verdict.human_confidence < 0.85,
            "expected weak-tier drop in [0.70, 0.85), got {}",
            verdict.human_confidence
        );
        let flag = verdict
            .flags
            .iter()
            .find(|f| f.code == "sustained_mouse_only_no_keyboard")
            .expect("expected sustained_mouse_only_no_keyboard flag");
        assert_eq!(flag.start, ts(990));
        assert_eq!(flag.end, ts(t));
    }

    #[test]
    fn flags_cyclic_recorded_replay_with_clicks_and_keyboard() {
        // 60s (6-bucket) recorded template repeated 4 times with slight +/-10% jitter
        let template = [
            (42_u64, 0_u64, 10_u64),
            (0, 2, 120),
            (18, 1, 55),
            (0, 0, 2),
            (65, 0, 32),
            (5, 3, 95),
        ];
        let mut buckets = Vec::new();
        for cycle in 0..4 {
            for (step, &(k, c, m)) in template.iter().enumerate() {
                let jitter = if cycle % 2 == 0 { 1.0 } else { 0.92 };
                buckets.push(InputBucket {
                    occurred_at: ts(1000 + (cycle * 6 + step) as i64 * 10),
                    duration: Duration::from_secs(10),
                    keypress_count: (k as f64 * jitter).round() as u64,
                    mouse_click_count: c,
                    mouse_move_count: (m as f64 * jitter).round() as u64,
                    kinematics: None,
                });
            }
        }

        let verdict = BucketCadenceDetector::default()
            .evaluate(&[make_segment(buckets)])
            .expect("verdict must be produced");

        assert!(
            verdict.human_confidence < 0.45,
            "expected low confidence for cyclic replay, got {}",
            verdict.human_confidence
        );
        assert!(
            verdict
                .flags
                .iter()
                .any(|f| f.code == "cyclic_replay_pattern")
        );
    }

    #[test]
    fn does_not_flag_varied_human_multiminute_session_as_cyclic_replay() {
        let pattern: [(u64, u64, u64); 30] = [
            (35, 1, 28),
            (52, 0, 4),
            (48, 0, 0),
            (12, 2, 90),
            (0, 1, 15),
            (64, 0, 18),
            (41, 0, 6),
            (0, 3, 140),
            (8, 1, 52),
            (29, 0, 12),
            (73, 0, 3),
            (5, 2, 77),
            (0, 0, 20),
            (14, 1, 61),
            (88, 0, 5),
            (59, 0, 9),
            (0, 4, 185),
            (22, 1, 44),
            (39, 0, 16),
            (0, 1, 31),
            (61, 0, 7),
            (47, 1, 23),
            (0, 2, 112),
            (9, 0, 49),
            (77, 0, 2),
            (31, 1, 38),
            (0, 0, 8),
            (19, 2, 83),
            (54, 0, 11),
            (26, 1, 45),
        ];
        let buckets: Vec<InputBucket> = pattern
            .iter()
            .enumerate()
            .map(|(i, &(k, c, m))| InputBucket {
                occurred_at: ts(1000 + (i as i64) * 10),
                duration: Duration::from_secs(10),
                keypress_count: k,
                mouse_click_count: c,
                mouse_move_count: m,
                kinematics: None,
            })
            .collect();

        let verdict = BucketCadenceDetector::default()
            .evaluate(&[make_segment(buckets)])
            .expect("verdict must be produced");

        assert_eq!(verdict.human_confidence, 1.0);
        assert!(verdict.flags.is_empty());
    }

    #[test]
    fn does_not_flag_sparse_pdf_reading_nudges_as_sustained_mouse_only() {
        // 18 редких движений мыши раз в 40–60 секунд при чтении PDF:
        // density ~ 0.20 < 0.45 -> не должно помечаться как sustained_mouse_only_no_keyboard.
        let mut buckets = Vec::new();
        let mut t = 1000_i64;
        for i in 0..18 {
            if i > 0 {
                t += if i % 2 == 0 { 40 } else { 60 };
            }
            buckets.push(InputBucket {
                occurred_at: ts(t),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 18,
                kinematics: None,
            });
        }

        let verdict = BucketCadenceDetector::default()
            .evaluate(&[make_segment(buckets)])
            .expect("verdict must be produced");

        assert!(
            !verdict
                .flags
                .iter()
                .any(|f| f.code == "sustained_mouse_only_no_keyboard")
        );
    }

    #[test]
    fn localizes_cyclic_replay_inside_longer_human_shift() {
        // 10 минут живой работы (60 бакетов) + 4 минуты (24 бакета) зацикленного реплея + 10 минут живой работы.
        let mut buckets = Vec::new();
        let mut t = 1000_i64;
        let human_pattern: [(u64, u64, u64); 10] = [
            (35, 1, 28),
            (52, 0, 4),
            (12, 2, 90),
            (0, 1, 15),
            (64, 0, 18),
            (41, 0, 6),
            (8, 1, 52),
            (29, 0, 12),
            (73, 0, 3),
            (5, 2, 77),
        ];

        for i in 0..60 {
            let (k, c, m) = human_pattern[i % human_pattern.len()];
            let vary = (i as u64 * 7) % 19;
            buckets.push(InputBucket {
                occurred_at: ts(t),
                duration: Duration::from_secs(10),
                keypress_count: k + vary,
                mouse_click_count: c + u64::from(i % 5 == 0),
                mouse_move_count: m + vary * 3,
                kinematics: None,
            });
            t += 10;
        }

        let replay_start = ts(t - 10);
        let template = [
            (42_u64, 0_u64, 10_u64),
            (0, 2, 120),
            (18, 1, 55),
            (0, 0, 2),
            (65, 0, 32),
            (5, 3, 95),
        ];
        for cycle in 0..4 {
            for &(k, c, m) in &template {
                let jitter = if cycle % 2 == 0 { 1.0 } else { 0.96 };
                buckets.push(InputBucket {
                    occurred_at: ts(t),
                    duration: Duration::from_secs(10),
                    keypress_count: (k as f64 * jitter).round() as u64,
                    mouse_click_count: c,
                    mouse_move_count: (m as f64 * jitter).round() as u64,
                    kinematics: None,
                });
                t += 10;
            }
        }
        let replay_end = ts(t - 10);

        for i in 0..60 {
            let (k, c, m) = human_pattern[(i + 3) % human_pattern.len()];
            let vary = (i as u64 * 11) % 23;
            buckets.push(InputBucket {
                occurred_at: ts(t),
                duration: Duration::from_secs(10),
                keypress_count: k + vary,
                mouse_click_count: c + u64::from(i % 4 == 1),
                mouse_move_count: m + vary * 2,
                kinematics: None,
            });
            t += 10;
        }

        let verdict = BucketCadenceDetector::default()
            .evaluate(&[make_segment(buckets)])
            .expect("verdict must be produced");

        let flag = verdict
            .flags
            .iter()
            .find(|f| f.code == "cyclic_replay_pattern")
            .expect("expected cyclic_replay_pattern inside longer shift");
        assert!(
            flag.start >= replay_start - time::Duration::seconds(60),
            "replay flag started too early: {:?} vs replay_start={:?}",
            flag.start,
            replay_start
        );
        assert!(
            flag.end <= replay_end + time::Duration::seconds(60),
            "replay flag ended too late: {:?} vs replay_end={:?}",
            flag.end,
            replay_end
        );
    }

    #[test]
    fn does_not_bridge_cadence_detectors_across_idle() {
        let idle_seg = |s: i64, e: i64| ActivitySegment {
            start: ts(s),
            end: ts(e),
            is_idle: true,
            context: None,
            category: ActivityCategory::Uncategorized,
            buckets: Vec::new(),
        };
        let active_seg = |s: i64, e: i64, buckets: Vec<InputBucket>| ActivitySegment {
            start: ts(s),
            end: ts(e),
            is_idle: false,
            context: None,
            category: ActivityCategory::DeepWork { project: None },
            buckets,
        };
        let det = BucketCadenceDetector::default();

        // 1. sustained_mouse_only_no_keyboard: 10 + 10 across a 30s Idle.
        let mo_a: Vec<InputBucket> = (0..10)
            .map(|i| InputBucket {
                occurred_at: ts(10 + i * 10),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 45,
                kinematics: None,
            })
            .collect();
        let mo_b: Vec<InputBucket> = (0..10)
            .map(|i| InputBucket {
                occurred_at: ts(140 + i * 10),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 45,
                kinematics: None,
            })
            .collect();
        let mo_v = det
            .evaluate(&[
                active_seg(0, 100, mo_a),
                idle_seg(100, 130),
                active_seg(130, 230, mo_b),
            ])
            .expect("verdict must exist");
        assert!(
            !mo_v
                .flags
                .iter()
                .any(|f| f.code == "sustained_mouse_only_no_keyboard")
        );

        // 2. uniform_synthetic_motion: 8 + 8 across a 10s Idle.
        let um_a: Vec<InputBucket> = (0..8)
            .map(|i| InputBucket {
                occurred_at: ts(10 + i * 10),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 40,
                kinematics: None,
            })
            .collect();
        let um_b: Vec<InputBucket> = (0..8)
            .map(|i| InputBucket {
                occurred_at: ts(100 + i * 10),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 40,
                kinematics: None,
            })
            .collect();
        let um_v = det
            .evaluate(&[
                active_seg(0, 80, um_a),
                idle_seg(80, 90),
                active_seg(90, 170, um_b),
            ])
            .expect("verdict must exist");
        assert!(
            !um_v
                .flags
                .iter()
                .any(|f| f.code == "uniform_synthetic_motion")
        );

        // 3. periodic_mouse_jiggler: 3 + 3 across a 60s Idle.
        let j_a: Vec<InputBucket> = (0..3)
            .map(|i| InputBucket {
                occurred_at: ts(10 + i * 60),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 4,
                kinematics: None,
            })
            .collect();
        let j_b: Vec<InputBucket> = (0..3)
            .map(|i| InputBucket {
                occurred_at: ts(190 + i * 60),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 4,
                kinematics: None,
            })
            .collect();
        let j_v = det.evaluate(&[
            active_seg(0, 130, j_a),
            idle_seg(130, 180),
            active_seg(180, 310, j_b),
        ]);
        assert!(
            j_v.is_none()
                || !j_v
                    .unwrap()
                    .flags
                    .iter()
                    .any(|f| f.code == "periodic_mouse_jiggler")
        );

        // 4. cyclic_replay_pattern: 12 + 12 across a 30s Idle.
        let template = [
            (42_u64, 0_u64, 10_u64),
            (0, 2, 120),
            (18, 1, 55),
            (0, 0, 2),
            (65, 0, 32),
            (5, 3, 95),
        ];
        let cr_a: Vec<InputBucket> = (0..12)
            .map(|i| {
                let (k, c, m) = template[i % 6];
                InputBucket {
                    occurred_at: ts(10 + i as i64 * 10),
                    duration: Duration::from_secs(10),
                    keypress_count: k,
                    mouse_click_count: c,
                    mouse_move_count: m,
                    kinematics: None,
                }
            })
            .collect();
        let cr_b: Vec<InputBucket> = (0..12)
            .map(|i| {
                let (k, c, m) = template[i % 6];
                InputBucket {
                    occurred_at: ts(160 + i as i64 * 10),
                    duration: Duration::from_secs(10),
                    keypress_count: k,
                    mouse_click_count: c,
                    mouse_move_count: m,
                    kinematics: None,
                }
            })
            .collect();
        let cr_v = det
            .evaluate(&[
                active_seg(0, 120, cr_a),
                idle_seg(120, 150),
                active_seg(150, 270, cr_b),
            ])
            .expect("verdict must exist");
        assert!(!cr_v.flags.iter().any(|f| f.code == "cyclic_replay_pattern"));
    }

    #[test]
    fn returns_none_when_idle_splits_buckets_below_minimum_run() {
        let mk = |t: i64| InputBucket {
            occurred_at: ts(t),
            duration: Duration::from_secs(10),
            keypress_count: 15,
            mouse_click_count: 1,
            mouse_move_count: 20,
            kinematics: None,
        };
        let segs = vec![
            ActivitySegment {
                start: ts(0),
                end: ts(30),
                is_idle: false,
                context: None,
                category: ActivityCategory::DeepWork { project: None },
                buckets: vec![mk(10), mk(20), mk(30)],
            },
            ActivitySegment {
                start: ts(30),
                end: ts(60),
                is_idle: true,
                context: None,
                category: ActivityCategory::Uncategorized,
                buckets: Vec::new(),
            },
            ActivitySegment {
                start: ts(60),
                end: ts(90),
                is_idle: false,
                context: None,
                category: ActivityCategory::DeepWork { project: None },
                buckets: vec![mk(70), mk(80), mk(90)],
            },
        ];
        assert!(BucketCadenceDetector::default().evaluate(&segs).is_none());
    }

    #[test]
    fn cadence_flag_boundaries_match_unified_input_bucket_bounds() {
        let det = BucketCadenceDetector::default();

        // periodic_mouse_jiggler: occurred_at = 1010, 1070, ..., 1310 (dur=10s) -> [1000, 1310).
        let j_buckets: Vec<InputBucket> = (0..6)
            .map(|i| InputBucket {
                occurred_at: ts(1010 + i * 60),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 3,
                kinematics: None,
            })
            .collect();
        let j_v = det.evaluate(&[make_segment(j_buckets)]).unwrap();
        let j_flag = j_v
            .flags
            .iter()
            .find(|f| f.code == "periodic_mouse_jiggler")
            .unwrap();
        assert_eq!((j_flag.start, j_flag.end), (ts(1000), ts(1310)));

        // uniform_synthetic_motion & sustained_mouse_only_no_keyboard:
        // occurred_at = 1010..=1160 (16 buckets, dur=10s) -> [1000, 1160).
        let u_buckets: Vec<InputBucket> = (0..16)
            .map(|i| InputBucket {
                occurred_at: ts(1010 + i * 10),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 40,
                kinematics: None,
            })
            .collect();
        let u_v = det.evaluate(&[make_segment(u_buckets)]).unwrap();
        let u_flag = u_v
            .flags
            .iter()
            .find(|f| f.code == "uniform_synthetic_motion")
            .unwrap();
        assert_eq!((u_flag.start, u_flag.end), (ts(1000), ts(1160)));
        let s_flag = u_v
            .flags
            .iter()
            .find(|f| f.code == "sustained_mouse_only_no_keyboard")
            .unwrap();
        assert_eq!((s_flag.start, s_flag.end), (ts(1000), ts(1160)));

        // cyclic_replay_pattern: 24 buckets, occurred_at = 1010..=1240 (dur=10s) -> [1000, 1240).
        let template = [
            (42_u64, 0_u64, 10_u64),
            (0, 2, 120),
            (18, 1, 55),
            (0, 0, 2),
            (65, 0, 32),
            (5, 3, 95),
        ];
        let c_buckets: Vec<InputBucket> = (0..24)
            .map(|i| {
                let (k, c, m) = template[i % 6];
                InputBucket {
                    occurred_at: ts(1010 + i as i64 * 10),
                    duration: Duration::from_secs(10),
                    keypress_count: k,
                    mouse_click_count: c,
                    mouse_move_count: m,
                    kinematics: None,
                }
            })
            .collect();
        let c_v = det.evaluate(&[make_segment(c_buckets)]).unwrap();
        let c_flag = c_v
            .flags
            .iter()
            .find(|f| f.code == "cyclic_replay_pattern")
            .unwrap();
        assert_eq!((c_flag.start, c_flag.end), (ts(1000), ts(1240)));
    }

    #[test]
    fn caps_isolated_irregular_mouse_only_reading_as_weak_evidence() {
        // 3 минуты непрерывного, но нерегулярного движения мыши без кликов и клавиш.
        let moves = [
            12_u64, 95, 22, 110, 8, 74, 15, 102, 19, 88, 7, 65, 28, 118, 14, 91, 25, 79,
        ];
        let buckets: Vec<InputBucket> = moves
            .iter()
            .enumerate()
            .map(|(i, &mv)| InputBucket {
                occurred_at: ts(1010 + i as i64 * 10),
                duration: Duration::from_secs(10),
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: mv,
                kinematics: None,
            })
            .collect();
        let verdict = BucketCadenceDetector::default()
            .evaluate(&[make_segment(buckets)])
            .expect("verdict must be produced");
        assert!(
            verdict.human_confidence >= 0.70,
            "expected isolated mouse-only reading to stay >= 0.70, got {}",
            verdict.human_confidence
        );
    }
}
