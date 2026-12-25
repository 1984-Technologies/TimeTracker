use std::collections::{BTreeSet, HashMap};

use time::{Duration, OffsetDateTime};

use super::{
    detectors::evidence::{self, ConfidenceConfig},
    model::{
        ActivityCategory, ActivitySegment, ConfidenceTimelinePoint, DetectorVerdict,
        DistributionPoint, HumanConfidenceDistribution, InputBucket, KinematicDistributionBucket,
        KinematicDistributions, KinematicFeatures, ProjectTimeDistribution, TaskTimeDistribution,
    },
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

    let anchors_monotonic = anchors
        .windows(2)
        .all(|w| w[0].start <= w[1].start && w[0].end <= w[1].end);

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

                let (prev_anchor, next_anchor) = if anchors_monotonic {
                    let prev_idx = anchors.partition_point(|a| a.end <= seg.start);
                    let next_idx = anchors.partition_point(|a| a.start < seg.end);
                    (
                        prev_idx.checked_sub(1).map(|i| &anchors[i]),
                        anchors.get(next_idx),
                    )
                } else {
                    (
                        anchors.iter().rfind(|a| a.end <= seg.start),
                        anchors.iter().find(|a| a.start >= seg.end),
                    )
                };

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
            let s = summarize_time_distribution(
                stats.direct_ms,
                stats.expected_ms,
                stats.variance_ms2,
                active_f,
            );

            Some(ProjectTimeDistribution {
                project: name,
                direct_duration_ms: s.direct_duration_ms,
                expected_duration_ms: s.expected_duration_ms,
                std_dev_ms: s.std_dev_ms,
                p10_duration_ms: s.p10_duration_ms,
                p50_duration_ms: s.p50_duration_ms,
                p90_duration_ms: s.p90_duration_ms,
                expected_share: s.expected_share,
                p10_share: s.p10_share,
                p90_share: s.p90_share,
                share_distribution: s.share_distribution,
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

#[derive(Clone, Debug)]
struct TaskAnchorInfo {
    start: OffsetDateTime,
    end: OffsetDateTime,
    task_key: String,
    project_key: Option<String>,
    confidence: f64,
}

#[derive(Clone, Debug)]
struct ExtractedTask {
    task: String,
    project: Option<String>,
    source_kind: &'static str,
    confidence: f64,
}

/// Вычисляет вероятностное распределение времени по конкретным задачам (тикеты, PR/issue, файлы).
pub fn compute_task_distributions(
    segments: &[ActivitySegment],
    active_work_ms: u64,
) -> Vec<TaskTimeDistribution> {
    if active_work_ms == 0 {
        return Vec::new();
    }

    let mut task_meta: HashMap<String, (String, Option<String>, &'static str)> = HashMap::new();
    let mut anchors: Vec<TaskAnchorInfo> = Vec::new();
    let mut seg_tasks: Vec<Option<String>> = vec![None; segments.len()];

    for (idx, seg) in segments.iter().enumerate() {
        if let Some(extracted) = extract_task_anchor(seg) {
            let key = extracted.task.to_ascii_lowercase();
            let proj_key = extracted.project.as_ref().map(|p| p.to_ascii_lowercase());
            task_meta.entry(key.clone()).or_insert_with(|| {
                (
                    extracted.task.clone(),
                    extracted.project.clone(),
                    extracted.source_kind,
                )
            });
            anchors.push(TaskAnchorInfo {
                start: seg.start,
                end: seg.end,
                task_key: key.clone(),
                project_key: proj_key,
                confidence: extracted.confidence,
            });
            seg_tasks[idx] = Some(key);
        }
    }

    if anchors.is_empty() {
        return Vec::new();
    }

    let anchors_monotonic = anchors
        .windows(2)
        .all(|w| w[0].start <= w[1].start && w[0].end <= w[1].end);

    #[derive(Default)]
    struct TaskAcc {
        direct_ms: f64,
        expected_ms: f64,
        variance_ms2: f64,
    }

    let mut acc: HashMap<String, TaskAcc> = HashMap::new();
    for key in task_meta.keys() {
        acc.insert(key.clone(), TaskAcc::default());
    }

    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_idle {
            continue;
        }
        let d_ms = seg.duration().as_secs_f64() * 1000.0;
        if d_ms <= 0.0 {
            continue;
        }

        if let Some(task_key) = &seg_tasks[idx] {
            if let Some(entry) = acc.get_mut(task_key) {
                entry.direct_ms += d_ms;
                entry.expected_ms += d_ms;
            }
            continue;
        }

        let w0 = match &seg.category {
            ActivityCategory::Communication | ActivityCategory::Distraction => continue,
            ActivityCategory::DeepWork { .. } => 0.25,
            ActivityCategory::Uncategorized => 0.65,
        };

        let seg_project_key = match &seg.category {
            ActivityCategory::DeepWork {
                project: Some(name),
            } => Some(name.to_ascii_lowercase()),
            _ => None,
        };

        let (prev_anchor, next_anchor) = if anchors_monotonic {
            let prev_idx = anchors.partition_point(|a| a.end <= seg.start);
            let next_idx = anchors.partition_point(|a| a.start < seg.end);
            (
                prev_idx.checked_sub(1).map(|i| &anchors[i]),
                anchors.get(next_idx),
            )
        } else {
            (
                anchors.iter().rfind(|a| a.end <= seg.start),
                anchors.iter().find(|a| a.start >= seg.end),
            )
        };

        let mut weights: HashMap<&str, f64> = HashMap::new();
        for (anchor, dt) in [
            prev_anchor.map(|a| (a, (seg.start - a.end).as_seconds_f64().max(0.0))),
            next_anchor.map(|a| (a, (a.start - seg.end).as_seconds_f64().max(0.0))),
        ]
        .into_iter()
        .flatten()
        {
            let same_project_bonus = match (&seg_project_key, &anchor.project_key) {
                (Some(sp), Some(ap)) if sp == ap => 1.5,
                _ => 1.0,
            };
            let w = (-dt / ANCHOR_DECAY_SECONDS).exp() * anchor.confidence * same_project_bonus;
            *weights.entry(anchor.task_key.as_str()).or_insert(0.0) += w;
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

    let active_f = active_work_ms as f64;
    let mut results: Vec<TaskTimeDistribution> = acc
        .into_iter()
        .filter_map(|(key, stats)| {
            let (task, project, source_kind) = task_meta.get(&key)?.clone();
            let s = summarize_time_distribution(
                stats.direct_ms,
                stats.expected_ms,
                stats.variance_ms2,
                active_f,
            );

            let direct_sec = (s.direct_duration_ms as f64) / 1000.0;
            let growth = 1.0 - (-direct_sec / 600.0).exp();
            let task_confidence = if source_kind == "ticket" {
                0.92 + 0.07 * growth
            } else {
                0.78 + 0.17 * growth
            };

            Some(TaskTimeDistribution {
                task,
                project,
                source_kind: source_kind.to_owned(),
                direct_duration_ms: s.direct_duration_ms,
                expected_duration_ms: s.expected_duration_ms,
                std_dev_ms: s.std_dev_ms,
                p10_duration_ms: s.p10_duration_ms,
                p50_duration_ms: s.p50_duration_ms,
                p90_duration_ms: s.p90_duration_ms,
                expected_share: s.expected_share,
                p10_share: s.p10_share,
                p90_share: s.p90_share,
                task_confidence,
                share_distribution: s.share_distribution,
            })
        })
        .collect();

    results.sort_by(|a, b| {
        b.expected_duration_ms
            .cmp(&a.expected_duration_ms)
            .then_with(|| a.task.cmp(&b.task))
    });
    results.truncate(12);

    results
}

fn extract_task_anchor(seg: &ActivitySegment) -> Option<ExtractedTask> {
    if seg.is_idle
        || matches!(
            seg.category,
            ActivityCategory::Communication | ActivityCategory::Distraction
        )
    {
        return None;
    }

    let ctx = seg.context.as_ref()?;
    let project = match &seg.category {
        ActivityCategory::DeepWork { project } => project.clone(),
        _ => None,
    };

    let titles = [ctx.browser_title.as_deref(), ctx.window_title.as_deref()];

    // Приоритет 1: ключ трекера (TT-42) или issue/PR (#58)
    for title in titles.into_iter().flatten() {
        if let Some(ticket) = extract_ticket_key(title) {
            return Some(ExtractedTask {
                task: ticket,
                project,
                source_kind: "ticket",
                confidence: 0.95,
            });
        }
        if let Some(issue_num) = extract_hash_issue(title) {
            let task = match &project {
                Some(proj) => format!("{proj} {issue_num}"),
                None => issue_num,
            };
            return Some(ExtractedTask {
                task,
                project,
                source_kind: "ticket",
                confidence: 0.95,
            });
        }
    }

    // Приоритет 2: имя исходного файла или документа
    for title in [ctx.browser_title.as_deref(), ctx.window_title.as_deref()]
        .into_iter()
        .flatten()
    {
        if let Some(file_name) = extract_source_file_name(title) {
            let task = match &project {
                Some(proj) => format!("{proj}: {file_name}"),
                None => file_name,
            };
            return Some(ExtractedTask {
                task,
                project,
                source_kind: "source_file",
                confidence: 0.85,
            });
        }
    }

    None
}

fn extract_ticket_key(title: &str) -> Option<String> {
    const IGNORED_PREFIXES: &[&str] = &[
        "UTF", "SHA", "MD", "ISO", "HTTP", "HTTPS", "WIN", "X86", "AMD",
    ];
    let bytes = title.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let is_boundary_before = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if is_boundary_before && bytes[i].is_ascii_alphabetic() {
            let mut p_end = i + 1;
            while p_end < len && bytes[p_end].is_ascii_alphanumeric() && p_end - i < 10 {
                p_end += 1;
            }
            let prefix_len = p_end - i;
            if (2..=10).contains(&prefix_len) && p_end + 1 < len && bytes[p_end] == b'-' {
                let d_start = p_end + 1;
                let mut d_end = d_start;
                while d_end < len && bytes[d_end].is_ascii_digit() {
                    d_end += 1;
                }
                let digit_len = d_end - d_start;
                let is_boundary_after =
                    d_end == len || (!bytes[d_end].is_ascii_alphanumeric() && bytes[d_end] != b'-');
                if (1..=6).contains(&digit_len) && is_boundary_after {
                    let prefix = title[i..p_end].to_ascii_uppercase();
                    if !IGNORED_PREFIXES.contains(&prefix.as_str()) {
                        let digits = &title[d_start..d_end];
                        return Some(format!("{prefix}-{digits}"));
                    }
                }
            }
        }
        i += 1;
    }

    None
}

fn extract_hash_issue(title: &str) -> Option<String> {
    let bytes = title.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if bytes[i] == b'#' {
            let boundary_before = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let d_start = i + 1;
            let mut d_end = d_start;
            while d_end < len && bytes[d_end].is_ascii_digit() {
                d_end += 1;
            }
            let digit_len = d_end - d_start;
            let boundary_after = d_end == len || !bytes[d_end].is_ascii_alphanumeric();
            if boundary_before && (1..=6).contains(&digit_len) && boundary_after {
                return Some(format!("#{}", &title[d_start..d_end]));
            }
        }
        i += 1;
    }

    None
}

fn extract_source_file_name(title: &str) -> Option<String> {
    const CODE_EXTS: &[&str] = &[
        "rs", "ts", "tsx", "js", "jsx", "py", "go", "c", "cpp", "h", "hpp", "java", "kt", "toml",
        "json", "yaml", "yml", "md", "sql", "html", "css", "scss", "sh",
    ];

    for chunk in title.split(&['—', '–', '|', ' '][..]) {
        let cleaned = chunk
            .trim()
            .trim_start_matches("Commit:")
            .trim_matches(|c: char| {
                matches!(c, '(' | ')' | '[' | ']' | ':' | ',' | ';' | '"' | '\'')
            })
            .split('(')
            .next()
            .unwrap_or("")
            .trim();

        if cleaned.is_empty() || cleaned.contains('/') || cleaned.contains('\\') {
            continue;
        }
        if let Some((stem, ext)) = cleaned.rsplit_once('.')
            && !stem.is_empty()
            && CODE_EXTS.iter().any(|&e| ext.eq_ignore_ascii_case(e))
        {
            return Some(cleaned.to_owned());
        }
    }

    None
}

struct TimeDistributionSummary {
    direct_duration_ms: u64,
    expected_duration_ms: u64,
    std_dev_ms: u64,
    p10_duration_ms: u64,
    p50_duration_ms: u64,
    p90_duration_ms: u64,
    expected_share: f64,
    p10_share: f64,
    p90_share: f64,
    share_distribution: Vec<DistributionPoint>,
}

fn summarize_time_distribution(
    raw_direct_ms: f64,
    raw_expected_ms: f64,
    variance_ms2: f64,
    active_f: f64,
) -> TimeDistributionSummary {
    const Z10: f64 = -1.281_551_565_544_600_4;
    const Z90: f64 = 1.281_551_565_544_600_4;

    let direct_ms = raw_direct_ms.round().clamp(0.0, active_f);
    let mu = raw_expected_ms.clamp(direct_ms, active_f);
    let sigma = variance_ms2.max(0.0).sqrt();

    let p10 = (mu + Z10 * sigma).clamp(direct_ms, mu);
    let p50 = mu;
    let p90 = (mu + Z90 * sigma).clamp(mu, active_f);

    let expected_share = (mu / active_f).clamp(0.0, 1.0);
    let p10_share = (p10 / active_f).clamp(0.0, 1.0);
    let p90_share = (p90 / active_f).clamp(0.0, 1.0);

    let curve_sigma_s = (sigma / active_f).max(0.02 * expected_share).max(0.008);
    let share_distribution = build_normal_share_curve(expected_share, curve_sigma_s);

    TimeDistributionSummary {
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
    }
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
    let poly = ((((1.061_405_429 * t - 1.453_152_027) * t + 1.421_413_741) * t - 0.284_496_736)
        * t
        + 0.254_829_592)
        * t;
    sign * (1.0 - poly * (-ax * ax).exp())
}

fn normal_cdf(z: f64) -> f64 {
    0.5 * (1.0 + erf_approx(z / std::f64::consts::SQRT_2))
}

/// Строит временной ряд вероятности P(human | t) по окнам (60с / 300с / 900с)
/// со стандартным [`ConfidenceConfig`].
pub fn compute_confidence_timeline(
    segments: &[ActivitySegment],
    verdicts: &[DetectorVerdict],
    range_start: OffsetDateTime,
    range_end: OffsetDateTime,
) -> Vec<ConfidenceTimelinePoint> {
    compute_confidence_timeline_with_config(
        segments,
        verdicts,
        range_start,
        range_end,
        &ConfidenceConfig::default(),
    )
}

/// Строит временной ряд вероятности P(human | t) по окнам (60с / 300с / 900с)
/// напрямую из sweep-line [`evidence::evaluate_elementary_evidence`] с единым `config`.
///
/// При пустых `verdicts` (недостаток наблюдений) возвращает пустой ряд, чтобы график
/// не отображал ложные 100%, когда итоговый Confidence равен `None`.
/// Гарантирует согласованность с итоговой оценкой (`min_W H_chart(W) == overall_confidence`),
/// включая случаи браузерной телеметрии без `InputBucket`.
pub fn compute_confidence_timeline_with_config(
    segments: &[ActivitySegment],
    verdicts: &[DetectorVerdict],
    range_start: OffsetDateTime,
    range_end: OffsetDateTime,
    config: &ConfidenceConfig,
) -> Vec<ConfidenceTimelinePoint> {
    if range_start >= range_end || verdicts.is_empty() {
        return Vec::new();
    }

    let mut bucket_spans: Vec<(OffsetDateTime, OffsetDateTime)> = segments
        .iter()
        .filter(|seg| !seg.is_idle)
        .flat_map(|seg| seg.buckets.iter())
        .filter_map(|b| {
            let b_start = b.start();
            let b_end = b.end();
            (b_end > range_start && b_start < range_end)
                .then_some((b_start.max(range_start), b_end.min(range_end)))
        })
        .collect();
    bucket_spans.sort_unstable();

    let intervals = evidence::collect_verdict_evidence(verdicts);
    let elementary: Vec<evidence::ElementaryEvidence> =
        evidence::evaluate_elementary_evidence(&intervals, config)
            .into_iter()
            .filter_map(|mut e| {
                if e.end <= range_start || e.start >= range_end {
                    return None;
                }
                if e.start < range_start {
                    e.start = range_start;
                }
                if e.end > range_end {
                    e.end = range_end;
                }
                (e.end > e.start).then_some(e)
            })
            .collect();

    if bucket_spans.is_empty() && elementary.is_empty() {
        return Vec::new();
    }

    let first_bucket_ts = bucket_spans.first().map(|&(s, _)| s);
    let last_bucket_ts = bucket_spans.iter().map(|&(_, e)| e).max();

    let first_ts = match (first_bucket_ts, elementary.first()) {
        (Some(b), Some(e)) => b.min(e.start),
        (Some(b), None) => b,
        (None, Some(e)) => e.start,
        (None, None) => return Vec::new(),
    };
    let last_ts = match (last_bucket_ts, elementary.last()) {
        (Some(b), Some(e)) => b.max(e.end),
        (Some(b), None) => b,
        (None, Some(e)) => e.end,
        (None, None) => return Vec::new(),
    };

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

    let mut timeline = Vec::new();
    let mut win_start = aligned_start;
    let mut idx = bucket_spans.partition_point(|&(s, _)| s < aligned_start);

    while win_start < range_end && win_start <= last_ts {
        let win_end = (win_start + step).min(range_end);

        let start_idx = idx;
        while idx < bucket_spans.len() && bucket_spans[idx].0 < win_end {
            idx += 1;
        }
        let bucket_count = idx - start_idx;

        let mut max_evidence = 0.0_f64;
        let mut codes = BTreeSet::new();
        let mut has_elementary = false;
        for elem in &elementary {
            if elem.start < win_end && elem.end > win_start {
                has_elementary = true;
                if elem.evidence > max_evidence {
                    max_evidence = elem.evidence;
                }
                for code in &elem.flag_codes {
                    codes.insert(code.clone());
                }
            }
        }

        if bucket_count > 0 || has_elementary {
            let flag_codes: Vec<String> = codes.into_iter().collect();
            let human_probability = (1.0 - max_evidence).clamp(0.0, 1.0);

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

/// Строит апостериорное Beta(alpha, beta)-распределение уверенности, что активность принадлежит человеку.
///
/// Тонкая обёртка для совместимости; при наличии вердиктов используйте
/// [`compute_human_confidence_distribution_with_config`].
pub fn compute_human_confidence_distribution(
    segments: &[ActivitySegment],
    overall_confidence: Option<f64>,
) -> Option<HumanConfidenceDistribution> {
    compute_human_confidence_distribution_with_config(
        segments,
        &[],
        overall_confidence,
        &ConfidenceConfig::default(),
    )
}

/// Строит апостериорное Beta(alpha, beta)-распределение уверенности со стандартным [`ConfidenceConfig`].
pub fn compute_human_confidence_distribution_with_verdicts(
    segments: &[ActivitySegment],
    verdicts: &[DetectorVerdict],
    overall_confidence: Option<f64>,
) -> Option<HumanConfidenceDistribution> {
    compute_human_confidence_distribution_with_config(
        segments,
        verdicts,
        overall_confidence,
        &ConfidenceConfig::default(),
    )
}

/// Строит апостериорное Beta(alpha, beta)-распределение уверенности с единым `config`.
///
/// **Предварительная некалиброванная эвристика**: при наличии подозрительных эпизодов
/// эффективный размер выборки `n_eff` определяется числом бакетов внутри наиболее
/// убедительного эпизода (при равенстве максимумов выбирается эпизод с наибольшим
/// эффективным числом бакетов; при отсутствии бакетов внутри эпизода используется оценка
/// `ceil(duration_sec / 10)`). Это предотвращает искусственное сужение интервала
/// при добавлении часов обычной работы вокруг единственного подозрительного эпизода.
pub fn compute_human_confidence_distribution_with_config(
    segments: &[ActivitySegment],
    verdicts: &[DetectorVerdict],
    overall_confidence: Option<f64>,
    config: &ConfidenceConfig,
) -> Option<HumanConfidenceDistribution> {
    let conf = overall_confidence?.clamp(0.0, 1.0);
    let active_buckets: Vec<&InputBucket> = segments
        .iter()
        .filter(|seg| !seg.is_idle)
        .flat_map(|seg| seg.buckets.iter())
        .collect();

    let intervals = evidence::collect_verdict_evidence(verdicts);
    let elementary = evidence::evaluate_elementary_evidence(&intervals, config);

    let sample_buckets: usize = if elementary.is_empty() {
        if active_buckets.is_empty() {
            return None;
        }
        active_buckets.len()
    } else {
        let peaks = evidence::peak_episode_bounds(&intervals, &elementary, config);
        peaks
            .into_iter()
            .map(|(p_start, p_end)| {
                let count = active_buckets
                    .iter()
                    .filter(|b| b.start() < p_end && b.end() > p_start)
                    .count();
                if count > 0 {
                    count
                } else {
                    ((p_end - p_start).as_seconds_f64() / 10.0).ceil().max(1.0) as usize
                }
            })
            .max()
            .unwrap_or(0)
    };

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

    let mut asym = [0u32; 4];
    let mut tp = [0u32; 5];
    let mut straight = [0u32; 4];
    let mut hover = [0u32; 4];

    for (bucket, k) in &samples {
        let a_idx = if k.mean_velocity_asymmetry < 0.15 {
            0
        } else if k.mean_velocity_asymmetry < 0.46 {
            1
        } else if k.mean_velocity_asymmetry <= 0.54 {
            2
        } else {
            3
        };
        asym[a_idx] += 1;

        let t_idx = if k.mean_throughput_bps < 1.5 {
            0
        } else if k.mean_throughput_bps < 5.0 {
            1
        } else if k.mean_throughput_bps < 10.0 {
            2
        } else if k.mean_throughput_bps <= 25.0 {
            3
        } else {
            4
        };
        tp[t_idx] += 1;

        let s_idx = if k.mean_straightness_ratio < 1.005 {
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
            let h_idx = if k.mean_pre_click_hover_ms < 5.0 {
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
            bin("0.00–0.15", asym[0], false),
            bin("0.15–0.46", asym[1], true),
            bin("0.46–0.54", asym[2], false),
            bin("0.54–1.00", asym[3], false),
        ],
        throughput_bins: vec![
            bin("< 1.5", tp[0], false),
            bin("1.5–5.0", tp[1], true),
            bin("5.0–10.0", tp[2], true),
            bin("10.0–25.0", tp[3], true),
            bin("> 25.0", tp[4], false),
        ],
        straightness_bins: vec![
            bin("< 1.005", straight[0], false),
            bin("1.005–1.10", straight[1], true),
            bin("1.10–1.25", straight[2], true),
            bin("> 1.25", straight[3], false),
        ],
        hover_ms_bins: vec![
            bin("< 5 ms", hover[0], false),
            bin("5–50 ms", hover[1], true),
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
    use crate::analytics::{
        detectors::evidence::{EvidenceInterval, SignalFamily},
        model::{AnomalyFlag, WorkContext},
    };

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
                tab_observation: None,
                embedding_gemma_2: Default::default(),
                browser_title: None,
                browser_window_id: None,
                browser_tab_id: None,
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
            evidence_intervals: Vec::new(),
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
        assert!(
            bot_dist.p90 < 0.25,
            "expected p90 < 0.25, got {}",
            bot_dist.p90
        );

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
        assert_eq!(kin_dist.asymmetry_bins[2].count, 1);
        assert!(!kin_dist.asymmetry_bins[2].is_human_zone);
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
                occurred_at: session_start
                    + time::Duration::minutes(i)
                    + time::Duration::seconds(10),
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

        let clean_verdict = vec![DetectorVerdict {
            detector: "bucket_cadence_detector".to_owned(),
            human_confidence: 1.0,
            flags: Vec::new(),
            evidence_intervals: Vec::new(),
        }];
        let timeline =
            compute_confidence_timeline(&segments, &clean_verdict, range_start, range_end);
        assert_eq!(timeline.len(), 10);
        assert!(
            timeline
                .iter()
                .all(|pt| (pt.end - pt.start) <= time::Duration::seconds(60))
        );
    }

    #[test]
    fn extracts_ticket_and_file_tasks_and_attributes_adjacent_context() {
        let seg_ticket = ActivitySegment {
            start: ts(0),
            end: ts(120),
            is_idle: false,
            context: Some(WorkContext {
                app_id: "jetbrains-rustrover".to_owned(),
                window_title: Some("TimeTracker [feat/TT-42] – probabilistic.rs".to_owned()),
                browser_domain: None,
                tab_observation: None,
                embedding_gemma_2: Default::default(),
                browser_title: None,
                browser_window_id: None,
                browser_tab_id: None,
            }),
            category: ActivityCategory::DeepWork {
                project: Some("TimeTracker".to_owned()),
            },
            buckets: vec![],
        };

        let seg_terminal = ActivitySegment {
            start: ts(120),
            end: ts(220),
            is_idle: false,
            context: Some(WorkContext {
                app_id: "org.kde.konsole".to_owned(),
                window_title: Some("magus : zsh — Konsole".to_owned()),
                browser_domain: None,
                tab_observation: None,
                embedding_gemma_2: Default::default(),
                browser_title: None,
                browser_window_id: None,
                browser_tab_id: None,
            }),
            category: ActivityCategory::DeepWork { project: None },
            buckets: vec![],
        };

        let seg_pr = ActivitySegment {
            start: ts(220),
            end: ts(320),
            is_idle: false,
            context: Some(WorkContext {
                app_id: "org.mozilla.firefox".to_owned(),
                window_title: Some(
                    "PR #58 · 1984-technologies/TimeTracker — Mozilla Firefox".to_owned(),
                ),
                browser_domain: None,
                tab_observation: None,
                embedding_gemma_2: Default::default(),
                browser_title: None,
                browser_window_id: None,
                browser_tab_id: None,
            }),
            category: ActivityCategory::DeepWork {
                project: Some("TimeTracker".to_owned()),
            },
            buckets: vec![],
        };

        let seg_docs = ActivitySegment {
            start: ts(320),
            end: ts(420),
            is_idle: false,
            context: Some(WorkContext {
                app_id: "obsidian".to_owned(),
                window_title: Some("architecture.md — Docs".to_owned()),
                browser_domain: None,
                tab_observation: None,
                embedding_gemma_2: Default::default(),
                browser_title: None,
                browser_window_id: None,
                browser_tab_id: None,
            }),
            category: ActivityCategory::DeepWork {
                project: Some("Docs".to_owned()),
            },
            buckets: vec![],
        };

        let dists =
            compute_task_distributions(&[seg_ticket, seg_terminal, seg_pr, seg_docs], 420_000);

        let tt42 = dists
            .iter()
            .find(|d| d.task == "TT-42")
            .expect("TT-42 task");
        assert_eq!(tt42.source_kind, "ticket");
        assert_eq!(tt42.direct_duration_ms, 120_000);
        assert!(tt42.expected_duration_ms > tt42.direct_duration_ms);
        assert!(tt42.p10_duration_ms <= tt42.p50_duration_ms);
        assert!(tt42.p50_duration_ms <= tt42.p90_duration_ms);
        for pair in tt42.share_distribution.windows(2) {
            assert!(pair[0].prob_at_least >= pair[1].prob_at_least);
        }

        let pr58 = dists
            .iter()
            .find(|d| d.task == "TimeTracker #58")
            .expect("TimeTracker #58 task");
        assert_eq!(pr58.source_kind, "ticket");
        assert!(pr58.expected_duration_ms > pr58.direct_duration_ms);

        let docs_md = dists
            .iter()
            .find(|d| d.task == "Docs: architecture.md")
            .expect("Docs: architecture.md task");
        assert_eq!(docs_md.source_kind, "source_file");
    }

    #[test]
    fn distributions_and_confidence_timeline_handle_multi_day_gaps_and_inclusive_end() {
        let day1 = ts(0);
        let day10 = ts(10 * 86_400);
        let end = day10 + time::Duration::seconds(600);

        let mk_bucket = |t: OffsetDateTime| InputBucket {
            occurred_at: t,
            duration: std::time::Duration::from_secs(10),
            keypress_count: 5,
            mouse_click_count: 1,
            mouse_move_count: 5,
            kinematics: None,
        };

        let seg1 = ActivitySegment {
            start: day1,
            end: day1 + time::Duration::seconds(60),
            is_idle: false,
            context: Some(WorkContext {
                app_id: "jetbrains-rustrover".to_owned(),
                window_title: Some("Alpha – lib.rs".to_owned()),
                browser_domain: None,
                browser_title: None,
                browser_window_id: None,
                browser_tab_id: None,
                tab_observation: None,
                embedding_gemma_2: Default::default(),
            }),
            category: ActivityCategory::DeepWork {
                project: Some("Alpha".to_owned()),
            },
            buckets: vec![mk_bucket(day1 + time::Duration::seconds(10))],
        };
        let seg_mid = ActivitySegment {
            start: day1 + time::Duration::seconds(60),
            end: day1 + time::Duration::seconds(120),
            is_idle: false,
            context: Some(WorkContext {
                app_id: "org.kde.konsole".to_owned(),
                window_title: Some("bash".to_owned()),
                browser_domain: None,
                browser_title: None,
                browser_window_id: None,
                browser_tab_id: None,
                tab_observation: None,
                embedding_gemma_2: Default::default(),
            }),
            category: ActivityCategory::Uncategorized,
            buckets: vec![mk_bucket(day1 + time::Duration::seconds(90))],
        };
        let seg2 = ActivitySegment {
            start: day10,
            end,
            is_idle: false,
            context: Some(WorkContext {
                app_id: "jetbrains-rustrover".to_owned(),
                window_title: Some("Beta – main.rs".to_owned()),
                browser_domain: None,
                browser_title: None,
                browser_window_id: None,
                browser_tab_id: None,
                tab_observation: None,
                embedding_gemma_2: Default::default(),
            }),
            category: ActivityCategory::DeepWork {
                project: Some("Beta".to_owned()),
            },
            buckets: vec![mk_bucket(end)], // exact inclusive end timestamp
        };

        let clean_verdict = vec![DetectorVerdict {
            detector: "bucket_cadence_detector".to_owned(),
            human_confidence: 1.0,
            flags: Vec::new(),
            evidence_intervals: Vec::new(),
        }];
        let timeline = compute_confidence_timeline(
            &[seg1.clone(), seg_mid.clone(), seg2.clone()],
            &clean_verdict,
            day1,
            end,
        );
        assert_eq!(timeline.len(), 2);
        assert_eq!(timeline[0].bucket_count, 2);
        assert_eq!(timeline[1].bucket_count, 1);
        assert_eq!(timeline[1].end, end);

        let proj_dists =
            compute_project_distributions(&[seg1.clone(), seg_mid.clone(), seg2.clone()], 720_000);
        assert_eq!(proj_dists.len(), 2);
        let alpha = proj_dists.iter().find(|d| d.project == "Alpha").unwrap();
        assert!(alpha.expected_duration_ms > alpha.direct_duration_ms);

        let task_dists = compute_task_distributions(&[seg1, seg_mid, seg2], 720_000);
        assert_eq!(task_dists.len(), 2);
        let alpha_task = task_dists
            .iter()
            .find(|d| d.task == "Alpha: lib.rs")
            .unwrap();
        assert!(alpha_task.expected_duration_ms > alpha_task.direct_duration_ms);
    }

    #[test]
    fn beta_n_eff_stays_invariant_when_adding_clean_work_and_breaks_equal_max_ties() {
        let mk_buckets = |start_sec: i64, count: i64| -> Vec<InputBucket> {
            (0..count)
                .map(|i| InputBucket {
                    occurred_at: ts(start_sec + (i + 1) * 10),
                    duration: Duration::from_secs(10),
                    keypress_count: 15,
                    mouse_click_count: 1,
                    mouse_move_count: 20,
                    kinematics: None,
                })
                .collect()
        };

        let make_iv = |s: i64, e: i64, code: &str, ev: f64| EvidenceInterval {
            start: ts(s),
            end: ts(e),
            family: SignalFamily::from_flag_code(code),
            evidence: ev,
            flag: AnomalyFlag {
                start: ts(s),
                end: ts(e),
                code: code.to_owned(),
                description: code.to_owned(),
            },
        };

        // Isolated 5-min (30 bucket) bot episode.
        let bot_iv = make_iv(10_000, 10_300, "periodic_tab_switching", 0.90);
        let verdict = DetectorVerdict {
            detector: "browser".to_owned(),
            human_confidence: 0.10,
            flags: vec![bot_iv.flag.clone()],
            evidence_intervals: vec![bot_iv],
        };

        let short_segs = vec![seg(
            10_000,
            10_300,
            ActivityCategory::DeepWork { project: None },
            mk_buckets(10_000, 30),
        )];
        let short_dist = compute_human_confidence_distribution_with_verdicts(
            &short_segs,
            std::slice::from_ref(&verdict),
            Some(0.10),
        )
        .expect("short beta");

        // Append 8 hours of clean human activity before and after the same episode.
        let mut long_buckets = mk_buckets(0, 1_000);
        long_buckets.extend(mk_buckets(10_000, 30));
        long_buckets.extend(mk_buckets(15_000, 1_000));
        let long_segs = vec![seg(
            0,
            25_000,
            ActivityCategory::DeepWork { project: None },
            long_buckets,
        )];
        let long_dist =
            compute_human_confidence_distribution_with_verdicts(&long_segs, &[verdict], Some(0.10))
                .expect("long beta");

        assert_eq!(short_dist.sample_buckets, 30);
        assert_eq!(long_dist.sample_buckets, 30);
        assert!((short_dist.alpha - long_dist.alpha).abs() < 1e-12);
        assert!((short_dist.beta - long_dist.beta).abs() < 1e-12);

        // Equal-maximum tie: pick the peak episode with the largest effective bucket count.
        let peak_small = make_iv(100, 200, "periodic_mouse_jiggler", 0.85);
        let peak_large = make_iv(1_000, 1_500, "periodic_tab_switching", 0.85);
        let tie_verdict = DetectorVerdict {
            detector: "mixed".to_owned(),
            human_confidence: 0.15,
            flags: vec![peak_small.flag.clone(), peak_large.flag.clone()],
            evidence_intervals: vec![peak_small, peak_large],
        };
        let mut tie_buckets = mk_buckets(100, 10);
        tie_buckets.extend(mk_buckets(1_000, 50));
        let tie_segs = vec![seg(
            0,
            2_000,
            ActivityCategory::DeepWork { project: None },
            tie_buckets,
        )];
        let tie_dist = compute_human_confidence_distribution_with_verdicts(
            &tie_segs,
            &[tie_verdict],
            Some(0.15),
        )
        .expect("tie beta");
        assert_eq!(tie_dist.sample_buckets, 50);
    }

    #[test]
    fn browser_only_evidence_without_buckets_preserves_chart_consistency() {
        let iv = EvidenceInterval {
            start: ts(120),
            end: ts(180),
            family: SignalFamily::Navigation,
            evidence: 0.72,
            flag: AnomalyFlag {
                start: ts(120),
                end: ts(180),
                code: "periodic_tab_switching".to_owned(),
                description: "fast switch".to_owned(),
            },
        };
        let verdict = DetectorVerdict {
            detector: "browser_behavior_detector".to_owned(),
            human_confidence: 0.28,
            flags: vec![iv.flag.clone()],
            evidence_intervals: vec![iv],
        };
        let tl = compute_confidence_timeline(&[], &[verdict], ts(0), ts(300));
        assert_eq!(tl.len(), 1);
        assert_eq!(tl[0].bucket_count, 0);
        assert!((tl[0].human_probability - 0.28).abs() < 1e-12);
    }

    #[test]
    fn returns_empty_confidence_timeline_when_verdicts_are_empty() {
        let segs = vec![seg(
            0,
            30,
            ActivityCategory::DeepWork { project: None },
            vec![InputBucket {
                occurred_at: ts(10),
                duration: Duration::from_secs(10),
                keypress_count: 5,
                mouse_click_count: 1,
                mouse_move_count: 10,
                kinematics: None,
            }],
        )];
        let tl = compute_confidence_timeline(&segs, &[], ts(0), ts(30));
        assert!(tl.is_empty());
    }

    #[test]
    fn beta_peak_episode_does_not_expand_into_weak_background() {
        let mk_iv = |s: i64, e: i64, code: &str, ev: f64| EvidenceInterval {
            start: ts(s),
            end: ts(e),
            family: SignalFamily::from_flag_code(code),
            evidence: ev,
            flag: AnomalyFlag {
                start: ts(s),
                end: ts(e),
                code: code.to_owned(),
                description: code.to_owned(),
            },
        };
        let weak_bg = mk_iv(0, 7_200, "symmetric_velocity_profile", 0.25);
        let sub_floor = mk_iv(0, 7_200, "robotic_pre_click_hover", 0.10);
        let peak = mk_iv(3_600, 3_720, "periodic_tab_switching", 0.92);
        let verdict = DetectorVerdict {
            detector: "mixed".to_owned(),
            human_confidence: 0.08,
            flags: vec![
                weak_bg.flag.clone(),
                sub_floor.flag.clone(),
                peak.flag.clone(),
            ],
            evidence_intervals: vec![weak_bg, sub_floor, peak],
        };
        let buckets: Vec<InputBucket> = (0..720)
            .map(|i| InputBucket {
                occurred_at: ts((i + 1) * 10),
                duration: Duration::from_secs(10),
                keypress_count: 10,
                mouse_click_count: 1,
                mouse_move_count: 15,
                kinematics: None,
            })
            .collect();
        let segs = vec![seg(
            0,
            7_200,
            ActivityCategory::DeepWork { project: None },
            buckets,
        )];

        let dist = compute_human_confidence_distribution_with_config(
            &segs,
            &[verdict],
            Some(0.08),
            &ConfidenceConfig::default(),
        )
        .expect("beta dist");
        assert_eq!(dist.sample_buckets, 12);
    }

    #[test]
    fn confidence_timeline_clips_straddling_buckets_and_evidence_to_range_bounds() {
        let range_start = ts(100);
        let range_end = ts(220);

        let buckets = vec![
            // Straddles range_start: [95, 105) -> clipped start 100.
            InputBucket {
                occurred_at: ts(105),
                duration: Duration::from_secs(10),
                keypress_count: 10,
                mouse_click_count: 1,
                mouse_move_count: 15,
                kinematics: None,
            },
            // Closes exactly at range_end: [210, 220).
            InputBucket {
                occurred_at: ts(220),
                duration: Duration::from_secs(10),
                keypress_count: 10,
                mouse_click_count: 1,
                mouse_move_count: 15,
                kinematics: None,
            },
        ];
        let segs = vec![seg(
            90,
            230,
            ActivityCategory::DeepWork { project: None },
            buckets,
        )];

        let mk_iv = |s: i64, e: i64, code: &str, ev: f64| EvidenceInterval {
            start: ts(s),
            end: ts(e),
            family: SignalFamily::from_flag_code(code),
            evidence: ev,
            flag: AnomalyFlag {
                start: ts(s),
                end: ts(e),
                code: code.to_owned(),
                description: code.to_owned(),
            },
        };
        let iv_left = mk_iv(50, 130, "periodic_mouse_jiggler", 0.60);
        let iv_right = mk_iv(190, 280, "periodic_tab_switching", 0.80);
        let verdict = DetectorVerdict {
            detector: "mixed".to_owned(),
            human_confidence: 0.20,
            flags: vec![iv_left.flag.clone(), iv_right.flag.clone()],
            evidence_intervals: vec![iv_left, iv_right],
        };

        let tl = compute_confidence_timeline_with_config(
            &segs,
            &[verdict],
            range_start,
            range_end,
            &ConfidenceConfig::default(),
        );
        assert!(!tl.is_empty());
        for pt in &tl {
            assert!(pt.start >= range_start, "pt.start < range_start: {pt:?}");
            assert!(pt.end <= range_end, "pt.end > range_end: {pt:?}");
            assert!(pt.start < pt.end, "empty window: {pt:?}");
        }
        let total_buckets: u32 = tl.iter().map(|p| p.bucket_count).sum();
        assert_eq!(total_buckets, 2);
        let tl_min = tl
            .iter()
            .map(|p| p.human_probability)
            .fold(1.0_f64, f64::min);
        assert!((tl_min - 0.20).abs() < 1e-12);
    }
}
