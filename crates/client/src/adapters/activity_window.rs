use std::time::Duration;

use time::OffsetDateTime;
use timetracker_model::{KinematicSummary, Observation, ObservationKind};

/// Пауза между точками движения, после которой начинается новая баллистическая траектория.
const STROKE_GAP: Duration = Duration::from_millis(150);
/// Максимальная пауза между остановкой курсора и кликом, считающаяся прицеливанием (hover).
const MAX_HOVER_GAP: Duration = Duration::from_millis(2_000);
/// Минимальная прямая дистанция (в пикселях), чтобы траектория учитывалась в статистике.
const MIN_AMPLITUDE_PX: f64 = 40.0;
/// Минимальное число точек в траектории для оценки профиля скорости.
const MIN_STROKE_SAMPLES: usize = 5;
/// Радиус кластеризации кликов для 2D-модели Grossman & Balakrishnan.
const CLICK_CLUSTER_RADIUS_PX: f64 = 64.0;

#[derive(Clone, Copy, Debug)]
struct CursorSample {
    x: f64,
    y: f64,
    t: OffsetDateTime,
}

#[derive(Clone, Copy, Debug)]
struct ClickRecord {
    x: f64,
    y: f64,
    approach_ux: f64,
    approach_uy: f64,
}

#[derive(Clone, Copy, Debug)]
struct TrajectoryMetrics {
    throughput_bps: f64,
    velocity_asymmetry: f64,
    straightness_ratio: f64,
    pre_click_hover_ms: Option<f64>,
    terminal_alignment: f64,
}

#[derive(Debug, Default)]
pub(super) struct ActivityWindow {
    keypress_count: u64,
    mouse_click_count: u64,
    mouse_move_count: u64,
    active_stroke: Vec<CursorSample>,
    trajectories: Vec<TrajectoryMetrics>,
    clicks: Vec<ClickRecord>,
}

impl ActivityWindow {
    pub(super) fn record(&mut self, observation: &Observation) {
        match &observation.kind {
            ObservationKind::KeyboardButtonPressed { .. } => {
                self.keypress_count = self.keypress_count.saturating_add(1);
            }
            ObservationKind::MouseMoved { x, y } => {
                self.mouse_move_count = self.mouse_move_count.saturating_add(1);
                let sample = CursorSample {
                    x: f64::from(*x),
                    y: f64::from(*y),
                    t: observation.occurred_at,
                };

                if let Some(prev) = self.active_stroke.last() {
                    let gap = (sample.t - prev.t).try_into().unwrap_or(Duration::ZERO);
                    if gap > STROKE_GAP {
                        self.flush_stroke(None);
                    }
                }

                self.active_stroke.push(sample);
            }
            ObservationKind::MouseClicked { x, y, .. } => {
                self.mouse_click_count = self.mouse_click_count.saturating_add(1);
                let click_pos = match (x, y) {
                    (Some(cx), Some(cy)) => {
                        Some((f64::from(*cx), f64::from(*cy), observation.occurred_at))
                    }
                    _ => None,
                };
                self.flush_stroke(click_pos);
            }
            _ => {}
        }
    }

    pub(super) fn summary_and_reset(&mut self, duration: Duration) -> ObservationKind {
        self.flush_stroke(None);

        let kinematics = self.build_kinematic_summary();

        let summary = ObservationKind::MouseKeyboardActivitySummary {
            keypress_count: self.keypress_count,
            mouse_click_count: self.mouse_click_count,
            mouse_move_count: self.mouse_move_count,
            window_duration_ms: u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
            kinematics,
        };

        self.keypress_count = 0;
        self.mouse_click_count = 0;
        self.mouse_move_count = 0;
        self.trajectories.clear();
        self.clicks.clear();

        summary
    }

    pub(super) fn is_empty(&self) -> bool {
        self.keypress_count == 0
            && self.mouse_click_count == 0
            && self.mouse_move_count == 0
            && self.active_stroke.is_empty()
            && self.trajectories.is_empty()
    }

    fn flush_stroke(&mut self, click: Option<(f64, f64, OffsetDateTime)>) {
        if self.active_stroke.is_empty() {
            return;
        }

        let mut stroke = std::mem::take(&mut self.active_stroke);
        let mut pre_click_hover_ms = None;

        if let Some((cx, cy, click_time)) = click
            && let Some(&last) = stroke.last()
        {
            let hover: Duration = (click_time - last.t).try_into().unwrap_or(Duration::ZERO);
            if hover <= MAX_HOVER_GAP {
                pre_click_hover_ms = Some(hover.as_secs_f64() * 1000.0);
            }

            // Если клик пришел с небольшой поправкой координат, добавляем точку клика в траекторию
            if hypot(cx - last.x, cy - last.y) > 0.5 {
                stroke.push(CursorSample {
                    x: cx,
                    y: cy,
                    t: click_time,
                });
            }
        }

        if let Some((metrics, approach_unit)) = analyze_stroke(&stroke, pre_click_hover_ms) {
            self.trajectories.push(metrics);
            if let Some((cx, cy, _)) = click {
                self.clicks.push(ClickRecord {
                    x: cx,
                    y: cy,
                    approach_ux: approach_unit.0,
                    approach_uy: approach_unit.1,
                });
            }
        }
    }

    fn build_kinematic_summary(&self) -> Option<KinematicSummary> {
        let count = self.trajectories.len();
        if count == 0 {
            return None;
        }

        let n = count as f64;
        let mean_tp = self
            .trajectories
            .iter()
            .map(|t| t.throughput_bps)
            .sum::<f64>()
            / n;
        let var_tp = self
            .trajectories
            .iter()
            .map(|t| {
                let d = t.throughput_bps - mean_tp;
                d * d
            })
            .sum::<f64>()
            / n;

        let mean_asymmetry = self
            .trajectories
            .iter()
            .map(|t| t.velocity_asymmetry)
            .sum::<f64>()
            / n;

        let mean_straightness = self
            .trajectories
            .iter()
            .map(|t| t.straightness_ratio)
            .sum::<f64>()
            / n;

        let hover_values: Vec<f64> = self
            .trajectories
            .iter()
            .filter_map(|t| t.pre_click_hover_ms)
            .collect();
        let mean_hover_ms = if hover_values.is_empty() {
            0.0
        } else {
            hover_values.iter().sum::<f64>() / (hover_values.len() as f64)
        };

        let alignment = compute_approach_alignment(&self.clicks, &self.trajectories);

        Some(KinematicSummary {
            trajectory_count: u32::try_from(count).unwrap_or(u32::MAX),
            mean_throughput_mbps: to_scaled_u32(mean_tp, 1000.0),
            throughput_variance_mbps2: to_scaled_u32(var_tp, 1000.0),
            mean_velocity_asymmetry_bps: to_scaled_u32(mean_asymmetry.clamp(0.0, 1.0), 10_000.0),
            mean_straightness_ratio_bps: to_scaled_u32(mean_straightness.max(1.0), 10_000.0),
            mean_pre_click_hover_ms: to_scaled_u32(mean_hover_ms.max(0.0), 1.0),
            approach_angle_alignment_bps: to_scaled_u32(alignment.clamp(0.0, 1.0), 10_000.0),
        })
    }
}

fn analyze_stroke(
    stroke: &[CursorSample],
    pre_click_hover_ms: Option<f64>,
) -> Option<(TrajectoryMetrics, (f64, f64))> {
    if stroke.len() < MIN_STROKE_SAMPLES {
        return None;
    }

    let first = stroke.first()?;
    let last = stroke.last()?;
    let dx = last.x - first.x;
    let dy = last.y - first.y;
    let amplitude = hypot(dx, dy);

    if amplitude < MIN_AMPLITUDE_PX {
        return None;
    }

    let total_sec = (last.t - first.t).as_seconds_f64();
    if total_sec <= 0.005 {
        return None;
    }

    let approach_unit = (dx / amplitude, dy / amplitude);

    // 1. Скорости по сегментам и сглаженная длина пути L
    let mut seg_speeds = Vec::with_capacity(stroke.len() - 1);
    let mut seg_mid_rel = Vec::with_capacity(stroke.len() - 1);

    for pair in stroke.windows(2) {
        let seg_dist = hypot(pair[1].x - pair[0].x, pair[1].y - pair[0].y);

        let dt = (pair[1].t - pair[0].t).as_seconds_f64().max(0.001);
        seg_speeds.push(seg_dist / dt);

        let mid_t =
            ((pair[0].t - first.t).as_seconds_f64() + (pair[1].t - first.t).as_seconds_f64()) * 0.5;
        seg_mid_rel.push((mid_t / total_sec).clamp(0.0, 1.0));
    }

    // Сглаживаем координаты 3-точечным окном (с фиксацией концов), чтобы микро-джиттер ±2..5px
    // на линейных/Безье-ботах не маскировал искусственную прямоту траектории.
    let path_length = if stroke.len() >= 4 {
        let mut smoothed_pts: Vec<(f64, f64)> = Vec::with_capacity(stroke.len());
        smoothed_pts.push((first.x, first.y));
        for win in stroke.windows(3) {
            smoothed_pts.push((
                (win[0].x + win[1].x + win[2].x) / 3.0,
                (win[0].y + win[1].y + win[2].y) / 3.0,
            ));
        }
        smoothed_pts.push((last.x, last.y));
        smoothed_pts
            .windows(2)
            .map(|p| hypot(p[1].0 - p[0].0, p[1].1 - p[0].1))
            .sum::<f64>()
    } else {
        stroke
            .windows(2)
            .map(|p| hypot(p[1].x - p[0].x, p[1].y - p[0].y))
            .sum::<f64>()
    };

    // 2. Асимметрия профиля скорости (взвешенный по скорости временной центроид)
    let mut speed_sum = 0.0;
    let mut weighted_time_sum = 0.0;
    for (&speed, &mid_rel) in seg_speeds.iter().zip(seg_mid_rel.iter()) {
        speed_sum += speed;
        weighted_time_sum += speed * mid_rel;
    }
    let velocity_asymmetry = if speed_sum > 1e-9 {
        (weighted_time_sum / speed_sum).clamp(0.0, 1.0)
    } else {
        0.5
    };

    // 3. Эффективная ширина цели W_e (по терминальной фазе доводки последних 25% точек)
    let effective_width = if pre_click_hover_ms.is_some() {
        let tail_start = (stroke.len() * 3) / 4;
        let tail = &stroke[tail_start..];
        if tail.len() >= 2 {
            let proj: Vec<f64> = tail
                .iter()
                .map(|p| (p.x - last.x) * approach_unit.0 + (p.y - last.y) * approach_unit.1)
                .collect();
            let mean_p = proj.iter().sum::<f64>() / (proj.len() as f64);
            let sd_p = (proj
                .iter()
                .map(|v| (v - mean_p) * (v - mean_p))
                .sum::<f64>()
                / (proj.len() as f64))
                .sqrt();
            (4.133 * sd_p).clamp(8.0, 120.0)
        } else {
            16.0
        }
    } else {
        96.0
    };

    // Формула Шеннона (MacKenzie, 1992): ID_e = log2(A / W_e + 1), TP = ID_e / MT
    let id_e = (amplitude / effective_width + 1.0).log2();
    let throughput_bps = id_e / total_sec;
    let straightness_ratio = (path_length / amplitude).max(1.0);

    // 4. Согласованность финального вектора доводки (последние ~25%, но не меньше 2 шагов назад)
    // с основным вектором подхода, чтобы микро-откат после перелёта не обнулял alignment.
    let tail_back = (stroke.len() / 4).max(3);
    let tail_anchor = stroke[stroke.len().saturating_sub(tail_back)];
    let tail_dx = last.x - tail_anchor.x;
    let tail_dy = last.y - tail_anchor.y;
    let tail_len = hypot(tail_dx, tail_dy);
    let terminal_alignment = if tail_len > 0.1 {
        let cos_sim =
            ((tail_dx * approach_unit.0 + tail_dy * approach_unit.1) / tail_len).clamp(-1.0, 1.0);
        0.5 * (cos_sim + 1.0)
    } else {
        0.5
    };

    Some((
        TrajectoryMetrics {
            throughput_bps,
            velocity_asymmetry,
            straightness_ratio,
            pre_click_hover_ms,
            terminal_alignment,
        },
        approach_unit,
    ))
}

/// Модель Grossman & Balakrishnan (2005): оценивает вытянутость облака кликов вдоль угла подхода.
fn compute_approach_alignment(clicks: &[ClickRecord], trajectories: &[TrajectoryMetrics]) -> f64 {
    if clicks.len() >= 2 {
        let mut longitudinal_sum = 0.0;
        let mut transverse_sum = 0.0;
        let mut paired_clicks = 0;

        for (i, click) in clicks.iter().enumerate() {
            // Ищем соседние клики в ту же зону интерфейса (в пределах CLICK_CLUSTER_RADIUS_PX)
            let neighbors: Vec<&ClickRecord> = clicks
                .iter()
                .enumerate()
                .filter(|&(j, other)| {
                    i != j && hypot(other.x - click.x, other.y - click.y) <= CLICK_CLUSTER_RADIUS_PX
                })
                .map(|(_, other)| other)
                .collect();

            if neighbors.is_empty() {
                continue;
            }

            let mean_x = (click.x + neighbors.iter().map(|c| c.x).sum::<f64>())
                / ((neighbors.len() + 1) as f64);
            let mean_y = (click.y + neighbors.iter().map(|c| c.y).sum::<f64>())
                / ((neighbors.len() + 1) as f64);

            let dx = click.x - mean_x;
            let dy = click.y - mean_y;

            // Продольное и поперечное отклонение относительно вектора подхода
            let along = (dx * click.approach_ux + dy * click.approach_uy).abs();
            let across = (-dx * click.approach_uy + dy * click.approach_ux).abs();

            longitudinal_sum += along;
            transverse_sum += across;
            paired_clicks += 1;
        }

        if paired_clicks > 0 {
            let total_spread = longitudinal_sum + transverse_sum;
            // Клик в один и тот же пиксель с точностью до 0.01px дает нулевой разброс (признак бота)
            if total_spread < 0.05 {
                return 0.0;
            }
            return (longitudinal_sum / total_spread).clamp(0.0, 1.0);
        }
    }

    // Если повторных кликов в одну зону за 10с не было — берем среднюю согласованность доводки
    trajectories
        .iter()
        .map(|t| t.terminal_alignment)
        .sum::<f64>()
        / (trajectories.len() as f64)
}

fn hypot(dx: f64, dy: f64) -> f64 {
    dx.hypot(dy)
}

fn to_scaled_u32(value: f64, scale: f64) -> u32 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    let scaled = (value * scale).round();
    if scaled >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        scaled as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs_at(ms: i64, kind: ObservationKind) -> Observation {
        let base = OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();
        Observation {
            occurred_at: base + time::Duration::milliseconds(ms),
            kind,
        }
    }

    #[test]
    fn counts_keyboard_and_mouse_events_without_long_stroke() {
        let mut window = ActivityWindow::default();

        window.record(&obs_at(
            100,
            ObservationKind::KeyboardButtonPressed {
                key: "A".to_owned(),
            },
        ));
        window.record(&obs_at(
            200,
            ObservationKind::KeyboardButtonPressed {
                key: "B".to_owned(),
            },
        ));
        window.record(&obs_at(
            300,
            ObservationKind::MouseClicked {
                button: "Left".to_owned(),
                x: Some(100),
                y: Some(200),
            },
        ));
        // Сдвиг меньше 15px не создает баллистическую траекторию
        window.record(&obs_at(400, ObservationKind::MouseMoved { x: 102, y: 202 }));
        window.record(&obs_at(420, ObservationKind::MouseMoved { x: 104, y: 204 }));

        let summary = window.summary_and_reset(Duration::from_secs(10));

        assert_eq!(
            summary,
            ObservationKind::MouseKeyboardActivitySummary {
                keypress_count: 2,
                mouse_click_count: 1,
                mouse_move_count: 2,
                window_duration_ms: 10_000,
                kinematics: None,
            }
        );
    }

    #[test]
    fn extracts_human_ballistic_asymmetry_and_hover_time() {
        let mut window = ActivityWindow::default();

        // Моделируем естественное движение человека на 400px:
        // быстрый баллистический рывок в первые 100мс (до 340px), затем медленная доводка до 400px к 320мс
        let points = [
            (0, 100, 100),
            (40, 220, 105),
            (80, 340, 108),
            (140, 375, 103),
            (220, 393, 101),
            (320, 400, 100),
        ];

        for (ms, x, y) in points {
            window.record(&obs_at(ms, ObservationKind::MouseMoved { x, y }));
        }

        // Пауза прицеливания 90мс перед кликом
        window.record(&obs_at(
            410,
            ObservationKind::MouseClicked {
                button: "Left".to_owned(),
                x: Some(400),
                y: Some(100),
            },
        ));

        let ObservationKind::MouseKeyboardActivitySummary { kinematics, .. } =
            window.summary_and_reset(Duration::from_secs(10))
        else {
            panic!("expected summary");
        };

        let kin = kinematics.expect("kinematics must be extracted");
        assert_eq!(kin.trajectory_count, 1);
        assert_eq!(kin.mean_pre_click_hover_ms, 90);
        // Пик скорости приходится на первую треть траектории (< 0.42 => < 4200 bps)
        assert!(
            kin.mean_velocity_asymmetry_bps < 4200,
            "expected early ballistic peak, got {} bps",
            kin.mean_velocity_asymmetry_bps
        );
        assert!(kin.mean_throughput_mbps > 0);
    }

    #[test]
    fn detects_symmetric_bezier_bot_profile() {
        let mut window = ActivityWindow::default();

        // Имитация smooth_move: строго симметричный разгон и торможение по синусоиде/Безье
        let points = [
            (0, 100, 100),
            (50, 130, 100),
            (100, 200, 100),
            (150, 300, 100),
            (200, 400, 100),
            (250, 470, 100),
            (300, 500, 100),
        ];

        for (ms, x, y) in points {
            window.record(&obs_at(ms, ObservationKind::MouseMoved { x, y }));
        }

        let ObservationKind::MouseKeyboardActivitySummary { kinematics, .. } =
            window.summary_and_reset(Duration::from_secs(10))
        else {
            panic!("expected summary");
        };

        let kin = kinematics.expect("kinematics must be extracted");
        // Симметричный профиль дает пик ровно в середине (~5000 bps = 0.50)
        assert!(
            (4600..=5400).contains(&kin.mean_velocity_asymmetry_bps),
            "expected symmetric ~5000 bps profile, got {}",
            kin.mean_velocity_asymmetry_bps
        );
    }

    #[test]
    fn detects_noisy_linear_bot_with_micro_jitter() {
        let mut window = ActivityWindow::default();

        // Прямая траектория 400px с чередующимся поперечным шумом ±3px (имитация анти-трекера с шумом)
        let points = [
            (0, 100, 100),
            (40, 150, 103),
            (80, 200, 97),
            (120, 250, 103),
            (160, 300, 97),
            (200, 350, 103),
            (240, 400, 97),
            (280, 450, 103),
            (320, 500, 100),
        ];

        for (ms, x, y) in points {
            window.record(&obs_at(ms, ObservationKind::MouseMoved { x, y }));
        }

        let ObservationKind::MouseKeyboardActivitySummary { kinematics, .. } =
            window.summary_and_reset(Duration::from_secs(10))
        else {
            panic!("expected summary");
        };

        let kin = kinematics.expect("kinematics must be extracted");
        assert!(
            (4500..=5500).contains(&kin.mean_velocity_asymmetry_bps),
            "expected noisy linear bot asymmetry around 5000 bps, got {}",
            kin.mean_velocity_asymmetry_bps
        );
        assert!(
            kin.mean_straightness_ratio_bps <= 10200,
            "expected smoothed straightness <= 1.02 (10200 bps), got {}",
            kin.mean_straightness_ratio_bps
        );
    }

    #[test]
    fn does_not_inflate_throughput_on_fast_unclicked_touchpad_flick() {
        let mut window = ActivityWindow::default();
        // Быстрый некликовый свайп на 800px за 150мс
        let points = [
            (0, 100, 100),
            (25, 320, 104),
            (50, 560, 108),
            (80, 720, 105),
            (115, 840, 102),
            (150, 900, 100),
        ];

        for (ms, x, y) in points {
            window.record(&obs_at(ms, ObservationKind::MouseMoved { x, y }));
        }

        let ObservationKind::MouseKeyboardActivitySummary { kinematics, .. } =
            window.summary_and_reset(Duration::from_secs(10))
        else {
            panic!("expected summary");
        };

        let kin = kinematics.expect("kinematics must be extracted");
        assert!(
            kin.mean_throughput_mbps < 25_000,
            "expected unclicked flick TP < 25 bps, got {} mbps",
            kin.mean_throughput_mbps
        );
    }

    #[test]
    fn does_not_penalize_human_overshoot_correction_in_terminal_alignment() {
        let mut window = ActivityWindow::default();
        // Движение на 400px с небольшим перелётом (403px) и микро-откатом на 3px в последней точке
        let points = [
            (0, 100, 100),
            (40, 220, 105),
            (80, 340, 108),
            (140, 410, 104),
            (210, 470, 102),
            (260, 503, 100),
            (310, 500, 100),
        ];

        for (ms, x, y) in points {
            window.record(&obs_at(ms, ObservationKind::MouseMoved { x, y }));
        }

        let ObservationKind::MouseKeyboardActivitySummary { kinematics, .. } =
            window.summary_and_reset(Duration::from_secs(10))
        else {
            panic!("expected summary");
        };

        let kin = kinematics.expect("kinematics must be extracted");
        assert!(
            kin.approach_angle_alignment_bps >= 7_000,
            "expected overshoot pullback to keep alignment >= 0.70, got {} bps",
            kin.approach_angle_alignment_bps
        );
    }
}
