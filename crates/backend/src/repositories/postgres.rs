use async_trait::async_trait;
use futures_util::TryStreamExt;
use sqlx::{PgPool, types::Json};
use std::collections::HashSet;
use time::OffsetDateTime;
use timetracker_model::{DeviceId, Event, EventId, EventKind, ObservationKind, UserId};

use crate::auth::{AdminAccountRecord, DeviceRecord};
use crate::{
    BackendError,
    analytics::{ActivityLabel, AnalyticsError, TabCorrection, TabObservation},
    dashboard::{TimeRange, UserAction, UserActionKind, UserSummary},
    repositories::{DeviceRepository, EventRepository, UserActionRepository, UserRepository},
};

pub struct PostgresDeviceRepository(pub PgPool);
pub struct PostgresEventRepository(pub PgPool);
pub struct PostgresUserRepository(pub PgPool);
pub struct PostgresUserActionRepository(pub PgPool);

impl PostgresDeviceRepository {
    pub fn new(pool: PgPool) -> Self {
        Self(pool)
    }
}

impl PostgresEventRepository {
    pub fn new(pool: PgPool) -> Self {
        Self(pool)
    }
}

impl PostgresUserRepository {
    pub fn new(pool: PgPool) -> Self {
        Self(pool)
    }
}

impl PostgresUserActionRepository {
    pub fn new(pool: PgPool) -> Self {
        Self(pool)
    }
}

fn is_valid_credential_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[async_trait]
impl DeviceRepository for PostgresDeviceRepository {
    async fn find(
        &self,
        device_id: timetracker_model::DeviceId,
    ) -> Result<Option<crate::auth::DeviceRecord>, BackendError> {
        Ok(sqlx::query_as::<_, (uuid::Uuid, uuid::Uuid, String)>(
            "SELECT id, user_id, credential_hash FROM devices WHERE id = $1",
        )
        .bind(device_id.0)
        .fetch_optional(&self.0)
        .await?
        .map(|(id, user_id, credential_hash)| DeviceRecord {
            device_id: DeviceId(id),
            user_id: UserId(user_id),
            credential_hash,
        }))
    }
    async fn list(&self) -> Result<Vec<crate::auth::DeviceRecord>, BackendError> {
        Ok(sqlx::query_as::<_, (uuid::Uuid, uuid::Uuid, String)>(
            "SELECT id, user_id, credential_hash FROM devices ORDER BY user_id, id",
        )
        .fetch_all(&self.0)
        .await?
        .into_iter()
        .map(|(id, user_id, credential_hash)| DeviceRecord {
            device_id: DeviceId(id),
            user_id: UserId(user_id),
            credential_hash,
        })
        .collect())
    }
    async fn create_approved(
        &self,
        request: timetracker_model::auth::DeviceApprovalRequest,
    ) -> Result<crate::auth::DeviceRecord, BackendError> {
        if !is_valid_credential_hash(&request.credential_hash) {
            return Err(BackendError::Validation(
                "credential_hash must be a 64-character lowercase hex string".into(),
            ));
        }

        let user_exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE id = $1)")
                .bind(request.user_id.0)
                .fetch_one(&self.0)
                .await?;
        if !user_exists {
            return Err(BackendError::NotFound(format!(
                "user {} does not exist",
                request.user_id.0
            )));
        }

        let inserted = sqlx::query_as::<_, (uuid::Uuid, uuid::Uuid, String)>(
            "INSERT INTO devices (id, user_id, credential_hash) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (id) DO NOTHING \
             RETURNING id, user_id, credential_hash",
        )
        .bind(request.device_id.0)
        .bind(request.user_id.0)
        .bind(&request.credential_hash)
        .fetch_optional(&self.0)
        .await
        .map_err(|error| {
            if error
                .as_database_error()
                .is_some_and(|db_err| db_err.is_foreign_key_violation())
            {
                BackendError::NotFound(format!("user {} does not exist", request.user_id.0))
            } else {
                BackendError::from(error)
            }
        })?;

        if let Some((id, user_id, credential_hash)) = inserted {
            return Ok(DeviceRecord {
                device_id: DeviceId(id),
                user_id: UserId(user_id),
                credential_hash,
            });
        }

        let existing = self.find(request.device_id).await?.ok_or_else(|| {
            BackendError::Conflict(format!(
                "device {} already exists with conflicting attributes",
                request.device_id.0
            ))
        })?;

        if existing.user_id == request.user_id
            && existing.credential_hash == request.credential_hash
        {
            Ok(existing)
        } else {
            Err(BackendError::Conflict(format!(
                "device {} is already registered with different owner or credentials",
                request.device_id.0
            )))
        }
    }

    async fn owner_of(&self, device_id: DeviceId) -> Result<Option<UserId>, BackendError> {
        Ok(
            sqlx::query_scalar::<_, uuid::Uuid>("SELECT user_id FROM devices WHERE id = $1")
                .bind(device_id.0)
                .fetch_optional(&self.0)
                .await?
                .map(UserId),
        )
    }
}

#[async_trait]
impl EventRepository for PostgresEventRepository {
    async fn insert_batch(
        &self,
        user_id: UserId,
        events: &[Event],
    ) -> Result<Vec<EventId>, BackendError> {
        let mut transaction = self.0.begin().await?;
        let mut accepted = Vec::with_capacity(events.len());
        for event in events {
            let id: Option<uuid::Uuid> = sqlx::query_scalar("INSERT INTO events (id, user_id, device_id, occurred_at, payload, action) VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (device_id, id) DO UPDATE SET id = EXCLUDED.id WHERE events.user_id = EXCLUDED.user_id AND events.payload = EXCLUDED.payload RETURNING id")
                .bind(event.id.0).bind(user_id.0).bind(event.device_id.0).bind(event.occurred_at)
                .bind(Json(event)).bind(action(event).map(Json)).fetch_optional(&mut *transaction).await?;
            accepted.push(EventId(id.ok_or_else(|| {
                BackendError::Internal(
                    "event ID is already associated with different event data".into(),
                )
            })?));
        }
        transaction.commit().await?;
        Ok(accepted)
    }
}

#[async_trait]
impl UserRepository for PostgresUserRepository {
    async fn create_user(&self, name: &str) -> Result<UserSummary, BackendError> {
        if name.trim().is_empty() {
            return Err(BackendError::Validation(
                "user name must not be empty".into(),
            ));
        }
        let id = uuid::Uuid::new_v4();
        let (id, name, role) = sqlx::query_as::<_, (uuid::Uuid, String, Option<String>)>(
            "INSERT INTO users (id, name) VALUES ($1, $2) RETURNING id, name, role",
        )
        .bind(id)
        .bind(name)
        .fetch_one(&self.0)
        .await?;
        Ok(UserSummary {
            id: UserId(id),
            name,
            role,
        })
    }

    async fn list_users(&self) -> Result<Vec<UserSummary>, BackendError> {
        Ok(sqlx::query_as::<_, (uuid::Uuid, String, Option<String>)>(
            "SELECT id, name, role FROM users ORDER BY name, id",
        )
        .fetch_all(&self.0)
        .await?
        .into_iter()
        .map(|(id, name, role)| UserSummary {
            id: UserId(id),
            name,
            role,
        })
        .collect())
    }

    async fn find_user(&self, user_id: UserId) -> Result<Option<UserSummary>, BackendError> {
        Ok(sqlx::query_as::<_, (uuid::Uuid, String, Option<String>)>(
            "SELECT id, name, role FROM users WHERE id = $1",
        )
        .bind(user_id.0)
        .fetch_optional(&self.0)
        .await?
        .map(|(id, name, role)| UserSummary {
            id: UserId(id),
            name,
            role,
        }))
    }

    async fn update_user_role(
        &self,
        user_id: UserId,
        role: Option<&str>,
    ) -> Result<Option<UserSummary>, BackendError> {
        Ok(sqlx::query_as::<_, (uuid::Uuid, String, Option<String>)>(
            "UPDATE users SET role = $2 WHERE id = $1 RETURNING id, name, role",
        )
        .bind(user_id.0)
        .bind(role)
        .fetch_optional(&self.0)
        .await?
        .map(|(id, name, role)| UserSummary {
            id: UserId(id),
            name,
            role,
        }))
    }
}

#[async_trait]
impl UserActionRepository for PostgresUserActionRepository {
    async fn user_actions(
        &self,
        user_id: UserId,
        range: TimeRange,
    ) -> Result<Vec<UserAction>, BackendError> {
        Ok(sqlx::query_scalar::<_, Json<UserAction>>("SELECT action FROM events WHERE user_id = $1 AND occurred_at >= $2 AND occurred_at <= $3 AND action IS NOT NULL ORDER BY occurred_at, id")
            .bind(user_id.0).bind(range.start).bind(range.end).fetch_all(&self.0).await?.into_iter().map(|Json(action)| action).collect())
    }

    async fn preceding_actions(
        &self,
        user_id: UserId,
        before: OffsetDateTime,
    ) -> Result<Vec<UserAction>, BackendError> {
        Ok(sqlx::query_scalar::<_, Json<UserAction>>("SELECT action FROM events WHERE user_id = $1 AND occurred_at < $2 AND action IS NOT NULL ORDER BY occurred_at DESC, id DESC LIMIT $3")
            .bind(user_id.0).bind(before).bind(i64::from(crate::dashboard::PRECEDING_ACTIONS_LIMIT)).fetch_all(&self.0).await?.into_iter().map(|Json(action)| action).collect())
    }

    async fn user_actions_page(
        &self,
        user_id: UserId,
        range: TimeRange,
        offset: u32,
        limit: u32,
    ) -> Result<(Vec<UserAction>, u32), BackendError> {
        let offset_usize = offset as usize;
        let limit_usize = limit as usize;
        let preceding_limit = crate::dashboard::PRECEDING_ACTIONS_LIMIT as usize;

        let preceding_fut = async {
            if offset_usize >= preceding_limit {
                let count: i64 = sqlx::query_scalar(
                    "SELECT COUNT(DISTINCT id) FROM ( \
                         SELECT id \
                         FROM events \
                         WHERE user_id = $1 AND occurred_at < $2 AND action IS NOT NULL \
                         ORDER BY occurred_at DESC, id DESC \
                         LIMIT $3 \
                     ) p",
                )
                .bind(user_id.0)
                .bind(range.start)
                .bind(i64::from(crate::dashboard::PRECEDING_ACTIONS_LIMIT))
                .fetch_one(&self.0)
                .await?;
                Ok::<(Vec<UserAction>, usize), sqlx::Error>((Vec::new(), count.max(0) as usize))
            } else {
                let mut rows: Vec<UserAction> = sqlx::query_scalar::<_, Json<UserAction>>(
                    "SELECT e.action \
                     FROM ( \
                         SELECT device_id, id, occurred_at \
                         FROM events \
                         WHERE user_id = $1 AND occurred_at < $2 AND action IS NOT NULL \
                         ORDER BY occurred_at DESC, id DESC \
                         LIMIT $3 \
                     ) p \
                     JOIN events e ON e.device_id = p.device_id AND e.id = p.id \
                     ORDER BY p.occurred_at DESC, p.id DESC",
                )
                .bind(user_id.0)
                .bind(range.start)
                .bind(i64::from(crate::dashboard::PRECEDING_ACTIONS_LIMIT))
                .fetch_all(&self.0)
                .await?
                .into_iter()
                .map(|Json(action)| action)
                .collect();
                let mut seen = HashSet::new();
                rows.retain(|action| seen.insert(action.id));
                rows.sort_by(|a, b| a.occurred_at.cmp(&b.occurred_at).then(a.id.0.cmp(&b.id.0)));
                let len = rows.len();
                Ok((rows, len))
            }
        };

        let in_range_count_fut = async {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) \
                 FROM events \
                 WHERE user_id = $1 AND occurred_at >= $2 AND occurred_at <= $3 AND action IS NOT NULL",
            )
            .bind(user_id.0)
            .bind(range.start)
            .bind(range.end)
            .fetch_one(&self.0)
            .await?;
            Ok::<usize, sqlx::Error>(count.max(0) as usize)
        };

        let ((preceding_items, preceding_len), in_range_count) =
            tokio::try_join!(preceding_fut, in_range_count_fut)?;

        let total = u32::try_from(preceding_len.saturating_add(in_range_count)).unwrap_or(u32::MAX);

        let mut items: Vec<UserAction> = preceding_items
            .into_iter()
            .skip(offset_usize)
            .take(limit_usize)
            .collect();
        let remaining = limit_usize.saturating_sub(items.len());
        if remaining > 0 {
            let in_range_offset = offset_usize.saturating_sub(preceding_len);
            if in_range_offset < in_range_count {
                let page: Vec<UserAction> = sqlx::query_scalar::<_, Json<UserAction>>(
                    "SELECT e.action \
                     FROM ( \
                         SELECT device_id, id, occurred_at \
                         FROM events \
                         WHERE user_id = $1 AND occurred_at >= $2 AND occurred_at <= $3 AND action IS NOT NULL \
                         ORDER BY occurred_at ASC, id ASC \
                         LIMIT $4 OFFSET $5 \
                     ) page \
                     JOIN events e ON e.device_id = page.device_id AND e.id = page.id \
                     ORDER BY page.occurred_at ASC, page.id ASC",
                )
                .bind(user_id.0)
                .bind(range.start)
                .bind(range.end)
                .bind(remaining as i64)
                .bind(in_range_offset as i64)
                .fetch_all(&self.0)
                .await?
                .into_iter()
                .map(|Json(action)| action)
                .collect();
                items.extend(page);
            }
        }

        Ok((items, total))
    }
}

fn action(event: &Event) -> Option<UserAction> {
    let kind = match &event.kind {
        EventKind::CollectorStarted => UserActionKind::CollectorStarted,
        EventKind::CollectorStopped => UserActionKind::CollectorStopped,
        EventKind::Heartbeat => UserActionKind::Heartbeat,
        EventKind::SensorHeartbeat { observation_type } => UserActionKind::SensorHeartbeat {
            observation_type: *observation_type,
        },
        EventKind::Observation(ObservationKind::IdleChanged { idle }) => {
            UserActionKind::IdleChanged { idle: *idle }
        }
        EventKind::Observation(ObservationKind::FocusedApplicationChanged {
            app_id,
            title,
            ..
        }) => UserActionKind::FocusedApplicationChanged {
            app_id: app_id.clone(),
            title: title.clone(),
        },
        EventKind::AdapterStatus {
            adapter_id,
            observation_type,
            status,
        } => UserActionKind::AdapterStatus {
            adapter_id: adapter_id.clone(),
            observation_type: *observation_type,
            status: status.clone(),
        },
        // The dashboard's action model does not include individual input or sleep events.
        EventKind::Observation(_) => return None,
    };
    Some(UserAction {
        id: event.id,
        device_id: event.device_id,
        occurred_at: event.occurred_at,
        kind,
    })
}

pub struct PostgresAdminAccountRepository(pub PgPool);

impl PostgresAdminAccountRepository {
    pub fn new(pool: PgPool) -> Self {
        Self(pool)
    }
}

#[async_trait]
impl super::AdminAccountRepository for PostgresAdminAccountRepository {
    async fn find_by_id(
        &self,
        id: uuid::Uuid,
    ) -> Result<Option<crate::auth::AdminAccountRecord>, BackendError> {
        Ok(sqlx::query_as::<_, (uuid::Uuid, String, String)>(
            "SELECT id, username, password_hash FROM admin_accounts WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.0)
        .await?
        .map(|(id, username, password_hash)| AdminAccountRecord {
            id,
            username,
            password_hash,
        }))
    }
    async fn find_by_username(
        &self,
        username: &str,
    ) -> Result<Option<crate::auth::AdminAccountRecord>, BackendError> {
        Ok(sqlx::query_as::<_, (uuid::Uuid, String, String)>(
            "SELECT id, username, password_hash FROM admin_accounts WHERE username = $1",
        )
        .bind(username)
        .fetch_optional(&self.0)
        .await?
        .map(|(id, username, password_hash)| AdminAccountRecord {
            id,
            username,
            password_hash,
        }))
    }
    async fn list(&self) -> Result<Vec<crate::auth::AdminAccountRecord>, BackendError> {
        Ok(sqlx::query_as::<_, (uuid::Uuid, String, String)>(
            "SELECT id, username, password_hash FROM admin_accounts ORDER BY username, id",
        )
        .fetch_all(&self.0)
        .await?
        .into_iter()
        .map(|(id, username, password_hash)| AdminAccountRecord {
            id,
            username,
            password_hash,
        })
        .collect())
    }
    async fn create(
        &self,
        username: &str,
        password_hash: &str,
    ) -> Result<crate::auth::AdminAccountRecord, BackendError> {
        if username.trim().is_empty() {
            return Err(BackendError::Validation(
                "username must not be empty".into(),
            ));
        }
        if password_hash.is_empty() {
            return Err(BackendError::Validation(
                "password_hash must not be empty".into(),
            ));
        }

        let id = uuid::Uuid::new_v4();
        let (id, username, password_hash) = sqlx::query_as::<_, (uuid::Uuid, String, String)>(
            "INSERT INTO admin_accounts (id, username, password_hash) \
             VALUES ($1, $2, $3) \
             RETURNING id, username, password_hash",
        )
        .bind(id)
        .bind(username)
        .bind(password_hash)
        .fetch_one(&self.0)
        .await?;

        Ok(AdminAccountRecord {
            id,
            username,
            password_hash,
        })
    }
    async fn change_password(
        &self,
        id: uuid::Uuid,
        password_hash: &str,
    ) -> Result<(), BackendError> {
        if password_hash.is_empty() {
            return Err(BackendError::Validation(
                "password_hash must not be empty".into(),
            ));
        }

        let result = sqlx::query("UPDATE admin_accounts SET password_hash = $2 WHERE id = $1")
            .bind(id)
            .bind(password_hash)
            .execute(&self.0)
            .await?;

        if result.rows_affected() == 0 {
            return Err(BackendError::NotFound(format!(
                "admin account {id} not found"
            )));
        }

        Ok(())
    }
    async fn ensure_initial_account(
        &self,
        username: &str,
        password_hash: &str,
    ) -> Result<(), BackendError> {
        if username.trim().is_empty() {
            return Err(BackendError::Validation(
                "username must not be empty".into(),
            ));
        }
        if password_hash.is_empty() {
            return Err(BackendError::Validation(
                "password_hash must not be empty".into(),
            ));
        }

        let mut transaction = self.0.begin().await?;
        // Serialize concurrent startups and prevent races with admin creation.
        sqlx::query("LOCK TABLE admin_accounts IN EXCLUSIVE MODE")
            .execute(&mut *transaction)
            .await?;

        let has_accounts: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM admin_accounts)")
            .fetch_one(&mut *transaction)
            .await?;

        if !has_accounts {
            sqlx::query(
                "INSERT INTO admin_accounts (id, username, password_hash) VALUES ($1, $2, $3)",
            )
            .bind(uuid::Uuid::new_v4())
            .bind(username)
            .bind(password_hash)
            .execute(&mut *transaction)
            .await?;
        }

        transaction.commit().await?;
        Ok(())
    }
}

pub struct PostgresTelemetrySource(pub PgPool);

impl PostgresTelemetrySource {
    pub fn new(pool: PgPool) -> Self {
        Self(pool)
    }
}

#[async_trait]
impl crate::analytics::TelemetrySource for PostgresTelemetrySource {
    async fn app_rules(
        &self,
        user_id: UserId,
    ) -> Result<Vec<(String, ActivityLabel)>, AnalyticsError> {
        let rows = sqlx::query_as::<_, (String, Json<ActivityLabel>)>(
            "SELECT app_id, to_jsonb(label) FROM activity_app_rules WHERE user_id = $1",
        )
        .bind(user_id.0)
        .fetch_all(&self.0)
        .await
        .map_err(|err| AnalyticsError::Source(err.to_string()))?;
        Ok(rows
            .into_iter()
            .map(|(app, Json(label))| (app, label))
            .collect())
    }

    async fn set_app_rule(
        &self,
        user_id: UserId,
        app_id: &str,
        label: Option<ActivityLabel>,
    ) -> Result<(), AnalyticsError> {
        let result = if let Some(label) = label {
            sqlx::query(
                "INSERT INTO activity_app_rules (user_id, app_id, label)
                 VALUES ($1, $2, $3::jsonb #>> '{}')
                 ON CONFLICT (user_id, app_id) DO UPDATE SET label = EXCLUDED.label",
            )
            .bind(user_id.0)
            .bind(app_id)
            .bind(Json(label))
            .execute(&self.0)
            .await
        } else {
            sqlx::query("DELETE FROM activity_app_rules WHERE user_id = $1 AND app_id = $2")
                .bind(user_id.0)
                .bind(app_id)
                .execute(&self.0)
                .await
        };
        result
            .map(|_| ())
            .map_err(|err| AnalyticsError::Source(err.to_string()))
    }

    async fn tab_corrections(&self, user_id: UserId) -> Result<Vec<TabCorrection>, AnalyticsError> {
        let rows = sqlx::query_as::<_, (uuid::Uuid, uuid::Uuid, Json<ActivityLabel>, Json<Vec<i16>>)>(
            "SELECT c.device_id, c.event_id, to_jsonb(c.label),
                    CASE WHEN row_number() OVER (ORDER BY c.updated_at DESC, c.event_id, c.device_id) <= 128
                         THEN coalesce(e.payload #> '{kind,Observation,ActiveBrowserTabChanged,embedding_gemma_2}',
                                       e.payload #> '{kind,Observation,ActiveBrowserTabTitleChanged,embedding_gemma_2}',
                                       e.payload #> '{kind,Observation,FocusedApplicationChanged,embedding_gemma_2}',
                                       '[]'::jsonb)
                         ELSE '[]'::jsonb END
             FROM tab_corrections c JOIN events e ON e.device_id = c.device_id AND e.id = c.event_id
             WHERE c.user_id = $1
             ORDER BY c.updated_at DESC, c.event_id, c.device_id",
        )
        .bind(user_id.0)
        .fetch_all(&self.0)
        .await
        .map_err(|err| AnalyticsError::Source(err.to_string()))?;
        Ok(rows
            .into_iter()
            .map(
                |(device_id, event_id, Json(label), Json(embedding))| TabCorrection {
                    observation: TabObservation {
                        device_id: DeviceId(device_id),
                        event_id: EventId(event_id),
                    },
                    label,
                    embedding,
                },
            )
            .collect())
    }

    async fn set_tab_correction(
        &self,
        user_id: UserId,
        observation: TabObservation,
        label: Option<ActivityLabel>,
    ) -> Result<bool, AnalyticsError> {
        if let Some(label) = label {
            let result = sqlx::query(
                "INSERT INTO tab_corrections (user_id, device_id, event_id, label)
                 SELECT user_id, device_id, id, $4::jsonb #>> '{}'
                 FROM events WHERE user_id = $1 AND device_id = $2 AND id = $3
                 AND ((payload->'kind'->'Observation') ?| ARRAY['ActiveBrowserTabChanged', 'ActiveBrowserTabTitleChanged', 'FocusedApplicationChanged'])
                 ON CONFLICT (user_id, device_id, event_id) DO UPDATE
                 SET label = EXCLUDED.label, updated_at = CURRENT_TIMESTAMP",
            )
            .bind(user_id.0).bind(observation.device_id.0).bind(observation.event_id.0).bind(Json(label))
            .execute(&self.0).await.map_err(|err| AnalyticsError::Source(err.to_string()))?;
            return Ok(result.rows_affected() == 1);
        }
        sqlx::query(
            "DELETE FROM tab_corrections WHERE user_id = $1 AND device_id = $2 AND event_id = $3",
        )
        .bind(user_id.0)
        .bind(observation.device_id.0)
        .bind(observation.event_id.0)
        .execute(&self.0)
        .await
        .map_err(|err| AnalyticsError::Source(err.to_string()))?;
        Ok(true)
    }

    async fn fetch_work_stream(
        &self,
        user_id: UserId,
        start: OffsetDateTime,
        end: OffsetDateTime,
        excluded_devices: Option<&HashSet<DeviceId>>,
    ) -> Result<Vec<crate::analytics::TelemetryEvent>, AnalyticsError> {
        use crate::analytics::{InputBucket, TelemetryEvent, TelemetryKind};

        let excluded: Vec<_> = excluded_devices
            .into_iter()
            .flatten()
            .map(|device| device.0)
            .collect();
        // Preserve the full report's preceding-state window, but project only
        // signals that affect session/idle state and heartbeat coverage.
        let mut rows = sqlx::query_as::<_, (uuid::Uuid, OffsetDateTime, String)>(
            r#"WITH candidates AS (
                SELECT e.device_id, e.occurred_at, e.id, e.work_signal
                FROM devices d
                CROSS JOIN LATERAL (
                    SELECT device_id, occurred_at, id, work_signal
                    FROM events
                    WHERE user_id = $1 AND device_id = d.id AND occurred_at < $2
                      AND work_signal NOT IN ('heartbeat', 'ignored', 'input', 'empty_input')
                    ORDER BY occurred_at DESC, id DESC
                    LIMIT 20
                ) e
                WHERE d.user_id = $1 AND NOT (d.id = ANY($5))
                UNION ALL
                SELECT device_id, occurred_at, id, work_signal
                FROM events
                WHERE user_id = $1 AND occurred_at > $3 AND occurred_at <= $4
                  AND NOT (device_id = ANY($5))
                  AND work_signal IN ('heartbeat', 'start', 'stop', 'idle', 'active', 'input', 'empty_input')
                  AND (occurred_at >= $2 OR work_signal = 'heartbeat')
            )
            SELECT device_id, occurred_at, work_signal FROM candidates
            WHERE work_signal NOT IN ('other', 'ignored')
              AND (work_signal <> 'empty_input' OR occurred_at = $2)
            ORDER BY occurred_at, id"#,
        )
        .bind(user_id.0)
        .bind(start)
        .bind(start - crate::analytics::HEARTBEAT_TIMEOUT)
        .bind(end)
        .bind(&excluded)
        .fetch(&self.0);

        let mut events = Vec::new();
        while let Some((device_id, occurred_at, signal)) = rows
            .try_next()
            .await
            .map_err(|err| AnalyticsError::Source(err.to_string()))?
        {
            let kind = match signal.as_str() {
                "heartbeat" => TelemetryKind::Heartbeat,
                "start" | "stop" => TelemetryKind::SessionBoundary {
                    active: signal == "start",
                },
                "active" | "idle" => TelemetryKind::IdleState {
                    is_idle: signal == "idle",
                },
                "input" | "empty_input" => TelemetryKind::InputSummary(InputBucket {
                    occurred_at,
                    duration: std::time::Duration::ZERO,
                    keypress_count: u64::from(signal == "input"),
                    mouse_click_count: 0,
                    mouse_move_count: 0,
                    kinematics: None,
                }),
                _ => {
                    return Err(AnalyticsError::Source(format!(
                        "unknown work signal: {signal}"
                    )));
                }
            };
            events.push(TelemetryEvent {
                device_id: DeviceId(device_id),
                occurred_at,
                kind,
            });
        }
        Ok(events)
    }

    async fn online_users(&self, since: OffsetDateTime) -> Result<HashSet<UserId>, AnalyticsError> {
        let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT u.id \
             FROM users u \
             WHERE EXISTS ( \
                 SELECT 1 \
                 FROM events e \
                 WHERE e.user_id = u.id \
                   AND e.occurred_at >= $1 \
                   AND e.work_signal = 'heartbeat' \
                 LIMIT 1 \
             )",
        )
        .bind(since)
        .fetch_all(&self.0)
        .await
        .map_err(|err| AnalyticsError::Source(err.to_string()))?;
        Ok(ids.into_iter().map(UserId).collect())
    }

    async fn fetch_stream(
        &self,
        user_id: UserId,
        start: OffsetDateTime,
        end: OffsetDateTime,
    ) -> Result<Vec<crate::analytics::TelemetryEvent>, crate::analytics::AnalyticsError> {
        let map_db_err =
            |err: sqlx::Error| crate::analytics::AnalyticsError::Source(err.to_string());

        // 1. Загружаем последние значимые события состояния до `start` для каждого устройства отдельно
        let preceding_fut = sqlx::query_scalar::<_, Json<Event>>(
            "SELECT e.payload \
             FROM devices d \
             CROSS JOIN LATERAL ( \
                 SELECT payload, occurred_at, id \
                 FROM events \
                 WHERE user_id = $1 \
                   AND device_id = d.id \
                   AND occurred_at < $2 \
                   AND work_signal NOT IN ('heartbeat', 'ignored', 'input', 'empty_input') \
                 ORDER BY occurred_at DESC, id DESC \
                 LIMIT 20 \
             ) e \
             WHERE d.user_id = $1 \
             ORDER BY e.occurred_at ASC, e.id ASC",
        )
        .bind(user_id.0)
        .bind(start)
        .fetch_all(&self.0);

        let preceding_heartbeats_fut = sqlx::query_scalar::<_, Json<Event>>(
            "SELECT payload FROM events \
             WHERE user_id = $1 AND occurred_at > $2 AND occurred_at < $3 \
               AND work_signal = 'heartbeat'",
        )
        .bind(user_id.0)
        .bind(start - crate::analytics::HEARTBEAT_TIMEOUT)
        .bind(start)
        .fetch_all(&self.0);

        // 2. Загружаем все события внутри целевого окна [start, end]
        let in_range_fut = sqlx::query_scalar::<_, Json<Event>>(
            "SELECT payload FROM events \
             WHERE user_id = $1 AND occurred_at >= $2 AND occurred_at <= $3 \
               AND work_signal <> 'ignored' \
             ORDER BY occurred_at ASC, id ASC",
        )
        .bind(user_id.0)
        .bind(start)
        .bind(end)
        .fetch_all(&self.0);

        let (preceding, preceding_heartbeats, in_range) =
            tokio::try_join!(preceding_fut, preceding_heartbeats_fut, in_range_fut)
                .map_err(map_db_err)?;

        let mut telemetry: Vec<_> = preceding
            .into_iter()
            .chain(preceding_heartbeats)
            .chain(in_range)
            .filter_map(|Json(event)| map_event_to_telemetry(event))
            .collect();

        telemetry.sort_by_key(|event| event.occurred_at);
        Ok(telemetry)
    }
}

fn map_event_to_telemetry(event: Event) -> Option<crate::analytics::TelemetryEvent> {
    use crate::analytics::{InputBucket, TelemetryEvent, TelemetryKind};

    let kind = match event.kind {
        EventKind::Heartbeat | EventKind::SensorHeartbeat { .. } => TelemetryKind::Heartbeat,
        EventKind::CollectorStarted => TelemetryKind::SessionBoundary { active: true },
        EventKind::CollectorStopped => TelemetryKind::SessionBoundary { active: false },
        EventKind::Observation(obs) => match obs {
            ObservationKind::IdleChanged { idle } => TelemetryKind::IdleState { is_idle: idle },
            ObservationKind::SystemSleepChanged { sleeping } => {
                TelemetryKind::SessionBoundary { active: !sleeping }
            }
            ObservationKind::FocusedApplicationChanged {
                app_id,
                title,
                embedding_gemma_2,
            } => TelemetryKind::WindowFocus {
                observation: Some(TabObservation {
                    device_id: event.device_id,
                    event_id: event.id,
                }),
                embedding_gemma_2: embedding_gemma_2.into(),
                app_id,
                title,
            },
            ObservationKind::ActiveBrowserTabChanged {
                source_id,
                window_id,
                tab_id,
                title,
                domain,
                embedding_gemma_2,
            }
            | ObservationKind::ActiveBrowserTabTitleChanged {
                source_id,
                window_id,
                tab_id,
                title,
                domain,
                embedding_gemma_2,
            } => TelemetryKind::BrowserTab {
                observation: TabObservation {
                    device_id: event.device_id,
                    event_id: event.id,
                },
                source_id,
                window_id,
                tab_id,
                title,
                domain,
                embedding_gemma_2: embedding_gemma_2.into(),
            },
            ObservationKind::BrowserWindowFocusChanged {
                source_id,
                window_id,
                focused,
            } => TelemetryKind::BrowserFocus {
                source_id,
                window_id,
                focused,
            },
            ObservationKind::MouseKeyboardActivitySummary {
                keypress_count,
                mouse_click_count,
                mouse_move_count,
                window_duration_ms,
                kinematics,
            } => TelemetryKind::InputSummary(InputBucket {
                occurred_at: event.occurred_at,
                duration: std::time::Duration::from_millis(window_duration_ms),
                keypress_count,
                mouse_click_count,
                mouse_move_count,
                kinematics: kinematics.map(|k| crate::analytics::KinematicFeatures {
                    trajectory_count: k.trajectory_count,
                    mean_throughput_bps: f64::from(k.mean_throughput_mbps) / 1000.0,
                    throughput_variance: f64::from(k.throughput_variance_mbps2) / 1000.0,
                    mean_velocity_asymmetry: f64::from(k.mean_velocity_asymmetry_bps) / 10_000.0,
                    mean_straightness_ratio: f64::from(k.mean_straightness_ratio_bps) / 10_000.0,
                    mean_pre_click_hover_ms: f64::from(k.mean_pre_click_hover_ms),
                    approach_angle_alignment: f64::from(k.approach_angle_alignment_bps) / 10_000.0,
                }),
            }),
            ObservationKind::KeyboardButtonPressed { .. }
            | ObservationKind::MouseClicked { .. }
            | ObservationKind::MouseMoved { .. } => return None,
        },
        EventKind::AdapterStatus { .. } => return None,
    };

    Some(TelemetryEvent {
        device_id: event.device_id,
        occurred_at: event.occurred_at,
        kind,
    })
}
