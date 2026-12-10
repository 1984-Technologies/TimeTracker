use async_trait::async_trait;
use time::OffsetDateTime;
use timetracker_model::UserId;

use super::model::{
    ActivityCategory, ActivitySegment, AnalyticsError, DetectorVerdict, TelemetryEvent,
    WorkContext,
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