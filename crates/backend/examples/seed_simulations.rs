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

    println!(
        "Готово! Откройте http://127.0.0.1:5173/ (Team activity) и проверьте пользователей sim-1..sim-5."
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
                app_id: "code".into(),
                title: Some("worker.rs — TimeTracker — Visual Studio Code".into()),
            }),
        ),
    ];

    let mut t = start + Duration::seconds(10);
    let mut step = 0u32;
    while t < now - Duration::seconds(15) {
        step += 1;
        let is_click = step % 5 == 0;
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
