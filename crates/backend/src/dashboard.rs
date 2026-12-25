use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::analytics::{
    ActivityLabel, AnalyticsEngine, AnalyticsError, AnalyticsReport, ClassifierMode,
    HEARTBEAT_TIMEOUT, TabObservation, UserAnalyticsSummary,
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use timetracker_model::{AdapterStatus, DeviceId, EventId, ObservationType, UserId};
use tokio::{sync::Semaphore, task::JoinSet};

use crate::{
    BackendError,
    repositories::{UserActionRepository, UserRepository},
};

pub const PRECEDING_ACTIONS_LIMIT: u32 = 10;
pub const MAX_ROLE_LENGTH: usize = 64;
const FLAGGED_CONFIDENCE_THRESHOLD: f64 = 0.8;
const MIN_SWITCH_RATE_ACTIVE_MS: u64 = 180_000;
const TEAM_QUERY_CONCURRENCY: usize = 6;

fn role_key(role: &str) -> String {
    role.to_lowercase()
}

pub fn normalize_role(raw: Option<&str>) -> Result<Option<String>, BackendError> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_ROLE_LENGTH {
        return Err(BackendError::Validation(format!(
            "role must be at most {MAX_ROLE_LENGTH} characters"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(BackendError::Validation(
            "role must not contain control characters".into(),
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TimeRange {
    pub start: OffsetDateTime,
    pub end: OffsetDateTime,
}

impl TimeRange {
    pub fn validate(&self) -> Result<(), BackendError> {
        if self.start > self.end {
            return Err(BackendError::Validation("start must be <= end".to_string()));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UserSummary {
    pub id: UserId,
    pub name: String,
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TeamMemberOverview {
    pub id: UserId,
    pub name: String,
    pub role: Option<String>,
    pub is_online: bool,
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
    pub daily_work_ms: Vec<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoleBenchmark {
    pub role: String,
    pub member_count: u32,
    pub active_member_count: u32,
    pub total_active_work_ms: u64,
    pub total_deep_work_ms: u64,
    pub total_communication_ms: u64,
    pub total_distraction_ms: u64,
    pub total_uncategorized_ms: u64,
    pub median_active_work_ms: u64,
    pub median_deep_work_ms: u64,
    pub median_deep_work_share: f64,
    pub median_focus_streak_ms: u64,
    pub median_switches_per_hour: Option<f64>,
    pub flagged_count: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TeamSummaryMetrics {
    pub total_members: u32,
    pub active_members: u32,
    pub online_members: u32,
    pub flagged_members: u32,
    pub total_tracked_ms: u64,
    pub total_active_work_ms: u64,
    pub total_idle_time_ms: u64,
    pub total_deep_work_ms: u64,
    pub total_communication_ms: u64,
    pub total_distraction_ms: u64,
    pub total_uncategorized_ms: u64,
    pub median_active_work_ms: u64,
    pub median_deep_work_share: f64,
    pub median_focus_streak_ms: u64,
    pub median_switches_per_hour: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TeamOverviewReport {
    #[serde(with = "time::serde::rfc3339")]
    pub start: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub end: OffsetDateTime,
    pub members: Vec<TeamMemberOverview>,
    pub roles: Vec<RoleBenchmark>,
    pub team_median: Option<RoleBenchmark>,
    pub summary: TeamSummaryMetrics,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserRoleBenchmark {
    pub role: Option<String>,
    pub benchmark: Option<RoleBenchmark>,
}

fn median_u64(values: &mut [u64]) -> u64 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) {
        (values[mid - 1].saturating_add(values[mid])) / 2
    } else {
        values[mid]
    }
}

fn median_f64(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) {
        Some((values[mid - 1] + values[mid]) / 2.0)
    } else {
        Some(values[mid])
    }
}

fn is_flagged(confidence: Option<f64>) -> bool {
    confidence.is_some_and(|value| value < FLAGGED_CONFIDENCE_THRESHOLD)
}

pub(crate) fn build_role_benchmark(role: String, members: &[&TeamMemberOverview]) -> RoleBenchmark {
    let total_active_work_ms = members.iter().map(|m| m.active_work_ms).sum();
    let total_deep_work_ms = members.iter().map(|m| m.deep_work_ms).sum();
    let total_communication_ms = members.iter().map(|m| m.communication_ms).sum();
    let total_distraction_ms = members.iter().map(|m| m.distraction_ms).sum();
    let total_uncategorized_ms = members.iter().map(|m| m.uncategorized_ms).sum();
    let flagged_count = members
        .iter()
        .filter(|m| is_flagged(m.overall_human_confidence))
        .count() as u32;

    let active: Vec<&TeamMemberOverview> = members
        .iter()
        .copied()
        .filter(|m| m.active_work_ms > 0)
        .collect();

    let mut active_ms: Vec<u64> = active.iter().map(|m| m.active_work_ms).collect();
    let mut deep_ms: Vec<u64> = active.iter().map(|m| m.deep_work_ms).collect();
    let mut shares: Vec<f64> = active
        .iter()
        .map(|m| m.deep_work_ms as f64 / m.active_work_ms as f64)
        .collect();
    let mut streaks: Vec<u64> = active.iter().map(|m| m.median_focus_streak_ms).collect();
    let mut switch_rates: Vec<f64> = active
        .iter()
        .filter(|m| m.active_work_ms >= MIN_SWITCH_RATE_ACTIVE_MS)
        .map(|m| f64::from(m.context_switches) / (m.active_work_ms as f64 / 3_600_000.0))
        .collect();

    RoleBenchmark {
        role,
        member_count: members.len() as u32,
        active_member_count: active.len() as u32,
        total_active_work_ms,
        total_deep_work_ms,
        total_communication_ms,
        total_distraction_ms,
        total_uncategorized_ms,
        median_active_work_ms: median_u64(&mut active_ms),
        median_deep_work_ms: median_u64(&mut deep_ms),
        median_deep_work_share: median_f64(&mut shares).unwrap_or(0.0),
        median_focus_streak_ms: median_u64(&mut streaks),
        median_switches_per_hour: median_f64(&mut switch_rates),
        flagged_count,
    }
}

fn member_from_summary(
    user: UserSummary,
    is_online: bool,
    summary: UserAnalyticsSummary,
    daily_work_ms: Vec<u64>,
) -> TeamMemberOverview {
    TeamMemberOverview {
        id: user.id,
        name: user.name,
        role: user.role,
        is_online,
        total_tracked_ms: summary.total_tracked_ms,
        active_work_ms: summary.active_work_ms,
        idle_time_ms: summary.idle_time_ms,
        deep_work_ms: summary.deep_work_ms,
        communication_ms: summary.communication_ms,
        distraction_ms: summary.distraction_ms,
        uncategorized_ms: summary.uncategorized_ms,
        context_switches: summary.context_switches,
        median_focus_streak_ms: summary.median_focus_streak_ms,
        longest_deep_work_streak_ms: summary.longest_deep_work_streak_ms,
        overall_human_confidence: summary.overall_human_confidence,
        daily_work_ms,
    }
}

fn map_analytics_err(err: AnalyticsError) -> BackendError {
    match err {
        AnalyticsError::InvalidRange(msg) => BackendError::Validation(msg),
        AnalyticsError::Source(msg) => BackendError::Internal(msg),
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum UserActionKind {
    CollectorStarted,
    CollectorStopped,
    Heartbeat,
    SensorHeartbeat {
        observation_type: ObservationType,
    },
    IdleChanged {
        idle: bool,
    },
    FocusedApplicationChanged {
        app_id: String,
        title: Option<String>,
    },
    AdapterStatus {
        adapter_id: String,
        observation_type: ObservationType,
        status: AdapterStatus,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UserAction {
    pub id: EventId,
    pub device_id: DeviceId,
    #[serde(with = "time::serde::rfc3339")]
    pub occurred_at: OffsetDateTime,
    pub kind: UserActionKind,
}

pub struct DashboardService {
    pub(crate) _users: Arc<dyn UserRepository>,
    pub(crate) _actions: Arc<dyn UserActionRepository>,
    pub(crate) analytics: Option<Arc<AnalyticsEngine>>,
}

impl DashboardService {
    pub fn new(users: Arc<dyn UserRepository>, actions: Arc<dyn UserActionRepository>) -> Self {
        Self {
            _users: users,
            _actions: actions,
            analytics: None,
        }
    }

    pub fn with_analytics(mut self, analytics: Arc<AnalyticsEngine>) -> Self {
        self.analytics = Some(analytics);
        self
    }

    pub async fn daily_work(
        &self,
        user_id: UserId,
        boundaries: &[OffsetDateTime],
        excluded: Option<&HashSet<DeviceId>>,
    ) -> Result<Vec<u64>, BackendError> {
        let engine = self
            .analytics
            .as_ref()
            .ok_or_else(|| BackendError::Internal("analytics engine is not configured".into()))?;
        engine
            .daily_work(user_id, boundaries, excluded)
            .await
            .map_err(|err| match err {
                AnalyticsError::InvalidRange(msg) => BackendError::Validation(msg),
                AnalyticsError::Source(msg) => BackendError::Internal(msg),
            })
    }

    pub async fn user_analytics(
        &self,
        user_id: UserId,
        range: TimeRange,
        mode: ClassifierMode,
    ) -> Result<AnalyticsReport, BackendError> {
        self.user_analytics_filtered(user_id, range, mode, None)
            .await
    }

    pub async fn user_analytics_filtered(
        &self,
        user_id: UserId,
        range: TimeRange,
        mode: ClassifierMode,
        excluded_devices: Option<&HashSet<DeviceId>>,
    ) -> Result<AnalyticsReport, BackendError> {
        range.validate()?;

        let engine = self.analytics.as_ref().ok_or_else(|| {
            BackendError::Internal("analytics engine is not configured".to_owned())
        })?;

        engine
            .analyze_user_filtered(user_id, range.start, range.end, mode, excluded_devices)
            .await
            .map_err(|err| match err {
                AnalyticsError::InvalidRange(msg) => BackendError::Validation(msg),
                AnalyticsError::Source(msg) => BackendError::Internal(msg),
            })
    }

    pub async fn set_app_rule(
        &self,
        user_id: UserId,
        app_id: &str,
        label: Option<ActivityLabel>,
    ) -> Result<(), BackendError> {
        let app_id = app_id.trim();
        if app_id.is_empty() || app_id.len() > 512 || app_id.chars().any(char::is_control) {
            return Err(BackendError::Validation("Invalid app identifier".into()));
        }
        if label == Some(ActivityLabel::Idle) {
            return Err(BackendError::Validation("Idle is a sensor state".into()));
        }
        let engine = self
            .analytics
            .as_ref()
            .ok_or_else(|| BackendError::Internal("analytics engine is not configured".into()))?;
        engine
            .set_app_rule(user_id, app_id, label)
            .await
            .map_err(|err| BackendError::Internal(err.to_string()))
    }

    pub async fn set_tab_correction(
        &self,
        user_id: UserId,
        observation: TabObservation,
        label: Option<ActivityLabel>,
    ) -> Result<(), BackendError> {
        if label == Some(ActivityLabel::Idle) {
            return Err(BackendError::Validation(
                "Idle is a sensor state, not a tab label".into(),
            ));
        }
        let engine = self
            .analytics
            .as_ref()
            .ok_or_else(|| BackendError::Internal("analytics engine is not configured".into()))?;
        if !engine
            .set_tab_correction(user_id, observation, label)
            .await
            .map_err(|err| BackendError::Internal(err.to_string()))?
        {
            return Err(BackendError::NotFound(
                "Browser tab observation was not found".into(),
            ));
        }
        Ok(())
    }

    pub async fn list_users(&self) -> Result<Vec<UserSummary>, BackendError> {
        self._users.list_users().await
    }

    pub async fn update_user_role(
        &self,
        user_id: UserId,
        raw_role: Option<&str>,
    ) -> Result<UserSummary, BackendError> {
        let role = normalize_role(raw_role)?;
        self._users
            .update_user_role(user_id, role.as_deref())
            .await?
            .ok_or_else(|| BackendError::NotFound("User not found".into()))
    }

    pub async fn team_overview(
        &self,
        range: TimeRange,
        boundaries: Option<&[OffsetDateTime]>,
        mode: ClassifierMode,
    ) -> Result<TeamOverviewReport, BackendError> {
        range.validate()?;
        let engine = self
            .analytics
            .as_ref()
            .ok_or_else(|| BackendError::Internal("analytics engine is not configured".into()))?;
        let online_since = OffsetDateTime::now_utc() - HEARTBEAT_TIMEOUT;
        let (users, online_ids) = tokio::try_join!(self._users.list_users(), async {
            engine
                .online_users(online_since)
                .await
                .map_err(map_analytics_err)
        },)?;

        let semaphore = Arc::new(Semaphore::new(TEAM_QUERY_CONCURRENCY));
        let owned_boundaries = boundaries.map(|slice| slice.to_vec());
        let mut tasks = JoinSet::new();

        for user in users {
            let permit_sem = Arc::clone(&semaphore);
            let engine = Arc::clone(engine);
            let is_online = online_ids.contains(&user.id);
            let user_boundaries = owned_boundaries.clone();
            tasks.spawn(async move {
                let _permit = permit_sem
                    .acquire_owned()
                    .await
                    .map_err(|err| BackendError::Internal(err.to_string()))?;
                let summary_fut = engine.summarize_user(user.id, range.start, range.end, mode);
                let daily_fut = async {
                    match user_boundaries.as_deref() {
                        Some(bounds) => engine.daily_work(user.id, bounds, None).await,
                        None => Ok(Vec::new()),
                    }
                };
                let (summary, daily_work_ms) =
                    tokio::try_join!(summary_fut, daily_fut).map_err(map_analytics_err)?;
                Ok::<TeamMemberOverview, BackendError>(member_from_summary(
                    user,
                    is_online,
                    summary,
                    daily_work_ms,
                ))
            });
        }

        let mut members = Vec::with_capacity(tasks.len());
        while let Some(result) = tasks.join_next().await {
            let member = result.map_err(|err| BackendError::Internal(err.to_string()))??;
            members.push(member);
        }

        members.sort_by(|a, b| {
            b.active_work_ms
                .cmp(&a.active_work_ms)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.id.0.cmp(&b.id.0))
        });

        let mut role_groups: HashMap<String, (String, Vec<&TeamMemberOverview>)> = HashMap::new();
        for member in &members {
            if let Some(role) = member.role.as_deref() {
                let key = role_key(role);
                role_groups
                    .entry(key)
                    .or_insert_with(|| (role.to_owned(), Vec::new()))
                    .1
                    .push(member);
            }
        }
        let mut roles: Vec<RoleBenchmark> = role_groups
            .into_values()
            .map(|(display, group)| build_role_benchmark(display, &group))
            .collect();
        roles.sort_by(|a, b| {
            b.total_active_work_ms
                .cmp(&a.total_active_work_ms)
                .then_with(|| role_key(&a.role).cmp(&role_key(&b.role)))
        });

        let all_refs: Vec<&TeamMemberOverview> = members.iter().collect();
        let team_bench = build_role_benchmark("Team median".to_owned(), &all_refs);
        let online_members = members.iter().filter(|m| m.is_online).count() as u32;
        let total_tracked_ms = members.iter().map(|m| m.total_tracked_ms).sum();
        let total_idle_time_ms = members.iter().map(|m| m.idle_time_ms).sum();

        let summary = TeamSummaryMetrics {
            total_members: members.len() as u32,
            active_members: team_bench.active_member_count,
            online_members,
            flagged_members: team_bench.flagged_count,
            total_tracked_ms,
            total_active_work_ms: team_bench.total_active_work_ms,
            total_idle_time_ms,
            total_deep_work_ms: team_bench.total_deep_work_ms,
            total_communication_ms: team_bench.total_communication_ms,
            total_distraction_ms: team_bench.total_distraction_ms,
            total_uncategorized_ms: team_bench.total_uncategorized_ms,
            median_active_work_ms: team_bench.median_active_work_ms,
            median_deep_work_share: team_bench.median_deep_work_share,
            median_focus_streak_ms: team_bench.median_focus_streak_ms,
            median_switches_per_hour: team_bench.median_switches_per_hour,
        };
        let team_median =
            (roles.len() >= 2 && team_bench.active_member_count > 0).then_some(team_bench);

        Ok(TeamOverviewReport {
            start: range.start,
            end: range.end,
            members,
            roles,
            team_median,
            summary,
        })
    }

    pub async fn user_role_benchmark(
        &self,
        user_id: UserId,
        range: TimeRange,
        mode: ClassifierMode,
    ) -> Result<UserRoleBenchmark, BackendError> {
        range.validate()?;
        let user = self
            ._users
            .find_user(user_id)
            .await?
            .ok_or_else(|| BackendError::NotFound("User not found".into()))?;
        let Some(role) = user.role else {
            return Ok(UserRoleBenchmark {
                role: None,
                benchmark: None,
            });
        };
        let role_key_value = role_key(&role);
        let peers: Vec<UserSummary> = self
            ._users
            .list_users()
            .await?
            .into_iter()
            .filter(|candidate| {
                candidate
                    .role
                    .as_deref()
                    .is_some_and(|r| role_key(r) == role_key_value)
            })
            .collect();
        if peers.len() < 2 {
            return Ok(UserRoleBenchmark {
                role: Some(role),
                benchmark: None,
            });
        }

        let engine = self
            .analytics
            .as_ref()
            .ok_or_else(|| BackendError::Internal("analytics engine is not configured".into()))?;
        let semaphore = Arc::new(Semaphore::new(TEAM_QUERY_CONCURRENCY));
        let mut tasks = JoinSet::new();
        for peer in peers {
            let permit_sem = Arc::clone(&semaphore);
            let engine = Arc::clone(engine);
            tasks.spawn(async move {
                let _permit = permit_sem
                    .acquire_owned()
                    .await
                    .map_err(|err| BackendError::Internal(err.to_string()))?;
                let summary = engine
                    .summarize_user(peer.id, range.start, range.end, mode)
                    .await
                    .map_err(map_analytics_err)?;
                Ok::<TeamMemberOverview, BackendError>(member_from_summary(
                    peer,
                    false,
                    summary,
                    Vec::new(),
                ))
            });
        }

        let mut peer_members = Vec::with_capacity(tasks.len());
        while let Some(result) = tasks.join_next().await {
            let member = result.map_err(|err| BackendError::Internal(err.to_string()))??;
            peer_members.push(member);
        }
        let refs: Vec<&TeamMemberOverview> = peer_members.iter().collect();
        let benchmark = build_role_benchmark(role.clone(), &refs);
        Ok(UserRoleBenchmark {
            role: Some(role),
            benchmark: (benchmark.active_member_count >= 2).then_some(benchmark),
        })
    }

    pub async fn user_actions(
        &self,
        user_id: UserId,
        range: TimeRange,
    ) -> Result<Vec<UserAction>, BackendError> {
        range.validate()?;

        let mut actions = self._actions.user_actions(user_id, range).await?;

        let preceding = self
            ._actions
            .preceding_actions(user_id, range.start)
            .await?;

        let mut existing_ids = HashSet::new();
        actions.retain(|action| existing_ids.insert(action.id));
        for action in preceding {
            if existing_ids.insert(action.id) {
                actions.push(action);
            }
        }

        actions.sort_by(|a, b| a.occurred_at.cmp(&b.occurred_at).then(a.id.0.cmp(&b.id.0)));

        Ok(actions)
    }

    pub async fn user_actions_page(
        &self,
        user_id: UserId,
        range: TimeRange,
        offset: u32,
        limit: u32,
    ) -> Result<(Vec<UserAction>, u32), BackendError> {
        range.validate()?;
        self._actions
            .user_actions_page(user_id, range, offset, limit)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use timetracker_model::{DeviceId, EventId};
    use uuid::Uuid;

    fn create_test_action(id: Uuid, occurred_at: OffsetDateTime) -> UserAction {
        UserAction {
            id: EventId(id),
            device_id: DeviceId(Uuid::new_v4()),
            occurred_at,
            kind: UserActionKind::Heartbeat,
        }
    }

    #[test]
    fn time_range_validation_rejects_invalid_range() {
        let range = TimeRange {
            start: OffsetDateTime::from_unix_timestamp(100).unwrap(),
            end: OffsetDateTime::from_unix_timestamp(50).unwrap(),
        };
        assert!(range.validate().is_err());
    }

    #[test]
    fn time_range_validation_accepts_valid_range() {
        let range = TimeRange {
            start: OffsetDateTime::from_unix_timestamp(50).unwrap(),
            end: OffsetDateTime::from_unix_timestamp(100).unwrap(),
        };
        assert!(range.validate().is_ok());
    }

    #[test]
    fn time_range_validation_accepts_equal_range() {
        let ts = OffsetDateTime::from_unix_timestamp(50).unwrap();
        let range = TimeRange { start: ts, end: ts };
        assert!(range.validate().is_ok());
    }

    struct MockUserRepository;

    #[async_trait::async_trait]
    impl UserRepository for MockUserRepository {
        async fn create_user(&self, _name: &str) -> Result<UserSummary, BackendError> {
            todo!()
        }

        async fn list_users(&self) -> Result<Vec<UserSummary>, BackendError> {
            Ok(vec![])
        }

        async fn find_user(&self, _user_id: UserId) -> Result<Option<UserSummary>, BackendError> {
            Ok(None)
        }
    }

    struct MockUserActionRepository {
        actions: Vec<UserAction>,
        preceding: Vec<UserAction>,
    }

    #[async_trait::async_trait]
    impl UserActionRepository for MockUserActionRepository {
        async fn user_actions(
            &self,
            _user_id: UserId,
            _range: TimeRange,
        ) -> Result<Vec<UserAction>, BackendError> {
            Ok(self.actions.clone())
        }

        async fn preceding_actions(
            &self,
            _user_id: UserId,
            _before: OffsetDateTime,
        ) -> Result<Vec<UserAction>, BackendError> {
            Ok(self.preceding.clone())
        }
    }

    #[tokio::test]
    async fn user_actions_deduplicates_by_event_id() {
        let ts1 = OffsetDateTime::from_unix_timestamp(10).unwrap();
        let ts2 = OffsetDateTime::from_unix_timestamp(20).unwrap();
        let ts3 = OffsetDateTime::from_unix_timestamp(30).unwrap();

        let action1 = create_test_action(Uuid::new_v4(), ts1);
        let action2 = create_test_action(Uuid::new_v4(), ts2);
        let action3 = create_test_action(Uuid::new_v4(), ts3);

        let mut preceding = action2.clone();
        preceding.kind = UserActionKind::CollectorStarted;

        let repo = MockUserActionRepository {
            actions: vec![action1.clone(), action2.clone(), action2.clone()],
            preceding: vec![preceding, action3.clone(), action3.clone()],
        };

        let service = DashboardService::new(Arc::new(MockUserRepository), Arc::new(repo));

        let range = TimeRange {
            start: OffsetDateTime::from_unix_timestamp(15).unwrap(),
            end: OffsetDateTime::from_unix_timestamp(40).unwrap(),
        };

        let result = service
            .user_actions(UserId(Uuid::new_v4()), range)
            .await
            .unwrap();

        assert_eq!(result.len(), 3);
        assert_eq!(result[0].id, action1.id);
        assert_eq!(result[1].id, action2.id);
        assert_eq!(result[2].id, action3.id);
    }

    #[tokio::test]
    async fn user_actions_orders_equal_timestamps_by_event_id() {
        let timestamp = OffsetDateTime::from_unix_timestamp(20).unwrap();
        let first = create_test_action(Uuid::from_u128(1), timestamp);
        let second = create_test_action(Uuid::from_u128(2), timestamp);
        let service = DashboardService::new(
            Arc::new(MockUserRepository),
            Arc::new(MockUserActionRepository {
                actions: vec![second.clone(), first.clone()],
                preceding: vec![],
            }),
        );
        let result = service
            .user_actions(
                UserId(Uuid::new_v4()),
                TimeRange {
                    start: timestamp,
                    end: timestamp,
                },
            )
            .await
            .unwrap();
        assert_eq!(result, vec![first, second]);
    }

    #[tokio::test]
    async fn user_actions_sorts_by_occurred_at() {
        let ts1 = OffsetDateTime::from_unix_timestamp(30).unwrap();
        let ts2 = OffsetDateTime::from_unix_timestamp(10).unwrap();
        let ts3 = OffsetDateTime::from_unix_timestamp(20).unwrap();

        let action1 = create_test_action(Uuid::new_v4(), ts1);
        let action2 = create_test_action(Uuid::new_v4(), ts2);
        let action3 = create_test_action(Uuid::new_v4(), ts3);

        let repo = MockUserActionRepository {
            actions: vec![action1.clone(), action3.clone()],
            preceding: vec![action2.clone()],
        };

        let service = DashboardService::new(Arc::new(MockUserRepository), Arc::new(repo));

        let range = TimeRange {
            start: OffsetDateTime::from_unix_timestamp(5).unwrap(),
            end: OffsetDateTime::from_unix_timestamp(40).unwrap(),
        };

        let result = service
            .user_actions(UserId(Uuid::new_v4()), range)
            .await
            .unwrap();

        assert_eq!(result.len(), 3);
        assert_eq!(result[0].occurred_at, ts2);
        assert_eq!(result[1].occurred_at, ts3);
        assert_eq!(result[2].occurred_at, ts1);
    }

    #[tokio::test]
    async fn user_actions_rejects_invalid_range() {
        let service = DashboardService::new(
            Arc::new(MockUserRepository),
            Arc::new(MockUserActionRepository {
                actions: vec![],
                preceding: vec![],
            }),
        );

        let range = TimeRange {
            start: OffsetDateTime::from_unix_timestamp(100).unwrap(),
            end: OffsetDateTime::from_unix_timestamp(50).unwrap(),
        };

        let result = service.user_actions(UserId(Uuid::new_v4()), range).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn user_actions_with_preceding_actions_includes_them() {
        let ts1 = OffsetDateTime::from_unix_timestamp(10).unwrap();
        let ts2 = OffsetDateTime::from_unix_timestamp(20).unwrap();
        let ts3 = OffsetDateTime::from_unix_timestamp(30).unwrap();

        let action1 = create_test_action(Uuid::new_v4(), ts1);
        let action2 = create_test_action(Uuid::new_v4(), ts2);
        let action3 = create_test_action(Uuid::new_v4(), ts3);

        let repo = MockUserActionRepository {
            actions: vec![action2.clone(), action3.clone()],
            preceding: vec![action1.clone()],
        };

        let service = DashboardService::new(Arc::new(MockUserRepository), Arc::new(repo));

        let range = TimeRange {
            start: OffsetDateTime::from_unix_timestamp(15).unwrap(),
            end: OffsetDateTime::from_unix_timestamp(40).unwrap(),
        };

        let result = service
            .user_actions(UserId(Uuid::new_v4()), range)
            .await
            .unwrap();

        assert_eq!(result.len(), 3);
        assert_eq!(result[0].id, action1.id);
        assert_eq!(result[1].id, action2.id);
        assert_eq!(result[2].id, action3.id);
    }

    #[test]
    fn test_preceding_actions_limit_constant() {
        assert_eq!(PRECEDING_ACTIONS_LIMIT, 10);
    }

    #[tokio::test]
    async fn user_actions_page_matches_unpaginated_across_boundaries() {
        let user = UserId(Uuid::new_v4());
        let range = TimeRange {
            start: OffsetDateTime::from_unix_timestamp(100).unwrap(),
            end: OffsetDateTime::from_unix_timestamp(200).unwrap(),
        };
        let mut preceding = Vec::new();
        for i in 0..8 {
            preceding.push(create_test_action(
                Uuid::from_u128(10 + i),
                OffsetDateTime::from_unix_timestamp(50 + i as i64).unwrap(),
            ));
        }
        let mut actions = Vec::new();
        for i in 0..12 {
            actions.push(create_test_action(
                Uuid::from_u128(100 + i),
                OffsetDateTime::from_unix_timestamp(100 + i as i64).unwrap(),
            ));
        }
        // Duplicate an action inside in_range and another across preceding/in_range.
        actions.push(actions[3].clone());
        preceding.push(actions[0].clone());

        let service = DashboardService::new(
            Arc::new(MockUserRepository),
            Arc::new(MockUserActionRepository { actions, preceding }),
        );
        let full = service.user_actions(user, range).await.unwrap();
        assert_eq!(full.len(), 20);

        for limit in [1_u32, 4, 7, 10, 50] {
            let mut collected = Vec::new();
            let mut offset = 0_u32;
            loop {
                let (page, total) = service
                    .user_actions_page(user, range, offset, limit)
                    .await
                    .unwrap();
                assert_eq!(total as usize, full.len());
                if page.is_empty() {
                    break;
                }
                offset += page.len() as u32;
                collected.extend(page);
            }
            assert_eq!(collected, full, "mismatch for limit={limit}");

            let (past_end, total) = service
                .user_actions_page(user, range, full.len() as u32 + 5, limit)
                .await
                .unwrap();
            assert!(past_end.is_empty());
            assert_eq!(total as usize, full.len());
        }
    }

    #[test]
    fn normalize_role_trims_validates_and_clears() {
        assert_eq!(normalize_role(None).unwrap(), None);
        assert_eq!(normalize_role(Some("   ")).unwrap(), None);
        assert_eq!(
            normalize_role(Some("  Backend  ")).unwrap(),
            Some("Backend".to_owned())
        );
        let too_long = "a".repeat(MAX_ROLE_LENGTH + 1);
        assert!(normalize_role(Some(&too_long)).is_err());
        assert!(normalize_role(Some("Backend\nAdmin")).is_err());
    }

    #[test]
    fn role_key_uses_unicode_lowercase() {
        assert_eq!(role_key("Дизайн"), role_key("дизайн"));
        assert_eq!(role_key("Backend"), role_key("backend"));
    }

    #[test]
    fn build_role_benchmark_computes_medians_and_flagged_count() {
        let mk =
            |name: &str, active: u64, deep: u64, streak: u64, switches: u32, conf: Option<f64>| {
                TeamMemberOverview {
                    id: UserId(Uuid::new_v4()),
                    name: name.to_owned(),
                    role: Some("Backend".to_owned()),
                    is_online: false,
                    total_tracked_ms: active,
                    active_work_ms: active,
                    idle_time_ms: 0,
                    deep_work_ms: deep,
                    communication_ms: 0,
                    distraction_ms: 0,
                    uncategorized_ms: active.saturating_sub(deep),
                    context_switches: switches,
                    median_focus_streak_ms: streak,
                    longest_deep_work_streak_ms: streak,
                    overall_human_confidence: conf,
                    daily_work_ms: vec![],
                }
            };
        let a = mk("Alice", 3_600_000, 2_700_000, 600_000, 10, Some(0.95));
        let b = mk("Bob", 7_200_000, 3_600_000, 1_200_000, 40, Some(0.45));
        let inactive = mk("Carol", 0, 0, 0, 0, None);
        let bench = build_role_benchmark("Backend".to_owned(), &[&a, &b, &inactive]);
        assert_eq!(bench.member_count, 3);
        assert_eq!(bench.active_member_count, 2);
        assert_eq!(bench.median_active_work_ms, 5_400_000);
        assert_eq!(bench.median_deep_work_ms, 3_150_000);
        assert!((bench.median_deep_work_share - 0.625).abs() < 1e-9);
        assert_eq!(bench.median_focus_streak_ms, 900_000);
        assert!((bench.median_switches_per_hour.unwrap() - 15.0).abs() < 1e-9);
        assert_eq!(bench.flagged_count, 1);
    }
}
