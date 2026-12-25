use sqlx::PgPool;
use time::OffsetDateTime;
use timetracker_backend::{
    BackendError, analytics::ClassifierMode, dashboard::TimeRange, repositories::*,
};
use timetracker_model::auth::DeviceApprovalRequest;
use timetracker_model::*;
use tokio::sync::Mutex;
use uuid::Uuid;

static DB_TEST_LOCK: Mutex<()> = Mutex::const_new(());

fn sample_hash(hex_char: char) -> String {
    std::iter::repeat_n(hex_char, 64).collect()
}

async fn connect_and_init() -> PgPool {
    let pool = PgPool::connect(&std::env::var("TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../schema.sql"))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../schema.sql"))
        .execute(&pool)
        .await
        .unwrap();
    pool
}

#[tokio::test]
#[ignore = "requires an isolated TEST_DATABASE_URL"]
async fn postgres_persists_idempotently_and_rolls_back_conflicting_batches() {
    let _guard = DB_TEST_LOCK.lock().await;
    let pool = connect_and_init().await;
    let user = UserId(Uuid::new_v4());
    let device = DeviceId(Uuid::new_v4());
    sqlx::query("INSERT INTO users (id, name) VALUES ($1, 'Integration Test')")
        .bind(user.0)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO devices (id, user_id, credential_hash) VALUES ($1, $2, $3)")
        .bind(device.0)
        .bind(user.0)
        .bind(sample_hash('a'))
        .execute(&pool)
        .await
        .unwrap();
    let events = PostgresEventRepository(pool.clone());
    let event = Event {
        id: EventId(Uuid::new_v4()),
        device_id: device,
        occurred_at: OffsetDateTime::UNIX_EPOCH,
        kind: EventKind::Heartbeat,
    };
    assert_eq!(
        PostgresDeviceRepository(pool.clone())
            .owner_of(device)
            .await
            .unwrap(),
        Some(user)
    );
    assert_eq!(
        events
            .insert_batch(user, std::slice::from_ref(&event))
            .await
            .unwrap(),
        [event.id]
    );
    let received_at: OffsetDateTime =
        sqlx::query_scalar("SELECT received_at FROM events WHERE device_id = $1 AND id = $2")
            .bind(device.0)
            .bind(event.id.0)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(received_at > event.occurred_at);
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(
        events
            .insert_batch(user, std::slice::from_ref(&event))
            .await
            .unwrap(),
        [event.id]
    );
    let retried_received_at: OffsetDateTime =
        sqlx::query_scalar("SELECT received_at FROM events WHERE device_id = $1 AND id = $2")
            .bind(device.0)
            .bind(event.id.0)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(retried_received_at, received_at);
    let mut conflict = event.clone();
    conflict.kind = EventKind::CollectorStopped;
    let mut new_event = event.clone();
    new_event.id = EventId(Uuid::new_v4());
    assert!(
        events
            .insert_batch(user, &[new_event, conflict])
            .await
            .is_err()
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM events WHERE user_id = $1")
        .bind(user.0)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    let actions = PostgresUserActionRepository(pool.clone());
    assert_eq!(
        actions
            .user_actions(
                user,
                TimeRange {
                    start: event.occurred_at - time::Duration::seconds(1),
                    end: event.occurred_at + time::Duration::seconds(1)
                }
            )
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        PostgresUserRepository(pool.clone())
            .find_user(user)
            .await
            .unwrap()
            .unwrap()
            .name,
        "Integration Test"
    );
    assert!(
        actions
            .preceding_actions(user, event.occurred_at)
            .await
            .unwrap()
            .is_empty()
    );
    let preceding = actions
        .preceding_actions(user, event.occurred_at + time::Duration::seconds(1))
        .await
        .unwrap();
    assert_eq!(preceding.len(), 1);
    assert_eq!(preceding[0].id, event.id);
    let other_device = DeviceId(Uuid::new_v4());
    sqlx::query("INSERT INTO devices (id, user_id, credential_hash) VALUES ($1, $2, $3)")
        .bind(other_device.0)
        .bind(user.0)
        .bind(sample_hash('b'))
        .execute(&pool)
        .await
        .unwrap();
    let other_event = Event {
        device_id: other_device,
        ..event.clone()
    };
    assert_eq!(
        events.insert_batch(user, &[other_event]).await.unwrap(),
        [event.id]
    );
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM events WHERE user_id = $1 AND id = $2")
            .bind(user.0)
            .bind(event.id.0)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 2);
    sqlx::query("DELETE FROM events WHERE user_id = $1")
        .bind(user.0)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM devices WHERE user_id = $1")
        .bind(user.0)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user.0)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires an isolated TEST_DATABASE_URL"]
async fn postgres_users_and_device_approvals_enforce_ownership_and_conflicts() {
    let _guard = DB_TEST_LOCK.lock().await;
    let pool = connect_and_init().await;
    let users = PostgresUserRepository::new(pool.clone());
    let devices = PostgresDeviceRepository::new(pool.clone());

    let user1 = users.create_user("Alice").await.unwrap();
    let user2 = users.create_user("Bob").await.unwrap();
    assert_eq!(
        users.find_user(user1.id).await.unwrap().unwrap().name,
        "Alice"
    );

    let device_id = DeviceId(Uuid::new_v4());
    let hash_a = sample_hash('a');
    let hash_b = sample_hash('b');

    let missing_user = devices
        .create_approved(DeviceApprovalRequest {
            device_id,
            user_id: UserId(Uuid::new_v4()),
            credential_hash: hash_a.clone(),
        })
        .await;
    assert!(matches!(missing_user, Err(BackendError::NotFound(_))));

    let invalid_hash = devices
        .create_approved(DeviceApprovalRequest {
            device_id,
            user_id: user1.id,
            credential_hash: "not-a-sha256-hex".into(),
        })
        .await;
    assert!(matches!(invalid_hash, Err(BackendError::Validation(_))));

    let created = devices
        .create_approved(DeviceApprovalRequest {
            device_id,
            user_id: user1.id,
            credential_hash: hash_a.clone(),
        })
        .await
        .unwrap();
    assert_eq!(created.device_id, device_id);
    assert_eq!(created.user_id, user1.id);
    assert_eq!(created.credential_hash, hash_a);

    assert_eq!(
        devices.find(device_id).await.unwrap(),
        Some(created.clone())
    );
    assert_eq!(devices.owner_of(device_id).await.unwrap(), Some(user1.id));
    assert!(devices.list().await.unwrap().contains(&created));

    let repeated = devices
        .create_approved(DeviceApprovalRequest {
            device_id,
            user_id: user1.id,
            credential_hash: hash_a.clone(),
        })
        .await
        .unwrap();
    assert_eq!(repeated, created);

    let hash_conflict = devices
        .create_approved(DeviceApprovalRequest {
            device_id,
            user_id: user1.id,
            credential_hash: hash_b,
        })
        .await;
    assert!(matches!(hash_conflict, Err(BackendError::Conflict(_))));

    let owner_conflict = devices
        .create_approved(DeviceApprovalRequest {
            device_id,
            user_id: user2.id,
            credential_hash: hash_a,
        })
        .await;
    assert!(matches!(owner_conflict, Err(BackendError::Conflict(_))));

    sqlx::query("DELETE FROM devices WHERE id = $1")
        .bind(device_id.0)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM users WHERE id IN ($1, $2)")
        .bind(user1.id.0)
        .bind(user2.id.0)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires an isolated TEST_DATABASE_URL"]
async fn postgres_admin_accounts_crud_and_concurrent_seeding() {
    let _guard = DB_TEST_LOCK.lock().await;
    let pool = connect_and_init().await;
    let admins = PostgresAdminAccountRepository::new(pool.clone());

    sqlx::query("DELETE FROM admin_accounts")
        .execute(&pool)
        .await
        .unwrap();

    let mut handles = Vec::new();
    for i in 0..8 {
        let repo = PostgresAdminAccountRepository::new(pool.clone());
        let username = format!("initial-admin-{i}");
        handles.push(tokio::spawn(async move {
            repo.ensure_initial_account(&username, "initial-hash").await
        }));
    }
    for handle in handles {
        handle.await.unwrap().unwrap();
    }

    let seeded = admins.list().await.unwrap();
    assert_eq!(seeded.len(), 1);
    let initial = seeded[0].clone();
    assert_eq!(initial.password_hash, "initial-hash");

    admins
        .change_password(initial.id, "updated-hash")
        .await
        .unwrap();
    admins
        .ensure_initial_account("should-not-be-created", "other-hash")
        .await
        .unwrap();

    let after_reseed = admins.list().await.unwrap();
    assert_eq!(after_reseed.len(), 1);
    assert_eq!(after_reseed[0].id, initial.id);
    assert_eq!(after_reseed[0].username, initial.username);
    assert_eq!(after_reseed[0].password_hash, "updated-hash");

    let second = admins.create("second-admin", "hash-2").await.unwrap();
    assert_eq!(
        admins.find_by_id(second.id).await.unwrap(),
        Some(second.clone())
    );
    assert_eq!(
        admins.find_by_username("second-admin").await.unwrap(),
        Some(second.clone())
    );
    assert!(
        admins
            .find_by_username("does-not-exist")
            .await
            .unwrap()
            .is_none()
    );

    let duplicate = admins.create("second-admin", "hash-3").await;
    assert!(matches!(duplicate, Err(BackendError::Conflict(_))));

    let unknown_pw = admins.change_password(Uuid::new_v4(), "hash-4").await;
    assert!(matches!(unknown_pw, Err(BackendError::NotFound(_))));

    sqlx::query("DELETE FROM admin_accounts")
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires an isolated TEST_DATABASE_URL"]
async fn postgres_analytics_reconstructs_timeline_and_reads_input_summaries() {
    use std::sync::Arc;
    use timetracker_backend::{analytics::AnalyticsEngine, dashboard::DashboardService};

    let _guard = DB_TEST_LOCK.lock().await;
    let pool = connect_and_init().await;

    let user = UserId(Uuid::new_v4());
    let device = DeviceId(Uuid::new_v4());

    sqlx::query("INSERT INTO users (id, name) VALUES ($1, 'Analytics Test User')")
        .bind(user.0)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO devices (id, user_id, credential_hash) VALUES ($1, $2, $3)")
        .bind(device.0)
        .bind(user.0)
        .bind(sample_hash('c'))
        .execute(&pool)
        .await
        .unwrap();

    let events_repo = PostgresEventRepository::new(pool.clone());
    let base = OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();

    let batch = vec![
        Event {
            id: EventId(Uuid::new_v4()),
            device_id: device,
            occurred_at: base - time::Duration::seconds(10),
            kind: EventKind::SensorHeartbeat {
                observation_type: ObservationType::Idle,
            },
        },
        Event {
            id: EventId(Uuid::new_v4()),
            device_id: device,
            occurred_at: base + time::Duration::seconds(60),
            kind: EventKind::Heartbeat,
        },
        // Событие до начала окна [base, base + 120s] — должно прогреть контекст (DeepWork: timetracker)
        Event {
            id: EventId(Uuid::new_v4()),
            device_id: device,
            occurred_at: base - time::Duration::seconds(30),
            kind: EventKind::Observation(ObservationKind::FocusedApplicationChanged {
                embedding_gemma_2: vec![],
                app_id: "code".to_owned(),
                title: Some("analytics.rs — timetracker — Visual Studio Code".to_owned()),
            }),
        },
        // Бакет ввода внутри окна (колонка `action` для него NULL, читается из `payload`)
        Event {
            id: EventId(Uuid::new_v4()),
            device_id: device,
            occurred_at: base + time::Duration::seconds(10),
            kind: EventKind::Observation(ObservationKind::MouseKeyboardActivitySummary {
                keypress_count: 45,
                mouse_click_count: 2,
                mouse_move_count: 18,
                window_duration_ms: 10_000,
                kinematics: None,
            }),
        },
        // Переход в idle на отметке +80с (итого 80с DeepWork и 40с Idle)
        Event {
            id: EventId(Uuid::new_v4()),
            device_id: device,
            occurred_at: base + time::Duration::seconds(80),
            kind: EventKind::Observation(ObservationKind::IdleChanged { idle: true }),
        },
    ];

    events_repo.insert_batch(user, &batch).await.unwrap();

    let dashboard = DashboardService::new(
        Arc::new(PostgresUserRepository::new(pool.clone())),
        Arc::new(PostgresUserActionRepository::new(pool.clone())),
    )
    .with_analytics(Arc::new(AnalyticsEngine::with_defaults(Arc::new(
        PostgresTelemetrySource::new(pool.clone()),
    ))));

    let report = dashboard
        .user_analytics(
            user,
            TimeRange {
                start: base,
                end: base + time::Duration::seconds(120),
            },
            ClassifierMode::Rules,
        )
        .await
        .unwrap();

    assert_eq!(report.total_tracked_ms, 120_000);
    assert_eq!(report.active_work_ms, 80_000);
    assert_eq!(report.deep_work_ms, 80_000);
    assert_eq!(report.idle_time_ms, 40_000);
    assert_eq!(report.overall_human_confidence, None);
    assert_eq!(report.input_samples.len(), 1);
    let input = &report.input_samples[0];
    assert_eq!(input.end, base + time::Duration::seconds(10));
    assert_eq!(
        (input.duration_ms, input.keys, input.clicks, input.moves),
        (10_000, 45, 2, 18)
    );

    let boundaries = [
        base,
        base + time::Duration::seconds(60),
        base + time::Duration::seconds(120),
    ];
    assert_eq!(
        dashboard.daily_work(user, &boundaries, None).await.unwrap(),
        vec![60_000, 20_000]
    );
    assert_eq!(
        dashboard
            .daily_work(
                user,
                &boundaries,
                Some(&std::collections::HashSet::from([device]))
            )
            .await
            .unwrap(),
        vec![0, 0]
    );

    let later_events = [
        (
            125,
            EventKind::Observation(ObservationKind::MouseKeyboardActivitySummary {
                keypress_count: 0,
                mouse_click_count: 0,
                mouse_move_count: 0,
                window_duration_ms: 5_000,
                kinematics: None,
            }),
        ),
        (
            130,
            EventKind::Observation(ObservationKind::MouseKeyboardActivitySummary {
                keypress_count: 1,
                mouse_click_count: 0,
                mouse_move_count: 0,
                window_duration_ms: 5_000,
                kinematics: None,
            }),
        ),
        (
            140,
            EventKind::Observation(ObservationKind::SystemSleepChanged { sleeping: true }),
        ),
        (145, EventKind::Heartbeat),
        (
            145,
            EventKind::Observation(ObservationKind::BrowserWindowFocusChanged {
                source_id: "browser".into(),
                window_id: Some(1),
                focused: true,
            }),
        ),
        (155, EventKind::CollectorStopped),
    ]
    .map(|(seconds, kind)| Event {
        id: EventId(Uuid::new_v4()),
        device_id: device,
        occurred_at: base + time::Duration::seconds(seconds),
        kind,
    });
    events_repo.insert_batch(user, &later_events).await.unwrap();
    let empty_signal: String =
        sqlx::query_scalar("SELECT work_signal FROM events WHERE device_id = $1 AND id = $2")
            .bind(device.0)
            .bind(later_events[0].id.0)
            .fetch_one(&pool)
            .await
            .unwrap();
    let input_signal: String =
        sqlx::query_scalar("SELECT work_signal FROM events WHERE device_id = $1 AND id = $2")
            .bind(device.0)
            .bind(later_events[1].id.0)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (empty_signal.as_str(), input_signal.as_str()),
        ("empty_input", "input")
    );
    let end = base + time::Duration::seconds(180);
    let report = dashboard
        .user_analytics(user, TimeRange { start: base, end }, ClassifierMode::Rules)
        .await
        .unwrap();
    let totals = dashboard
        .daily_work(user, &[base, boundaries[1], boundaries[2], end], None)
        .await
        .unwrap();
    assert_eq!(totals, vec![60_000, 20_000, 20_000]);
    assert_eq!(totals.iter().sum::<u64>(), report.active_work_ms);

    sqlx::query("DELETE FROM events WHERE user_id = $1")
        .bind(user.0)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM devices WHERE user_id = $1")
        .bind(user.0)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user.0)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires an isolated TEST_DATABASE_URL"]
async fn postgres_tab_corrections_are_scoped_persisted_and_undoable() {
    use std::sync::Arc;
    use timetracker_backend::analytics::{
        ActivityLabel, AnalyticsEngine, TabObservation, TelemetrySource,
    };

    let _guard = DB_TEST_LOCK.lock().await;
    let pool = connect_and_init().await;
    let user = UserId(Uuid::new_v4());
    let other = UserId(Uuid::new_v4());
    let device = DeviceId(Uuid::new_v4());
    sqlx::query("INSERT INTO users (id, name) VALUES ($1, 'Correction owner'), ($2, 'Other')")
        .bind(user.0)
        .bind(other.0)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO devices (id, user_id, credential_hash) VALUES ($1, $2, $3)")
        .bind(device.0)
        .bind(user.0)
        .bind(sample_hash('d'))
        .execute(&pool)
        .await
        .unwrap();

    let start = OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();
    let observation = TabObservation {
        device_id: device,
        event_id: EventId(Uuid::new_v4()),
    };
    let focus_id = EventId(Uuid::new_v4());
    PostgresEventRepository::new(pool.clone())
        .insert_batch(
            user,
            &[
                Event {
                    id: EventId(Uuid::new_v4()),
                    device_id: device,
                    occurred_at: start - time::Duration::seconds(3),
                    kind: EventKind::Heartbeat,
                },
                Event {
                    id: observation.event_id,
                    device_id: device,
                    occurred_at: start - time::Duration::seconds(2),
                    kind: EventKind::Observation(ObservationKind::ActiveBrowserTabChanged {
                        source_id: "test-browser".into(),
                        window_id: 1,
                        tab_id: 2,
                        title: Some("Example PR".into()),
                        domain: Some("github.com".into()),
                        embedding_gemma_2: vec![],
                    }),
                },
                Event {
                    id: focus_id,
                    device_id: device,
                    occurred_at: start - time::Duration::seconds(1),
                    kind: EventKind::Observation(ObservationKind::BrowserWindowFocusChanged {
                        source_id: "test-browser".into(),
                        window_id: Some(1),
                        focused: true,
                    }),
                },
            ],
        )
        .await
        .unwrap();

    let source = Arc::new(PostgresTelemetrySource::new(pool.clone()));
    assert!(
        !source
            .set_tab_correction(other, observation, Some(ActivityLabel::Communication))
            .await
            .unwrap()
    );
    assert!(
        !source
            .set_tab_correction(
                user,
                TabObservation {
                    event_id: focus_id,
                    ..observation
                },
                Some(ActivityLabel::Communication)
            )
            .await
            .unwrap()
    );
    assert!(
        source
            .set_tab_correction(user, observation, Some(ActivityLabel::Distraction))
            .await
            .unwrap()
    );
    assert!(
        source
            .set_tab_correction(user, observation, Some(ActivityLabel::Communication))
            .await
            .unwrap()
    );
    let corrections = source.tab_corrections(user).await.unwrap();
    assert_eq!(corrections.len(), 1);
    assert!(corrections[0].embedding.is_empty());
    assert_eq!(corrections[0].label, ActivityLabel::Communication);
    assert!(source.tab_corrections(other).await.unwrap().is_empty());

    let engine = AnalyticsEngine::with_defaults(source.clone());
    let end = start + time::Duration::seconds(30);
    for mode in [ClassifierMode::Rules, ClassifierMode::Embeddings] {
        let report = engine.analyze_user(user, start, end, mode).await.unwrap();
        assert_eq!(report.communication_ms, 30_000);
        assert_eq!(report.raw_intervals[0].rule_label, ActivityLabel::DeepWork);
        assert_eq!(
            report.raw_intervals[0].corrected_label,
            Some(ActivityLabel::Communication)
        );
        assert_eq!(report.raw_intervals[0].tab_observation, Some(observation));
    }

    assert!(
        source
            .set_tab_correction(user, observation, None)
            .await
            .unwrap()
    );
    assert!(
        source
            .set_tab_correction(user, observation, None)
            .await
            .unwrap()
    );
    let report = engine
        .analyze_user(user, start, end, ClassifierMode::Rules)
        .await
        .unwrap();
    assert_eq!(report.deep_work_ms, 30_000);
    assert_eq!(report.raw_intervals[0].corrected_label, None);
    let report = engine
        .analyze_user(user, start, end, ClassifierMode::Embeddings)
        .await
        .unwrap();
    assert_eq!(report.uncategorized_ms, 30_000);
    assert_eq!(report.deep_work_ms, 0);

    let desktop = TabObservation {
        device_id: device,
        event_id: EventId(Uuid::new_v4()),
    };
    let at = end + time::Duration::seconds(1);
    let model: serde_json::Value =
        serde_json::from_str(include_str!("../src/analytics/activity_head.json")).unwrap();
    let vector: Vec<i16> = model["weights"][0]
        .as_array()
        .unwrap()
        .iter()
        .map(|weight| (weight.as_f64().unwrap() * 1000.0).round() as i16)
        .collect();
    PostgresEventRepository::new(pool)
        .insert_batch(
            user,
            &[Event {
                id: desktop.event_id,
                device_id: device,
                occurred_at: at,
                kind: EventKind::Observation(ObservationKind::FocusedApplicationChanged {
                    app_id: "org.telegram.desktop".into(),
                    title: Some("Project chat".into()),
                    embedding_gemma_2: vector.clone(),
                }),
            }],
        )
        .await
        .unwrap();
    let to = at + time::Duration::seconds(10);
    let report = engine
        .analyze_user(user, at, to, ClassifierMode::Embeddings)
        .await
        .unwrap();
    assert_eq!(report.communication_ms, 10_000);
    assert_eq!(report.raw_intervals[0].tab_observation, Some(desktop));
    let report = engine
        .analyze_user(user, at, to, ClassifierMode::Rules)
        .await
        .unwrap();
    assert_eq!(report.communication_ms, 10_000);

    engine
        .set_app_rule(
            user,
            " ORG.TELEGRAM.DESKTOP ",
            Some(ActivityLabel::DeepWork),
        )
        .await
        .unwrap();
    assert!(source.app_rules(other).await.unwrap().is_empty());
    for mode in [ClassifierMode::Rules, ClassifierMode::Embeddings] {
        let report = engine.analyze_user(user, at, to, mode).await.unwrap();
        assert_eq!(report.deep_work_ms, 10_000);
        assert_eq!(
            report.raw_intervals[0].app_rule_label,
            Some(ActivityLabel::DeepWork)
        );
    }
    assert!(
        source
            .set_tab_correction(user, desktop, Some(ActivityLabel::Distraction))
            .await
            .unwrap()
    );
    let feedback = source.tab_corrections(user).await.unwrap();
    assert_eq!(feedback[0].embedding, vector);
    for mode in [ClassifierMode::Rules, ClassifierMode::Embeddings] {
        let report = engine.analyze_user(user, at, to, mode).await.unwrap();
        assert_eq!(report.distraction_ms, 10_000);
    }
    assert!(
        source
            .set_tab_correction(user, desktop, None)
            .await
            .unwrap()
    );
    let report = engine
        .analyze_user(user, at, to, ClassifierMode::Rules)
        .await
        .unwrap();
    assert_eq!(report.deep_work_ms, 10_000);

    engine
        .set_app_rule(user, "org.telegram.desktop", None)
        .await
        .unwrap();
    let report = engine
        .analyze_user(user, at, to, ClassifierMode::Rules)
        .await
        .unwrap();
    assert_eq!(report.communication_ms, 10_000);
}

#[tokio::test]
#[ignore = "requires an isolated TEST_DATABASE_URL"]
async fn postgres_user_actions_page_matches_unpaginated_and_fetch_stream_warmup() {
    use timetracker_backend::analytics::TelemetrySource;

    let _guard = DB_TEST_LOCK.lock().await;
    let pool = connect_and_init().await;
    let user = UserId(Uuid::new_v4());
    let dev_a = DeviceId(Uuid::new_v4());
    let dev_b = DeviceId(Uuid::new_v4());
    sqlx::query("INSERT INTO users (id, name) VALUES ($1, 'Pagination Test')")
        .bind(user.0)
        .execute(&pool)
        .await
        .unwrap();
    for dev in [dev_a, dev_b] {
        sqlx::query("INSERT INTO devices (id, user_id, credential_hash) VALUES ($1, $2, $3)")
            .bind(dev.0)
            .bind(user.0)
            .bind(sample_hash('c'))
            .execute(&pool)
            .await
            .unwrap();
    }

    let start = OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();
    let end = start + time::Duration::seconds(500);
    let mut batch = Vec::new();
    // 16 preceding actions across both devices (more than PRECEDING_ACTIONS_LIMIT = 10),
    // including equal timestamps and ignored/heartbeat/input events for warmup checks.
    for i in 0..16_i64 {
        let occurred_at = start - time::Duration::seconds(100 - (i / 2) * 5);
        let device_id = if i % 2 == 0 { dev_a } else { dev_b };
        batch.push(Event {
            id: EventId(Uuid::new_v4()),
            device_id,
            occurred_at,
            kind: if i % 4 == 0 {
                EventKind::Observation(ObservationKind::FocusedApplicationChanged {
                    app_id: format!("app-{i}"),
                    title: Some(format!("title-{i}")),
                    embedding_gemma_2: vec![],
                })
            } else {
                EventKind::Heartbeat
            },
        });
    }
    // 1 preceding AdapterStatus (must be skipped by fetch_stream) and 1 preceding input summary
    // (must be excluded from state warmup).
    batch.push(Event {
        id: EventId(Uuid::new_v4()),
        device_id: dev_a,
        occurred_at: start - time::Duration::seconds(1),
        kind: EventKind::AdapterStatus {
            adapter_id: "browser".into(),
            observation_type: ObservationType::BrowserActivity,
            status: AdapterStatus::Available,
        },
    });
    batch.push(Event {
        id: EventId(Uuid::new_v4()),
        device_id: dev_a,
        occurred_at: start - time::Duration::seconds(2),
        kind: EventKind::Observation(ObservationKind::MouseKeyboardActivitySummary {
            keypress_count: 5,
            mouse_click_count: 1,
            mouse_move_count: 10,
            window_duration_ms: 10_000,
            kinematics: None,
        }),
    });
    // 26 in-range events across both devices, including equal timestamps and AdapterStatus.
    for i in 0..26_i64 {
        let occurred_at = start + time::Duration::seconds((i / 2) * 10);
        let device_id = if i % 2 == 0 { dev_a } else { dev_b };
        let kind = match i % 5 {
            0 => EventKind::Observation(ObservationKind::FocusedApplicationChanged {
                app_id: "jetbrains-rustrover".into(),
                title: Some(format!("TimeTracker – file_{i}.rs")),
                embedding_gemma_2: vec![],
            }),
            1 => EventKind::AdapterStatus {
                adapter_id: "browser".into(),
                observation_type: ObservationType::BrowserActivity,
                status: AdapterStatus::Available,
            },
            _ => EventKind::Heartbeat,
        };
        batch.push(Event {
            id: EventId(Uuid::new_v4()),
            device_id,
            occurred_at,
            kind,
        });
    }

    PostgresEventRepository(pool.clone())
        .insert_batch(user, &batch)
        .await
        .unwrap();

    let repo = PostgresUserActionRepository(pool.clone());
    let range = TimeRange { start, end };
    let mut expected = repo.user_actions(user, range).await.unwrap();
    let preceding = repo.preceding_actions(user, start).await.unwrap();
    let mut seen = std::collections::HashSet::new();
    expected.retain(|a| seen.insert(a.id));
    for a in preceding {
        if seen.insert(a.id) {
            expected.push(a);
        }
    }
    expected.sort_by(|a, b| a.occurred_at.cmp(&b.occurred_at).then(a.id.0.cmp(&b.id.0)));

    for limit in [4_u32, 10, 100] {
        let mut collected = Vec::new();
        let mut offset = 0_u32;
        loop {
            let (page, total) = repo
                .user_actions_page(user, range, offset, limit)
                .await
                .unwrap();
            assert_eq!(total as usize, expected.len());
            if page.is_empty() {
                break;
            }
            offset += page.len() as u32;
            collected.extend(page);
        }
        assert_eq!(collected, expected, "pagination mismatch for limit={limit}");

        let (past_end, total) = repo
            .user_actions_page(user, range, expected.len() as u32 + 10, limit)
            .await
            .unwrap();
        assert!(past_end.is_empty());
        assert_eq!(total as usize, expected.len());
    }

    // Verify fetch_stream returns identical warmup & in-range events compared to the old semantics.
    let source = PostgresTelemetrySource::new(pool);
    let telemetry = source.fetch_stream(user, start, end).await.unwrap();
    assert!(!telemetry.is_empty());
    let focus_before_start = telemetry
        .iter()
        .filter(|e| {
            e.occurred_at < start
                && matches!(
                    e.kind,
                    timetracker_backend::analytics::TelemetryKind::WindowFocus { .. }
                )
        })
        .count();
    assert_eq!(focus_before_start, 4);
    let inputs_before_start = telemetry
        .iter()
        .filter(|e| {
            e.occurred_at < start
                && matches!(
                    e.kind,
                    timetracker_backend::analytics::TelemetryKind::InputSummary(_)
                )
        })
        .count();
    assert_eq!(inputs_before_start, 0);
}

#[tokio::test]
#[ignore = "requires an isolated TEST_DATABASE_URL"]
async fn postgres_user_roles_and_online_users() {
    use timetracker_backend::analytics::TelemetrySource;

    let _guard = DB_TEST_LOCK.lock().await;
    let pool = connect_and_init().await;
    let users = PostgresUserRepository(pool.clone());
    let alice = users.create_user("Role Alice").await.unwrap();
    let bob = users.create_user("Role Bob").await.unwrap();
    assert_eq!(alice.role, None);

    let updated = users
        .update_user_role(alice.id, Some("Backend"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated.role.as_deref(), Some("Backend"));
    assert_eq!(
        users
            .find_user(alice.id)
            .await
            .unwrap()
            .unwrap()
            .role
            .as_deref(),
        Some("Backend")
    );
    let cleared = users
        .update_user_role(alice.id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cleared.role, None);

    let dev = DeviceId(Uuid::new_v4());
    sqlx::query("INSERT INTO devices (id, user_id, credential_hash) VALUES ($1, $2, $3)")
        .bind(dev.0)
        .bind(bob.id.0)
        .bind(sample_hash('d'))
        .execute(&pool)
        .await
        .unwrap();
    let now = OffsetDateTime::now_utc();
    PostgresEventRepository(pool.clone())
        .insert_batch(
            bob.id,
            &[Event {
                id: EventId(Uuid::new_v4()),
                device_id: dev,
                occurred_at: now,
                kind: EventKind::Heartbeat,
            }],
        )
        .await
        .unwrap();

    let online = PostgresTelemetrySource::new(pool)
        .online_users(now - time::Duration::seconds(90))
        .await
        .unwrap();
    assert!(online.contains(&bob.id));
    assert!(!online.contains(&alice.id));
}
