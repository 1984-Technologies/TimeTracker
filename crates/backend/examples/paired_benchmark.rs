//! Синтетический парный бенчмарк детекторов достоверности одного устройства.
//!
//! Воспроизводит 27 искусственных сценариев на заданном диапазоне seed и выводит CSV
//! `scenario,seed,H_percent,flags`, совместимый со скриптом `scripts/benchmark/compare_paired.py`.
//!
//! Использование:
//! ```text
//! cargo run --release -p timetracker-backend --example paired_benchmark -- [опции]
//!   --seed-offset <u64>       смещение seed (по умолчанию 0 -> seeds 1..=30)
//!   --seeds <u64>             число seed на сценарий (по умолчанию 30)
//!   --strategy <max|weighted|noisy_or>  стратегия агрегации (по умолчанию weighted)
//!   --secondary-weight <f64>  вес вторичных семейств для weighted (по умолчанию 0.4)
//!   --noise-floor <f64>       порог отсечения шума (по умолчанию 0.18)
//! ```

use std::time::Duration;

use time::OffsetDateTime;
use timetracker_backend::analytics::{
    detectors::{AggregationStrategy, ConfidenceConfig, default_detectors_with_config, evidence},
    model::{ActivityCategory, ActivitySegment, InputBucket, KinematicFeatures, WorkContext},
};

struct CliArgs {
    seed_offset: u64,
    seeds: u64,
    config: ConfidenceConfig,
}

fn parse_args() -> CliArgs {
    let mut seed_offset = 0_u64;
    let mut seeds = 30_u64;
    let mut config = ConfidenceConfig::default();
    let mut strategy_kind: Option<String> = None;
    let mut secondary_weight: Option<f64> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--seed-offset" => {
                let v = args.next().expect("missing value for --seed-offset");
                seed_offset = v.parse().expect("invalid --seed-offset");
            }
            "--seeds" => {
                let v = args.next().expect("missing value for --seeds");
                seeds = v.parse().expect("invalid --seeds");
            }
            "--strategy" => {
                strategy_kind = Some(args.next().expect("missing value for --strategy"));
            }
            "--secondary-weight" => {
                let v = args.next().expect("missing value for --secondary-weight");
                secondary_weight = Some(v.parse().expect("invalid --secondary-weight"));
            }
            "--noise-floor" => {
                let v = args.next().expect("missing value for --noise-floor");
                config.noise_floor = v.parse().expect("invalid --noise-floor");
            }
            other => panic!("unknown argument: {other}"),
        }
    }

    if let Some(kind) = strategy_kind {
        config.strategy = match kind.as_str() {
            "max" => AggregationStrategy::Max,
            "noisy_or" => AggregationStrategy::NoisyOr,
            "weighted" => AggregationStrategy::WeightedNoisyOr {
                secondary_weight: secondary_weight.unwrap_or(0.4),
            },
            other => panic!("unknown --strategy value: {other}"),
        };
    } else if let Some(w) = secondary_weight {
        config.strategy = AggregationStrategy::WeightedNoisyOr {
            secondary_weight: w,
        };
    }

    CliArgs {
        seed_offset,
        seeds,
        config,
    }
}

fn ts(sec: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(sec).unwrap()
}

fn make_seg(a: i64, b: i64, idle: bool, tab: Option<i64>) -> ActivitySegment {
    ActivitySegment {
        start: ts(a),
        end: ts(b),
        is_idle: idle,
        category: ActivityCategory::Uncategorized,
        buckets: Vec::new(),
        context: tab.map(|id| WorkContext {
            app_id: "firefox".into(),
            window_title: None,
            browser_domain: None,
            browser_title: None,
            browser_window_id: Some(1),
            browser_tab_id: Some(id),
            tab_observation: None,
            embedding_gemma_2: Default::default(),
        }),
    }
}

fn run_case(
    name: &str,
    seed: u64,
    segments: &[ActivitySegment],
    detectors: &[std::sync::Arc<dyn timetracker_backend::analytics::AuthenticityDetector>],
    config: &ConfidenceConfig,
) {
    let verdicts: Vec<_> = detectors
        .iter()
        .filter_map(|d| d.evaluate(segments))
        .collect();
    let h = evidence::overall_confidence(&verdicts, config);
    let flags = verdicts
        .iter()
        .flat_map(|v| v.flags.iter())
        .map(|f| {
            format!(
                "{}:{}-{}",
                f.code,
                f.start.unix_timestamp(),
                f.end.unix_timestamp()
            )
        })
        .collect::<Vec<_>>()
        .join("|");
    println!(
        "{name},{seed},{},{flags}",
        h.map(|x| format!("{:.4}", 100.0 * x)).unwrap_or_default()
    );
}

fn main() {
    let cli = parse_args();
    let detectors = default_detectors_with_config(cli.config.clone());

    println!("scenario,seed,H_percent,flags");
    for offset in 1..=cli.seeds {
        let seed = cli.seed_offset + offset;
        for (name, n) in [
            ("work60", 360_i64),
            ("work480", 2880),
            ("light480", 2880),
            ("click480", 2880),
            ("desk10", 60),
            ("desk60", 360),
            ("desk480", 2880),
            ("read10", 60),
            ("read60", 360),
            ("read480", 2880),
            ("browse60", 360),
            ("typing60", 360),
            ("mouse3", 18),
            ("sparse15", 90),
            ("idle", 26),
            ("regular", 60),
            ("pattern", 36),
            ("mixed", 360),
            ("straight", 30),
            ("mixedstraight", 360),
            ("kincontrol", 360),
            ("uniform", 30),
            ("mixeduniform", 360),
        ] {
            let mut x: u64 = seed;
            let mut r = |m: u64| {
                x = x
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                (x >> 32) % m
            };
            let mut ss = vec![make_seg(
                0,
                n * 10,
                false,
                (name == "browse60").then_some(1),
            )];
            let tpl: Vec<_> = (0..6).map(|_| (r(60), r(5), r(150))).collect();
            for i in 0..n {
                if name == "idle" && i == 9 {
                    ss[0].end = ts(90);
                    ss.push(make_seg(90, 170, true, None));
                    ss.push(make_seg(170, 260, false, None));
                }
                if name == "idle" && (9..17).contains(&i) {
                    continue;
                }
                let mut kin = None;
                let mid = (162..198).contains(&i);
                let desk = match r(10) {
                    0 | 1 => (0, 0, 0),
                    2 | 3 => (0, 0, 1 + r(100)),
                    4 | 5 => (0, 1 + r(5), 5 + r(120)),
                    _ => (1 + r(70), r(3), r(80)),
                };
                let (k, c, m) = match name {
                    "work60" | "work480" | "light480" | "click480" if i % 360 >= 300 => {
                        match r(100) {
                            0..=54 => (0, 0, 0),
                            55..=94 if name != "click480" => {
                                (0, 0, 1 + r(if name == "light480" { 10 } else { 70 }))
                            }
                            55..=84 => (0, 0, 1 + r(70)),
                            _ => (0, 1, 20 + r(80)),
                        }
                    }
                    "read10" | "read60" | "read480" | "browse60" => match r(100) {
                        0..=54 => (0, 0, 0),
                        55..=94 => (0, 0, 1 + r(70)),
                        _ => (0, 1, 20 + r(80)),
                    },
                    "typing60" => (1 + r(90), 0, 0),
                    "mouse3" => (0, 0, 1 + r(120)),
                    "sparse15" => {
                        if i % 5 == 0 {
                            (0, 0, 2 + r(6))
                        } else {
                            (0, 0, 0)
                        }
                    }
                    "idle" => (0, 0, 43),
                    "regular" => {
                        if i % 4 == 0 {
                            (0, 0, 8)
                        } else {
                            (0, 0, 0)
                        }
                    }
                    "uniform" => (0, 0, 60),
                    "mixeduniform" if mid => (0, 0, 60),
                    "pattern" => tpl[i as usize % 6],
                    "mixed" if mid => tpl[i as usize % 6],
                    "straight" | "mixedstraight" | "kincontrol" => {
                        let bot = name == "straight" || (name == "mixedstraight" && mid);
                        kin = Some(if bot {
                            KinematicFeatures {
                                trajectory_count: 4,
                                mean_throughput_bps: 9.2,
                                throughput_variance: 0.005,
                                mean_velocity_asymmetry: 0.5,
                                mean_straightness_ratio: 1.0,
                                mean_pre_click_hover_ms: 0.0,
                                approach_angle_alignment: 0.0,
                            }
                        } else {
                            KinematicFeatures {
                                trajectory_count: 4,
                                mean_throughput_bps: 3.6 + r(100) as f64 / 100.0,
                                throughput_variance: 0.65 + r(20) as f64 / 100.0,
                                mean_velocity_asymmetry: 0.31 + r(6) as f64 / 100.0,
                                mean_straightness_ratio: 1.09,
                                mean_pre_click_hover_ms: 85.0,
                                approach_angle_alignment: 0.74,
                            }
                        });
                        (0, 4, 50 + r(100))
                    }
                    _ => desk,
                };
                if k + c + m > 0 {
                    ss.last_mut().unwrap().buckets.push(InputBucket {
                        occurred_at: ts(i * 10 + 10),
                        duration: Duration::from_secs(10),
                        keypress_count: k,
                        mouse_click_count: c,
                        mouse_move_count: m,
                        kinematics: kin,
                    });
                }
            }
            run_case(name, seed, &ss, &detectors, &cli.config);
        }

        for name in ["tabs", "varytabs", "shorttabs", "splittabs"] {
            let mut ss = Vec::new();
            let mut a = 0_i64;
            let mut x = seed;
            let count = match name {
                "shorttabs" | "splittabs" => 8,
                _ => 30,
            };
            for i in 0..count {
                if name == "splittabs" && i == 4 {
                    ss.push(make_seg(a, a + 30, true, None));
                    a += 30;
                }
                x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let b = a + if name == "varytabs" {
                    3 + ((x >> 32) % 40) as i64
                } else if name == "shorttabs" && i == 6 {
                    600
                } else {
                    5
                };
                ss.push(make_seg(a, b, false, Some(i % 2)));
                a = b;
            }
            run_case(name, seed, &ss, &detectors, &cli.config);
        }
    }
}
