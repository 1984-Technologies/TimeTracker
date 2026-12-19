use std::env;

use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use timetracker_backend::repositories::{EventRepository, PostgresEventRepository};
use timetracker_model::{
    DeviceId, Event, EventId, EventKind, KinematicSummary, ObservationKind, UserId,
};
use uuid::Uuid;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let database_url = env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1:5432/timetracker_test".into());

    let pool = PgPool::connect(&database_url).await?;
    let event_repo = PostgresEventRepository::new(pool.clone());
    let now = OffsetDateTime::now_utc();

    // 0. Эталонный живой разработчик (~2 ч 13 мин, 3 проекта, документация, перерывы, Idle)
    seed_scenario(
        &pool,
        &event_repo,
        "sim-0-real-dev",
        build_real_dev_events(now),
    )
    .await?;

    // 1. Периодический джиггер (микросдвиг мыши ровно раз в 50 секунд, без клавиатуры)
    seed_scenario(
        &pool,
        &event_repo,
        "sim-1-jiggler",
        build_jiggler_events(now),
    )
    .await?;

    // 2. Бот на кривых Безье (симметричный пик скорости 0.50, идеальная прямая 1.00, 0мс hover)
    seed_scenario(
        &pool,
        &event_repo,
        "sim-2-bezier-bot",
        build_bezier_bot_events(now),
    )
    .await?;

    // 3. Реплей-бот (зацикленный повтор траектории: нулевая дисперсия TP и клики в один пиксель)
    seed_scenario(
        &pool,
        &event_repo,
        "sim-3-replay-bot",
        build_replay_bot_events(now),
    )
    .await?;

    // 4. Смешанная смена: 12 минут живой работы в RustRover + 15 минут бота в Firefox
    seed_scenario(
        &pool,
        &event_repo,
        "sim-4-mixed-shift",
        build_mixed_shift_events(now),
    )
    .await?;

    // 5. Анти-таймтрекер с малыми шумами траекторий и джиттером интервалов
    seed_scenario(
        &pool,
        &event_repo,
        "sim-5-noisy-bot",
        build_noisy_bot_events(now),
    )
    .await?;

    // 6. Шумный smooth_wander ровно в середине смены (человек -> бот -> человек)
    seed_scenario(
        &pool,
        &event_repo,
        "sim-6-noisy-wander-mixed",
        build_noisy_wander_mixed_events(now),
    )
    .await?;

    // 7. Короткая сессия (< 1 минуты ввода) для проверки состояния Insufficient data
    seed_scenario(
        &pool,
        &event_repo,
        "sim-7-short-session",
        build_short_session_events(now),
    )
    .await?;

    println!(
        "Готово! Откройте http://127.0.0.1:5173/ (Team activity) и проверьте пользователей sim-0..sim-7."
    );
    Ok(())
}

async fn seed_scenario(
    pool: &PgPool,
    event_repo: &PostgresEventRepository,
    username: &str,
    mut events: Vec<Event>,
) -> Result<(), Box<dyn std::error::Error>> {
    // Удаляем старый прогон этого же сценария, чтобы можно было перезапускать скрипт сколько угодно раз
    sqlx::query("DELETE FROM events WHERE user_id IN (SELECT id FROM users WHERE name = $1)")
        .bind(username)
        .execute(pool)
        .await?;

    sqlx::query("DELETE FROM devices WHERE user_id IN (SELECT id FROM users WHERE name = $1)")
        .bind(username)
        .execute(pool)
        .await?;

    sqlx::query("DELETE FROM users WHERE name = $1")
        .bind(username)
        .execute(pool)
        .await?;

    let user_id = UserId(Uuid::new_v4());
    let device_id = DeviceId(Uuid::new_v4());

    sqlx::query("INSERT INTO users (id, name) VALUES ($1, $2)")
        .bind(user_id.0)
        .bind(username)
        .execute(pool)
        .await?;

    sqlx::query("INSERT INTO devices (id, user_id, credential_hash) VALUES ($1, $2, $3)")
        .bind(device_id.0)
        .bind(user_id.0)
        .bind("a".repeat(64))
        .execute(pool)
        .await?;

    if let (Some(first), Some(last)) = (
        events.iter().map(|event| event.occurred_at).min(),
        events.iter().map(|event| event.occurred_at).max(),
    ) {
        let mut at = first;
        while at <= last {
            events.push(make_event(at, EventKind::Heartbeat));
            at += time::Duration::seconds(30);
        }
        events.sort_by_key(|event| event.occurred_at);
    }
    for ev in &mut events {
        ev.device_id = device_id;
    }

    event_repo.insert_batch(user_id, &events).await?;
    println!(
        "Создан пользователь '{username}' ({} событий)",
        events.len()
    );
    Ok(())
}

fn make_event(occurred_at: OffsetDateTime, kind: EventKind) -> Event {
    Event {
        id: EventId(Uuid::new_v4()),
        device_id: DeviceId(Uuid::nil()),
        occurred_at,
        kind,
    }
}

fn human_kinematics(seed: u32) -> KinematicSummary {
    // Естественная вариативность живого человека: ранний баллистический пик (~0.31),
    // легкая дуга (1.09), пауза зрительной доводки (~90мс) и разброс TP
    let jitter = (seed % 5) * 180;
    KinematicSummary {
        trajectory_count: 4,
        mean_throughput_mbps: 3900 + jitter,
        throughput_variance_mbps2: 680 + (seed % 3) * 90,
        mean_velocity_asymmetry_bps: 3050 + (seed % 4) * 120,
        mean_straightness_ratio_bps: 10850 + (seed % 4) * 150,
        mean_pre_click_hover_ms: 85 + (seed % 5) * 12,
        approach_angle_alignment_bps: 7300 + (seed % 3) * 200,
    }
}

/// Сценарий 1: Аппаратный или программный джиггер, дергающий мышь раз в 50 секунд.
fn build_jiggler_events(now: OffsetDateTime) -> Vec<Event> {
    let start = now - Duration::minutes(25);
    let mut events = vec![
        make_event(start, EventKind::CollectorStarted),
        make_event(
            start + Duration::seconds(1),
            EventKind::Observation(ObservationKind::FocusedApplicationChanged {
                embedding_gemma_2: vec![],
                app_id: "jetbrains-rustrover".into(),
                title: Some("TimeTracker – main.rs".into()),
            }),
        ),
    ];

    let mut t = start + Duration::seconds(50);
    while t < now - Duration::seconds(15) {
        events.push(make_event(
            t,
            EventKind::Observation(ObservationKind::MouseKeyboardActivitySummary {
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 2,
                window_duration_ms: 10_000,
                kinematics: None,
            }),
        ));
        t += Duration::seconds(50);
    }

    events
}

/// Сценарий 2: Бот на кривых Безье (симметричный разгон/торможение, идеальная прямая, 0мс hover).
fn build_bezier_bot_events(now: OffsetDateTime) -> Vec<Event> {
    let start = now - Duration::minutes(20);
    let mut events = vec![
        make_event(start, EventKind::CollectorStarted),
        make_event(
            start + Duration::seconds(1),
            EventKind::Observation(ObservationKind::FocusedApplicationChanged {
                embedding_gemma_2: vec![],
                app_id: "org.mozilla.firefox".into(),
                title: Some(
                    "1984-technologies/timetracker: Pull Requests — Mozilla Firefox".into(),
                ),
            }),
        ),
    ];

    let mut t = start + Duration::seconds(10);
    while t < now - Duration::seconds(15) {
        events.push(make_event(
            t,
            EventKind::Observation(ObservationKind::MouseKeyboardActivitySummary {
                keypress_count: 0,
                mouse_click_count: 3,
                mouse_move_count: 48,
                window_duration_ms: 10_000,
                kinematics: Some(KinematicSummary {
                    trajectory_count: 4,
                    mean_throughput_mbps: 9400,
                    throughput_variance_mbps2: 12,
                    mean_velocity_asymmetry_bps: 5000, // строго симметричный колокол Безье
                    mean_straightness_ratio_bps: 10000, // идеальная прямая L/A = 1.0000
                    mean_pre_click_hover_ms: 0,        // мгновенный клик без прицеливания
                    approach_angle_alignment_bps: 150, // круговой/нулевой разброс кликов
                }),
            }),
        ));
        t += Duration::seconds(15);
    }

    events
}

/// Сценарий 3: Зацикленный реплей записанной сессии (нулевая дисперсия TP и клики в один пиксель).
fn build_replay_bot_events(now: OffsetDateTime) -> Vec<Event> {
    let start = now - Duration::minutes(20);
    let mut events = vec![
        make_event(start, EventKind::CollectorStarted),
        make_event(
            start + Duration::seconds(1),
            EventKind::Observation(ObservationKind::FocusedApplicationChanged {
                embedding_gemma_2: vec![],
                app_id: "code".into(),
                title: Some("lib.rs — TimeTracker — Visual Studio Code".into()),
            }),
        ),
    ];

    let mut t = start + Duration::seconds(10);
    while t < now - Duration::seconds(15) {
        events.push(make_event(
            t,
            EventKind::Observation(ObservationKind::MouseKeyboardActivitySummary {
                keypress_count: 14,
                mouse_click_count: 2,
                mouse_move_count: 35,
                window_duration_ms: 10_000,
                kinematics: Some(KinematicSummary {
                    trajectory_count: 3,
                    mean_throughput_mbps: 4320,
                    throughput_variance_mbps2: 0, // идентичный TP на каждом круге реплея
                    mean_velocity_asymmetry_bps: 3400,
                    mean_straightness_ratio_bps: 10450,
                    mean_pre_click_hover_ms: 60,
                    approach_angle_alignment_bps: 0, // попадание в те же координаты с точностью до 0.01px
                }),
            }),
        ));
        t += Duration::seconds(12);
    }

    events
}

/// Сценарий 4: 12 минут живой работы человека, затем 15 минут подмены ботом.
fn build_mixed_shift_events(now: OffsetDateTime) -> Vec<Event> {
    let start = now - Duration::minutes(27);
    let bot_switch = now - Duration::minutes(15);

    let mut events = vec![
        make_event(start, EventKind::CollectorStarted),
        make_event(
            start + Duration::seconds(1),
            EventKind::Observation(ObservationKind::FocusedApplicationChanged {
                embedding_gemma_2: vec![],
                app_id: "jetbrains-rustrover".into(),
                title: Some("TimeTracker – fitts.rs".into()),
            }),
        ),
    ];

    // Фаза 1: Человек пишет код (нерегулярные интервалы, естественная кинематика)
    let mut t = start + Duration::seconds(10);
    let mut step = 0u32;
    while t < bot_switch {
        step += 1;
        events.push(make_event(
            t,
            EventKind::Observation(ObservationKind::MouseKeyboardActivitySummary {
                keypress_count: u64::from(15 + (step * 7) % 35),
                mouse_click_count: u64::from(step % 3),
                mouse_move_count: u64::from(12 + (step * 11) % 40),
                window_duration_ms: 10_000,
                kinematics: Some(human_kinematics(step)),
            }),
        ));
        // Нерегулярные паузы между активными окнами (10..23с)
        t += Duration::seconds(i64::from(10 + (step * 5) % 14));
    }

    // Фаза 2: Пользователь ушел, включился скрипт-имитатор в браузере
    events.push(make_event(
        bot_switch,
        EventKind::Observation(ObservationKind::FocusedApplicationChanged {
            embedding_gemma_2: vec![],
            app_id: "org.mozilla.firefox".into(),
            title: Some("Documentation - Rust — Mozilla Firefox".into()),
        }),
    ));

    t = bot_switch + Duration::seconds(10);
    while t < now - Duration::seconds(15) {
        events.push(make_event(
            t,
            EventKind::Observation(ObservationKind::MouseKeyboardActivitySummary {
                keypress_count: 0,
                mouse_click_count: 2,
                mouse_move_count: 50,
                window_duration_ms: 10_000,
                kinematics: Some(KinematicSummary {
                    trajectory_count: 4,
                    mean_throughput_mbps: 9100,
                    throughput_variance_mbps2: 5,
                    mean_velocity_asymmetry_bps: 5000,
                    mean_straightness_ratio_bps: 10000,
                    mean_pre_click_hover_ms: 0,
                    approach_angle_alignment_bps: 0,
                }),
            }),
        ));
        t += Duration::seconds(15);
    }

    events
}

/// Сценарий 5: Анти-таймтрекер с малыми шумами (джиттер интервалов, слегка сбитая асимметрия и ненулевая дисперсия TP).
fn build_noisy_bot_events(now: OffsetDateTime) -> Vec<Event> {
    let start = now - Duration::minutes(20);
    let mut events = vec![
        make_event(start, EventKind::CollectorStarted),
        make_event(
            start + Duration::seconds(1),
            EventKind::Observation(ObservationKind::FocusedApplicationChanged {
                embedding_gemma_2: vec![],
                app_id: "code".into(),
                title: Some("worker.rs — TimeTracker — Visual Studio Code".into()),
            }),
        ),
    ];

    let mut t = start + Duration::seconds(10);
    let mut step = 0u32;
    while t < now - Duration::seconds(15) {
        step += 1;
        let is_click = step.is_multiple_of(5);
        events.push(make_event(
            t,
            EventKind::Observation(ObservationKind::MouseKeyboardActivitySummary {
                keypress_count: 0,
                mouse_click_count: u64::from(is_click),
                mouse_move_count: u64::from(30 + (step * 7) % 15),
                window_duration_ms: 10_000,
                kinematics: Some(KinematicSummary {
                    trajectory_count: 4,
                    mean_throughput_mbps: 7800 + (step % 4) * 450,
                    throughput_variance_mbps2: 280 + (step % 3) * 90,
                    mean_velocity_asymmetry_bps: 4750 + (step % 5) * 120,
                    mean_straightness_ratio_bps: 10070 + (step % 3) * 35,
                    mean_pre_click_hover_ms: if is_click { 4 + (step % 6) } else { 0 },
                    approach_angle_alignment_bps: 200 + (step % 3) * 35,
                }),
            }),
        ));
        t += Duration::seconds(i64::from(10 + (step % 4)));
    }

    events
}

fn emit_human_buckets(
    events: &mut Vec<Event>,
    from: OffsetDateTime,
    to: OffsetDateTime,
    step_seed: &mut u32,
) {
    let mut t = from + Duration::seconds(10);
    while t < to {
        *step_seed += 1;
        let s = *step_seed;
        events.push(make_event(
            t,
            EventKind::Observation(ObservationKind::MouseKeyboardActivitySummary {
                keypress_count: u64::from(18 + (s * 7) % 38),
                mouse_click_count: u64::from(1 + s % 3),
                mouse_move_count: u64::from(14 + (s * 11) % 36),
                window_duration_ms: 10_000,
                kinematics: Some(human_kinematics(s)),
            }),
        ));
        t += Duration::seconds(i64::from(10 + (s * 5) % 13));
    }
}

/// Сценарий 0: Реалистичный рабочий отрезок живого разработчика (~2 ч 13 мин) с 3 проектами,
/// неатрибутированными контекстами (терминал, docs.rs, ChatGPT, Overleaf), мессенджером, YouTube и Idle.
fn build_real_dev_events(now: OffsetDateTime) -> Vec<Event> {
    let start = now - Duration::minutes(133);
    let mut events = vec![make_event(start, EventKind::CollectorStarted)];
    let mut step = 0u32;

    let focus = |events: &mut Vec<Event>, offset_min: i64, app_id: &str, title: Option<&str>| {
        events.push(make_event(
            start + Duration::minutes(offset_min),
            EventKind::Observation(ObservationKind::FocusedApplicationChanged {
                embedding_gemma_2: vec![],
                app_id: app_id.to_owned(),
                title: title.map(str::to_owned),
            }),
        ));
    };

    // 0..25м: TimeTracker (IDE, TT-42) + 25..31м: терминал (Cargo.toml -> project: None) + 31..35м: docs.rs (project: None)
    focus(
        &mut events,
        0,
        "jetbrains-rustrover",
        Some("TT-42 — TimeTracker [~/RustRoverProjects/TimeTracker] – mod.rs"),
    );
    emit_human_buckets(&mut events, start, start + Duration::minutes(25), &mut step);

    focus(&mut events, 25, "alacritty", Some("Cargo.toml"));
    emit_human_buckets(
        &mut events,
        start + Duration::minutes(25),
        start + Duration::minutes(31),
        &mut step,
    );

    focus(
        &mut events,
        31,
        "org.mozilla.firefox",
        Some("std::time::Duration - Rust — Mozilla Firefox"),
    );
    emit_human_buckets(
        &mut events,
        start + Duration::minutes(31),
        start + Duration::minutes(35),
        &mut step,
    );

    // 35..52м: снова TimeTracker (#58) + 52..60м: Telegram (Communication) + 60..70м: Idle
    focus(
        &mut events,
        35,
        "jetbrains-rustrover",
        Some("#58 — TimeTracker [~/RustRoverProjects/TimeTracker] – probabilistic.rs"),
    );
    emit_human_buckets(
        &mut events,
        start + Duration::minutes(35),
        start + Duration::minutes(52),
        &mut step,
    );

    focus(
        &mut events,
        52,
        "org.telegram.desktop",
        Some("Engineering Chat"),
    );
    emit_human_buckets(
        &mut events,
        start + Duration::minutes(52),
        start + Duration::minutes(60),
        &mut step,
    );

    events.push(make_event(
        start + Duration::minutes(60),
        EventKind::Observation(ObservationKind::IdleChanged { idle: true }),
    ));
    events.push(make_event(
        start + Duration::minutes(70),
        EventKind::Observation(ObservationKind::IdleChanged { idle: false }),
    ));

    // 70..95м: BillingAPI (VS Code, BILL-17) + 95..101м: ChatGPT (project: None) + 101..107м: YouTube (Distraction)
    focus(
        &mut events,
        70,
        "code",
        Some("BILL-17 — invoice_service.rs — BillingAPI — Visual Studio Code"),
    );
    emit_human_buckets(
        &mut events,
        start + Duration::minutes(70),
        start + Duration::minutes(95),
        &mut step,
    );

    focus(
        &mut events,
        95,
        "org.mozilla.firefox",
        Some("ChatGPT — Mozilla Firefox"),
    );
    emit_human_buckets(
        &mut events,
        start + Duration::minutes(95),
        start + Duration::minutes(101),
        &mut step,
    );

    focus(
        &mut events,
        101,
        "org.mozilla.firefox",
        Some("RustConf Talk - YouTube — Mozilla Firefox"),
    );
    emit_human_buckets(
        &mut events,
        start + Duration::minutes(101),
        start + Duration::minutes(107),
        &mut step,
    );

    // 107..122м: Docs (Obsidian) + 122..126м: Overleaf (project: None) + 126..133м: TimeTracker (IDE)
    focus(&mut events, 107, "obsidian", Some("architecture.md — Docs"));
    emit_human_buckets(
        &mut events,
        start + Duration::minutes(107),
        start + Duration::minutes(122),
        &mut step,
    );

    focus(
        &mut events,
        122,
        "org.mozilla.firefox",
        Some("Overleaf — Mozilla Firefox"),
    );
    emit_human_buckets(
        &mut events,
        start + Duration::minutes(122),
        start + Duration::minutes(126),
        &mut step,
    );

    focus(
        &mut events,
        126,
        "jetbrains-rustrover",
        Some("TT-42 — TimeTracker [~/RustRoverProjects/TimeTracker] – AnalyticsCharts.tsx"),
    );
    emit_human_buckets(
        &mut events,
        start + Duration::minutes(126),
        now - Duration::seconds(15),
        &mut step,
    );

    events
}

/// Сценарий 6: Шумный smooth_wander ровно посередине смены (человек 10м -> бот 16м -> человек 10м).
fn build_noisy_wander_mixed_events(now: OffsetDateTime) -> Vec<Event> {
    let start = now - Duration::minutes(36);
    let bot_start = start + Duration::minutes(10);
    let bot_end = start + Duration::minutes(26);

    let mut events = vec![
        make_event(start, EventKind::CollectorStarted),
        make_event(
            start + Duration::seconds(1),
            EventKind::Observation(ObservationKind::FocusedApplicationChanged {
                embedding_gemma_2: vec![],
                app_id: "jetbrains-rustrover".into(),
                title: Some("TimeTracker – analytics.rs".into()),
            }),
        ),
    ];

    let mut step = 0u32;
    emit_human_buckets(&mut events, start, bot_start, &mut step);

    // Середина смены: шумный бот с редкими фейковыми кликами и малыми шумами траекторий
    events.push(make_event(
        bot_start,
        EventKind::Observation(ObservationKind::FocusedApplicationChanged {
            embedding_gemma_2: vec![],
            app_id: "org.mozilla.firefox".into(),
            title: Some("GitHub · 1984-technologies/timetracker — Mozilla Firefox".into()),
        }),
    ));

    let mut t = bot_start + Duration::seconds(10);
    let mut bot_step = 0u32;
    while t < bot_end {
        bot_step += 1;
        let is_click = bot_step.is_multiple_of(16);
        events.push(make_event(
            t,
            EventKind::Observation(ObservationKind::MouseKeyboardActivitySummary {
                keypress_count: 0,
                mouse_click_count: u64::from(is_click),
                mouse_move_count: u64::from(32 + (bot_step * 5) % 12),
                window_duration_ms: 10_000,
                kinematics: Some(KinematicSummary {
                    trajectory_count: 4,
                    mean_throughput_mbps: 7750 + (bot_step % 4) * 350,
                    throughput_variance_mbps2: 240 + (bot_step % 3) * 80,
                    mean_velocity_asymmetry_bps: 4720 + (bot_step % 5) * 110,
                    mean_straightness_ratio_bps: 10060 + (bot_step % 3) * 40,
                    mean_pre_click_hover_ms: if is_click { 5 + (bot_step % 6) } else { 0 },
                    approach_angle_alignment_bps: 210 + (bot_step % 3) * 30,
                }),
            }),
        ));
        t += Duration::seconds(i64::from(10 + (bot_step % 3)));
    }

    // Возврат живого разработчика
    events.push(make_event(
        bot_end,
        EventKind::Observation(ObservationKind::FocusedApplicationChanged {
            embedding_gemma_2: vec![],
            app_id: "jetbrains-rustrover".into(),
            title: Some("TimeTracker – charts.rs".into()),
        }),
    ));
    emit_human_buckets(&mut events, bot_end, now - Duration::seconds(15), &mut step);

    events
}

/// Сценарий 7: Короткая сессия (< 1 минуты ввода, 3 бакета) для проверки состояния Insufficient data.
fn build_short_session_events(now: OffsetDateTime) -> Vec<Event> {
    let start = now - Duration::seconds(50);
    let mut events = vec![
        make_event(start, EventKind::CollectorStarted),
        make_event(
            start + Duration::seconds(1),
            EventKind::Observation(ObservationKind::FocusedApplicationChanged {
                embedding_gemma_2: vec![],
                app_id: "jetbrains-rustrover".into(),
                title: Some("TimeTracker – main.rs".into()),
            }),
        ),
    ];

    for (idx, offset) in [10, 22, 35].into_iter().enumerate() {
        events.push(make_event(
            start + Duration::seconds(offset),
            EventKind::Observation(ObservationKind::MouseKeyboardActivitySummary {
                keypress_count: 24 + (idx as u64) * 5,
                mouse_click_count: 1,
                mouse_move_count: 18 + (idx as u64) * 4,
                window_duration_ms: 10_000,
                kinematics: Some(human_kinematics(idx as u32)),
            }),
        ));
    }

    events
}
