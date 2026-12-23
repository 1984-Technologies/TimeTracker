use async_trait::async_trait;
use std::collections::HashSet;
use time::OffsetDateTime;
use timetracker_model::{DeviceId, UserId};

use super::model::{
    ActivityCategory, ActivityLabel, ActivitySegment, AnalyticsError, DetectorVerdict,
    TabCorrection, TabObservation, TelemetryEvent, WorkContext,
};

/// Порт получения потока телеметрии.
/// Реализация обязана также подгружать последние события до `start` (preceding context),
/// чтобы корректно восстановить открытое окно и статус idle на левой границе интервала.
#[async_trait]
pub trait TelemetrySource: Send + Sync {
    async fn fetch_stream(
        &self,
        user_id: UserId,
        start: OffsetDateTime,
        end: OffsetDateTime,
    ) -> Result<Vec<TelemetryEvent>, AnalyticsError>;

    /// Fetch only signals needed to reconstruct active time.
    async fn fetch_work_stream(
        &self,
        user_id: UserId,
        start: OffsetDateTime,
        end: OffsetDateTime,
        excluded_devices: Option<&HashSet<DeviceId>>,
    ) -> Result<Vec<TelemetryEvent>, AnalyticsError> {
        let mut events = self.fetch_stream(user_id, start, end).await?;
        if let Some(excluded) = excluded_devices {
            events.retain(|event| !excluded.contains(&event.device_id));
        }
        Ok(events)
    }

    async fn app_rules(
        &self,
        _user_id: UserId,
    ) -> Result<Vec<(String, ActivityLabel)>, AnalyticsError> {
        Ok(Vec::new())
    }

    async fn set_app_rule(
        &self,
        _user_id: UserId,
        _app_id: &str,
        _label: Option<ActivityLabel>,
    ) -> Result<(), AnalyticsError> {
        Err(AnalyticsError::Source("App rules are unavailable".into()))
    }

    async fn tab_corrections(
        &self,
        _user_id: UserId,
    ) -> Result<Vec<TabCorrection>, AnalyticsError> {
        Ok(Vec::new())
    }

    async fn set_tab_correction(
        &self,
        _user_id: UserId,
        _observation: TabObservation,
        _label: Option<ActivityLabel>,
    ) -> Result<bool, AnalyticsError> {
        Err(AnalyticsError::Source(
            "Tab corrections are unavailable".into(),
        ))
    }

    async fn online_users(
        &self,
        _since: OffsetDateTime,
    ) -> Result<HashSet<UserId>, AnalyticsError> {
        Ok(HashSet::new())
    }
}

/// Порт категоризации рабочего контекста.
pub trait ActivityClassifier: Send + Sync {
    fn classify(&self, context: &WorkContext) -> ActivityCategory;
}

/// Порт независимого детектора аномалий и анти-таймтрекеров.
pub trait AuthenticityDetector: Send + Sync {
    fn name(&self) -> &'static str;

    /// Возвращает `None`, если в данных еще нет нужных сигналов (например, кинематики мыши).
    fn evaluate(&self, timeline: &[ActivitySegment]) -> Option<DetectorVerdict>;
}
