use std::{fmt, sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use timetracker_model::{DeviceId, EventId};

/// Нормализованное событие для аналитического движка.
#[derive(Clone, Debug, PartialEq)]
pub struct TelemetryEvent {
    pub device_id: DeviceId,
    pub occurred_at: OffsetDateTime,
    pub kind: TelemetryKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TelemetryKind {
    Heartbeat,
    /// Старт/остановка коллектора или переход ОС в сон/из сна.
    SessionBoundary {
        active: bool,
    },
    /// Изменение состояния простоя ОС.
    IdleState {
        is_idle: bool,
    },
    /// Смена активного окна ОС.
    WindowFocus {
        observation: Option<TabObservation>,
        embedding_gemma_2: Arc<[i16]>,
        app_id: String,
        title: Option<String>,
    },
    /// Смена активной вкладки или её заголовка в браузере (на вырост для #32/#58).
    BrowserTab {
        observation: TabObservation,
        source_id: String,
        window_id: i64,
        tab_id: i64,
        title: Option<String>,
        domain: Option<String>,
        embedding_gemma_2: Arc<[i16]>,
    },
    /// Фокус окна браузера.
    BrowserFocus {
        source_id: String,
        window_id: Option<i64>,
        focused: bool,
    },
    /// Агрегированный срез ввода за окно (по умолчанию 10 секунд).
    InputSummary(InputBucket),
}

/// 10-секундный срез активности мыши и клавиатуры.
///
/// `occurred_at` — момент закрытия окна (правая граница), поэтому бакет
/// охватывает полуоткрытый интервал `[occurred_at - duration, occurred_at)`.
#[derive(Clone, Debug, PartialEq)]
pub struct InputBucket {
    pub occurred_at: OffsetDateTime,
    pub duration: Duration,
    pub keypress_count: u64,
    pub mouse_click_count: u64,
    pub mouse_move_count: u64,
    pub kinematics: Option<KinematicFeatures>,
}

impl InputBucket {
    /// Левая граница интервала бакета (`occurred_at - duration`).
    pub fn start(&self) -> OffsetDateTime {
        self.occurred_at - self.duration
    }

    /// Правая граница интервала бакета (`occurred_at`).
    pub fn end(&self) -> OffsetDateTime {
        self.occurred_at
    }
}

/// Кинематические признаки траекторий курсора за интервал бакета.
#[derive(Clone, Debug, PartialEq)]
pub struct KinematicFeatures {
    pub trajectory_count: u32,
    /// Средняя пропускная способность по закону Фиттса: ID_e / MT (бит/с).
    pub mean_throughput_bps: f64,
    /// Дисперсия пропускной способности (стремится к 0 при зацикленном реплее).
    pub throughput_variance: f64,
    /// Асимметрия профиля скорости: t_peak / MT (у человека ~0.25–0.40).
    pub mean_velocity_asymmetry: f64,
    /// Коэффициент извилистости: реальная длина пути / прямая дистанция (L / A).
    pub mean_straightness_ratio: f64,
    /// Средняя пауза зрительной доводки перед кликом (мс).
    pub mean_pre_click_hover_ms: f64,
    /// Вытянутость облака кликов вдоль вектора подхода (модель Grossman & Balakrishnan).
    pub approach_angle_alignment: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TabObservation {
    pub device_id: DeviceId,
    pub event_id: EventId,
}

pub struct TabCorrection {
    pub observation: TabObservation,
    pub label: ActivityLabel,
    pub embedding: Vec<i16>,
}

/// Контекст работы пользователя в конкретный момент времени.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorkContext {
    pub app_id: String,
    pub window_title: Option<String>,
    pub browser_domain: Option<String>,
    pub browser_title: Option<String>,
    pub browser_window_id: Option<i64>,
    pub browser_tab_id: Option<i64>,
    #[serde(skip)]
    pub tab_observation: Option<TabObservation>,
    #[serde(skip)]
    pub embedding_gemma_2: Arc<[i16]>,
}

/// Категория активности.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActivityCategory {
    DeepWork { project: Option<String> },
    Communication,
    Distraction,
    Uncategorized,
}

/// Непрерывный отрезок времени с восстановленным контекстом и привязанными бакетами ввода.
#[derive(Clone, Debug, PartialEq)]
pub struct ActivitySegment {
    pub start: OffsetDateTime,
    pub end: OffsetDateTime,
    pub is_idle: bool,
    pub context: Option<WorkContext>,
    pub category: ActivityCategory,
    pub buckets: Vec<InputBucket>,
}

impl ActivitySegment {
    pub fn duration(&self) -> Duration {
        (self.end - self.start).try_into().unwrap_or(Duration::ZERO)
    }
}

/// Результат работы одного независимого детектора достоверности.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DetectorVerdict {
    pub detector: String,
    /// Оценка естественности поведения: 0.0 (бот/имитация) .. 1.0 (живой человек).
    pub human_confidence: f64,
    pub flags: Vec<AnomalyFlag>,
    #[serde(skip)]
    pub evidence_intervals: Vec<super::detectors::evidence::EvidenceInterval>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnomalyFlag {
    #[serde(with = "time::serde::rfc3339")]
    pub start: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub end: OffsetDateTime,
    pub code: String,
    pub description: String,
}

/// Накопленное время по конкретному проекту внутри DeepWork.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectBreakdown {
    pub project: String,
    pub duration_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClassifierMode {
    #[default]
    Embeddings,
    Rules,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityLabel {
    DeepWork,
    Communication,
    Distraction,
    Uncategorized,
    Idle,
}

impl ActivityLabel {
    pub(super) fn category(self) -> Option<ActivityCategory> {
        match self {
            Self::DeepWork => Some(ActivityCategory::DeepWork { project: None }),
            Self::Communication => Some(ActivityCategory::Communication),
            Self::Distraction => Some(ActivityCategory::Distraction),
            Self::Uncategorized => Some(ActivityCategory::Uncategorized),
            Self::Idle => None,
        }
    }
}

impl From<&ActivityCategory> for ActivityLabel {
    fn from(category: &ActivityCategory) -> Self {
        match category {
            ActivityCategory::DeepWork { .. } => Self::DeepWork,
            ActivityCategory::Communication => Self::Communication,
            ActivityCategory::Distraction => Self::Distraction,
            ActivityCategory::Uncategorized => Self::Uncategorized,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityInterval {
    #[serde(with = "time::serde::rfc3339")]
    pub start: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub end: OffsetDateTime,
    pub app: Option<String>,
    pub project: Option<String>,
    pub label: ActivityLabel,
    #[serde(default)]
    pub is_idle: bool,
    pub rule_label: ActivityLabel,
    #[serde(default)]
    pub embedding_label: Option<ActivityLabel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_observation: Option<TabObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corrected_label: Option<ActivityLabel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_rule_label: Option<ActivityLabel>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputSample {
    #[serde(with = "time::serde::rfc3339")]
    pub end: OffsetDateTime,
    pub duration_ms: u64,
    pub keys: u64,
    pub clicks: u64,
    pub moves: u64,
}

/// Точка на кривой вероятностного распределения (плотность и хвост P(X >= x)).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DistributionPoint {
    pub x: f64,
    pub density: f64,
    pub prob_at_least: f64,
}

/// Вероятностная оценка времени и доли работы по конкретному проекту.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectTimeDistribution {
    pub project: String,
    pub direct_duration_ms: u64,
    pub expected_duration_ms: u64,
    pub std_dev_ms: u64,
    pub p10_duration_ms: u64,
    pub p50_duration_ms: u64,
    pub p90_duration_ms: u64,
    pub expected_share: f64,
    pub p10_share: f64,
    pub p90_share: f64,
    pub share_distribution: Vec<DistributionPoint>,
}

/// Вероятностная оценка времени и доли работы по конкретной задаче (тикет, issue/PR или файл).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskTimeDistribution {
    pub task: String,
    pub project: Option<String>,
    pub source_kind: String,
    pub direct_duration_ms: u64,
    pub expected_duration_ms: u64,
    pub std_dev_ms: u64,
    pub p10_duration_ms: u64,
    pub p50_duration_ms: u64,
    pub p90_duration_ms: u64,
    pub expected_share: f64,
    pub p10_share: f64,
    pub p90_share: f64,
    pub task_confidence: f64,
    pub share_distribution: Vec<DistributionPoint>,
}

/// Точка на временном графике вероятности «человек vs бот».
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConfidenceTimelinePoint {
    #[serde(with = "time::serde::rfc3339")]
    pub start: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub end: OffsetDateTime,
    pub human_probability: f64,
    pub bucket_count: u32,
    pub flag_codes: Vec<String>,
}

/// Апостериорное Beta-распределение уверенности, что активность принадлежит человеку.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HumanConfidenceDistribution {
    pub alpha: f64,
    pub beta: f64,
    pub mean: f64,
    pub p10: f64,
    pub p90: f64,
    pub sample_buckets: u32,
    pub curve: Vec<DistributionPoint>,
}

/// Столбец гистограммы кинематического признака.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KinematicDistributionBucket {
    pub label: String,
    pub count: u32,
    pub is_human_zone: bool,
}

/// Набор гистограмм кинематики курсора по активным бакетам.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KinematicDistributions {
    pub total_samples: u32,
    pub asymmetry_bins: Vec<KinematicDistributionBucket>,
    pub throughput_bins: Vec<KinematicDistributionBucket>,
    pub straightness_bins: Vec<KinematicDistributionBucket>,
    pub hover_ms_bins: Vec<KinematicDistributionBucket>,
}

/// Аналитическая сводка по одному конкретному устройству.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceAnalyticsReport {
    pub device_id: DeviceId,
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
    pub verdicts: Vec<DetectorVerdict>,
    #[serde(default)]
    pub raw_intervals: Vec<ActivityInterval>,
    #[serde(default)]
    pub intervals: super::merged_tracks::MergedTracks,
    #[serde(default)]
    pub input_samples: Vec<InputSample>,
    pub confidence_timeline: Vec<ConfidenceTimelinePoint>,
    pub human_confidence_distribution: Option<HumanConfidenceDistribution>,
    pub kinematic_distributions: Option<KinematicDistributions>,
}

/// Итоговый аналитический отчет за запрошенный период.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnalyticsReport {
    #[serde(default)]
    pub app_activity: super::app_activity::AppActivity,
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
    pub projects: Vec<ProjectBreakdown>,
    pub overall_human_confidence: Option<f64>,
    pub verdicts: Vec<DetectorVerdict>,
    #[serde(default)]
    pub raw_intervals: Vec<ActivityInterval>,
    #[serde(default)]
    pub intervals: super::merged_tracks::MergedTracks,
    #[serde(default)]
    pub input_samples: Vec<InputSample>,
    pub project_distributions: Vec<ProjectTimeDistribution>,
    pub task_distributions: Vec<TaskTimeDistribution>,
    pub confidence_timeline: Vec<ConfidenceTimelinePoint>,
    pub human_confidence_distribution: Option<HumanConfidenceDistribution>,
    pub kinematic_distributions: Option<KinematicDistributions>,
    #[serde(default)]
    pub devices: Vec<DeviceAnalyticsReport>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalyticsError {
    InvalidRange(String),
    Source(String),
}

impl fmt::Display for AnalyticsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRange(msg) => write!(f, "invalid time range: {msg}"),
            Self::Source(msg) => write!(f, "telemetry source error: {msg}"),
        }
    }
}

impl std::error::Error for AnalyticsError {}
