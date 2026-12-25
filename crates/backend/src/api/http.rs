use super::ApiError;
use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware,
    response::IntoResponse,
    routing::{get, patch},
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use timetracker_model::{DeviceId, UserId};
use tokio::sync::watch;
use tower_http::{
    cors::{AllowOrigin, CorsLayer},
    trace::TraceLayer,
};

use crate::{
    BackendError,
    analytics::{ActivityLabel, ClassifierMode, TabObservation},
    api::ApiServer,
    dashboard::{DashboardService, TimeRange},
};

pub struct HttpDashboardServer {
    pub(crate) dashboard: Arc<DashboardService>,
    auth: Option<Arc<crate::auth::AuthService>>,
}

impl HttpDashboardServer {
    pub fn new(dashboard: Arc<DashboardService>) -> Self {
        Self {
            dashboard,
            auth: None,
        }
    }
    pub fn with_auth(mut self, auth: Arc<crate::auth::AuthService>) -> Self {
        self.auth = Some(auth);
        self
    }
    fn private_router(&self) -> Router {
        Router::new()
            .route("/users", get(list_users))
            .route("/users/{id}/role", patch(update_user_role))
            .route("/users/{id}/role-benchmark", get(user_role_benchmark))
            .route("/users/{id}/actions", get(user_actions))
            .route("/users/{id}/analytics", get(user_analytics))
            .route("/users/{id}/daily-work", get(user_daily_work))
            .route(
                "/users/{id}/analytics/tab-correction",
                patch(set_tab_correction),
            )
            .route("/users/{id}/analytics/app-rule", patch(set_app_rule))
            .route("/api/team/overview", get(team_overview))
            .with_state(self.dashboard.clone())
    }
    pub fn router(&self) -> Router {
        let reads = self.private_router();
        let reads = match &self.auth {
            Some(auth) => reads.route_layer(middleware::from_fn_with_state(
                auth.clone(),
                super::auth::authenticate_http,
            )),
            None => reads.route_layer(middleware::from_fn(
                |_request: axum::extract::Request, _next: middleware::Next| async {
                    ApiError::Unauthorized.into_response()
                },
            )),
        };
        let mut app = Router::new()
            .route("/health", get(health_check))
            .merge(reads);
        if let Some(auth) = &self.auth {
            app = app.merge(
                super::auth::HttpAuthApi::new(auth.clone(), self.dashboard._users.clone()).router(),
            );
        }
        let cors = dashboard_origin()
            .map(|origin| {
                CorsLayer::new()
                    .allow_origin(AllowOrigin::list([origin]))
                    .allow_credentials(true)
                    .allow_methods([Method::GET, Method::POST, Method::PATCH, Method::OPTIONS])
                    .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE, header::ACCEPT])
            })
            .unwrap_or_else(|_| CorsLayer::new());
        app.layer(TraceLayer::new_for_http()).layer(cors)
    }
}

pub fn dashboard_origin() -> Result<HeaderValue, BackendError> {
    let invalid = || {
        BackendError::Validation(
            "DASHBOARD_ORIGIN must be one HTTP(S) origin, for example http://localhost:5173".into(),
        )
    };
    let value =
        std::env::var("DASHBOARD_ORIGIN").unwrap_or_else(|_| "http://localhost:5173".into());
    let url = url::Url::parse(value.trim()).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    url.origin()
        .ascii_serialization()
        .parse()
        .map_err(|_| invalid())
}

async fn health_check() -> StatusCode {
    StatusCode::OK
}

#[cfg(test)]
mod health_tests {
    use super::*;
    use crate::dashboard::{TimeRange, UserAction, UserSummary};
    use crate::repositories::{UserActionRepository, UserRepository};
    use async_trait::async_trait;
    use std::time::Duration;
    use timetracker_model::UserId;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::net::TcpStream;
    use tokio::sync::watch;

    struct DummyUserRepo;
    #[async_trait]
    impl UserRepository for DummyUserRepo {
        async fn create_user(&self, _name: &str) -> Result<UserSummary, BackendError> {
            todo!()
        }

        async fn list_users(&self) -> Result<Vec<UserSummary>, BackendError> {
            Ok(vec![])
        }
        async fn find_user(&self, _id: UserId) -> Result<Option<UserSummary>, BackendError> {
            Ok(None)
        }
    }

    struct DummyActionRepo;
    #[async_trait]
    impl UserActionRepository for DummyActionRepo {
        async fn user_actions(
            &self,
            _id: UserId,
            _range: TimeRange,
        ) -> Result<Vec<UserAction>, BackendError> {
            Ok(vec![])
        }
        async fn preceding_actions(
            &self,
            _id: UserId,
            _before: OffsetDateTime,
        ) -> Result<Vec<UserAction>, BackendError> {
            Ok(vec![])
        }
    }

    #[tokio::test]
    async fn http_server_responds_to_health_and_shuts_down_gracefully() {
        let dashboard = Arc::new(DashboardService::new(
            Arc::new(DummyUserRepo),
            Arc::new(DummyActionRepo),
        ));
        let server = HttpDashboardServer::new(dashboard);

        let temp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = temp_listener.local_addr().unwrap();
        drop(temp_listener);

        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let server_handle = tokio::spawn(async move { server.serve(addr, shutdown_rx).await });

        tokio::time::sleep(Duration::from_millis(20)).await;

        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();

        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(
            response.starts_with("HTTP/1.1 200 OK"),
            "Expected 200 OK from /health, got: {response}"
        );

        shutdown_tx.send(true).unwrap();

        let join_res = tokio::time::timeout(Duration::from_millis(200), server_handle)
            .await
            .expect("Server did not shut down in time")
            .unwrap();

        assert!(join_res.is_ok(), "Server returned an error on shutdown");
    }
}

#[derive(Debug, Deserialize)]
struct ActionsQuery {
    #[serde(with = "time::serde::rfc3339")]
    start: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    end: OffsetDateTime,
    #[serde(default = "default_limit")]
    limit: u32,
    #[serde(default)]
    offset: u32,
}

fn default_limit() -> u32 {
    100
}

const MAX_LIMIT: u32 = 1000;

#[derive(Debug, Serialize)]
struct PaginatedResponse<T> {
    items: Vec<T>,
    total: u32,
    limit: u32,
    offset: u32,
}

async fn wait_for_shutdown(mut shutdown: watch::Receiver<bool>) {
    loop {
        if *shutdown.borrow_and_update() {
            return;
        }
        if shutdown.changed().await.is_err() {
            return;
        }
    }
}

async fn list_users(
    State(dashboard): State<Arc<DashboardService>>,
) -> Result<impl IntoResponse, ApiError> {
    let users = dashboard.list_users().await?;
    Ok(Json(users))
}

async fn user_actions(
    State(dashboard): State<Arc<DashboardService>>,
    Path(user_id): Path<UserId>,
    Query(query): Query<ActionsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    if query.limit == 0 || query.limit > MAX_LIMIT {
        return Err(ApiError::BadRequest(format!(
            "limit must be between 1 and {}",
            MAX_LIMIT
        )));
    }

    let range = TimeRange {
        start: query.start,
        end: query.end,
    };

    let (items, total) = dashboard
        .user_actions_page(user_id, range, query.offset, query.limit)
        .await?;

    Ok(Json(PaginatedResponse {
        items,
        total,
        limit: query.limit,
        offset: query.offset,
    }))
}

fn parse_boundaries(raw: &str) -> Result<Vec<OffsetDateTime>, ApiError> {
    raw.split(',')
        .map(|part| {
            let millis = part
                .parse::<i64>()
                .map_err(|_| ApiError::BadRequest("invalid boundary timestamp".into()))?;
            OffsetDateTime::from_unix_timestamp_nanos(i128::from(millis) * 1_000_000)
                .map_err(|_| ApiError::BadRequest("invalid boundary timestamp".into()))
        })
        .collect()
}

#[derive(Debug, Deserialize)]
struct DailyWorkQuery {
    /// Comma-separated UTC Unix timestamps in milliseconds, including both endpoints.
    boundaries: String,
    #[serde(default)]
    exclude_device_ids: Option<String>,
}

async fn user_daily_work(
    State(dashboard): State<Arc<DashboardService>>,
    Path(user_id): Path<UserId>,
    Query(query): Query<DailyWorkQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let boundaries = parse_boundaries(&query.boundaries)?;
    let mut excluded = HashSet::new();
    if let Some(raw) = query.exclude_device_ids.as_deref() {
        for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let id = uuid::Uuid::parse_str(part).map_err(|_| {
                ApiError::BadRequest(format!("invalid device id in exclude_device_ids: {part}"))
            })?;
            excluded.insert(DeviceId(id));
        }
    }
    let totals = dashboard
        .daily_work(
            user_id,
            &boundaries,
            (!excluded.is_empty()).then_some(&excluded),
        )
        .await?;
    Ok(Json(totals))
}

#[derive(Debug, Deserialize)]
struct UpdateRoleRequest {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    role: Option<String>,
}

async fn update_user_role(
    State(dashboard): State<Arc<DashboardService>>,
    Path(user_id): Path<UserId>,
    Json(request): Json<UpdateRoleRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let user = dashboard
        .update_user_role(user_id, request.role.as_deref())
        .await?;
    Ok(Json(user))
}

#[derive(Debug, Deserialize)]
struct TeamOverviewQuery {
    #[serde(default)]
    classifier: ClassifierMode,
    #[serde(with = "time::serde::rfc3339")]
    start: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    end: OffsetDateTime,
    #[serde(default)]
    boundaries: Option<String>,
}

async fn team_overview(
    State(dashboard): State<Arc<DashboardService>>,
    Query(query): Query<TeamOverviewQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let range = TimeRange {
        start: query.start,
        end: query.end,
    };
    let boundaries = match query.boundaries.as_deref().map(str::trim) {
        Some(raw) if !raw.is_empty() => Some(parse_boundaries(raw)?),
        _ => None,
    };
    let report = dashboard
        .team_overview(range, boundaries.as_deref(), query.classifier)
        .await?;
    Ok(Json(report))
}

#[derive(Debug, Deserialize)]
struct RoleBenchmarkQuery {
    #[serde(default)]
    classifier: ClassifierMode,
    #[serde(with = "time::serde::rfc3339")]
    start: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    end: OffsetDateTime,
}

async fn user_role_benchmark(
    State(dashboard): State<Arc<DashboardService>>,
    Path(user_id): Path<UserId>,
    Query(query): Query<RoleBenchmarkQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let range = TimeRange {
        start: query.start,
        end: query.end,
    };
    let benchmark = dashboard
        .user_role_benchmark(user_id, range, query.classifier)
        .await?;
    Ok(Json(benchmark))
}

#[derive(Debug, Deserialize)]
struct AnalyticsQuery {
    #[serde(default)]
    classifier: ClassifierMode,
    #[serde(with = "time::serde::rfc3339")]
    start: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    end: OffsetDateTime,
    #[serde(default)]
    exclude_device_ids: Option<String>,
}

async fn user_analytics(
    State(dashboard): State<Arc<DashboardService>>,
    Path(user_id): Path<UserId>,
    Query(query): Query<AnalyticsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let range = TimeRange {
        start: query.start,
        end: query.end,
    };

    let mut excluded = HashSet::new();
    if let Some(raw) = query.exclude_device_ids.as_deref() {
        for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let id = uuid::Uuid::parse_str(part).map_err(|_| {
                ApiError::BadRequest(format!("invalid device id in exclude_device_ids: {part}"))
            })?;
            excluded.insert(DeviceId(id));
        }
    }

    let filter = if excluded.is_empty() {
        None
    } else {
        Some(&excluded)
    };
    let report = dashboard
        .user_analytics_filtered(user_id, range, query.classifier, filter)
        .await?;
    Ok(Json(report))
}

#[derive(Debug, Deserialize)]
struct AppRuleRequest {
    app_id: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    label: Option<ActivityLabel>,
}

async fn set_app_rule(
    State(dashboard): State<Arc<DashboardService>>,
    Path(user_id): Path<UserId>,
    Json(request): Json<AppRuleRequest>,
) -> Result<StatusCode, ApiError> {
    dashboard
        .set_app_rule(user_id, &request.app_id, request.label)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct TabCorrectionRequest {
    observation: TabObservation,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    label: Option<ActivityLabel>,
}

async fn set_tab_correction(
    State(dashboard): State<Arc<DashboardService>>,
    Path(user_id): Path<UserId>,
    Json(request): Json<TabCorrectionRequest>,
) -> Result<StatusCode, ApiError> {
    dashboard
        .set_tab_correction(user_id, request.observation, request.label)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[async_trait::async_trait]
impl ApiServer for HttpDashboardServer {
    async fn serve(
        &self,
        address: SocketAddr,
        shutdown: watch::Receiver<bool>,
    ) -> Result<(), BackendError> {
        let app = self.router();

        let listener = tokio::net::TcpListener::bind(address).await?;

        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(wait_for_shutdown(shutdown))
        .await?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dashboard::{UserAction, UserSummary};
    use crate::repositories::{UserActionRepository, UserRepository};
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;
    use uuid::Uuid;

    struct MockUserRepo;
    struct MockActionRepo;

    #[async_trait::async_trait]
    impl UserRepository for MockUserRepo {
        async fn create_user(&self, _name: &str) -> Result<UserSummary, BackendError> {
            todo!()
        }

        async fn list_users(&self) -> Result<Vec<UserSummary>, BackendError> {
            Ok(vec![UserSummary {
                id: UserId(Uuid::new_v4()),
                name: "Test User".to_string(),
                role: None,
            }])
        }

        async fn find_user(&self, _user_id: UserId) -> Result<Option<UserSummary>, BackendError> {
            Ok(None)
        }
    }

    #[async_trait::async_trait]
    impl UserActionRepository for MockActionRepo {
        async fn user_actions(
            &self,
            _user_id: UserId,
            _range: TimeRange,
        ) -> Result<Vec<UserAction>, BackendError> {
            Ok(vec![])
        }

        async fn preceding_actions(
            &self,
            _user_id: UserId,
            _before: OffsetDateTime,
        ) -> Result<Vec<UserAction>, BackendError> {
            Ok(vec![])
        }
    }

    fn create_test_dashboard() -> Arc<DashboardService> {
        let analytics = Arc::new(crate::analytics::AnalyticsEngine::with_defaults(Arc::new(
            MockTelemetrySource,
        )));
        Arc::new(
            DashboardService::new(Arc::new(MockUserRepo), Arc::new(MockActionRepo))
                .with_analytics(analytics),
        )
    }

    #[tokio::test]
    async fn shutdown_respects_initial_true_value() {
        let (_sender, receiver) = watch::channel(true);
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            wait_for_shutdown(receiver),
        )
        .await
        .expect("an already requested shutdown must finish immediately");
    }

    #[tokio::test]
    async fn shutdown_ignores_false_updates() {
        let (sender, receiver) = watch::channel(false);
        let shutdown = wait_for_shutdown(receiver);
        tokio::pin!(shutdown);
        sender.send(false).unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), &mut shutdown)
                .await
                .is_err()
        );
        sender.send(true).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), shutdown)
            .await
            .expect("a true update must stop the server");
    }

    #[tokio::test]
    async fn shutdown_finishes_when_sender_is_dropped() {
        let (sender, receiver) = watch::channel(false);
        drop(sender);
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            wait_for_shutdown(receiver),
        )
        .await
        .expect("a dropped sender must stop the server");
    }

    #[tokio::test]
    async fn test_list_users_returns_200() {
        let app = HttpDashboardServer::new(create_test_dashboard()).private_router();

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/users")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn test_user_actions_returns_200() {
        let app = HttpDashboardServer::new(create_test_dashboard()).private_router();

        let start = OffsetDateTime::from_unix_timestamp(100).unwrap();
        let end = OffsetDateTime::from_unix_timestamp(200).unwrap();
        let uri = format!(
            "/users/{}/actions?start={}&end={}",
            Uuid::new_v4(),
            start
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
            end.format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
        );

        let response = app
            .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn test_user_actions_rejects_invalid_range() {
        let app = HttpDashboardServer::new(create_test_dashboard()).private_router();

        let start = OffsetDateTime::from_unix_timestamp(200).unwrap();
        let end = OffsetDateTime::from_unix_timestamp(100).unwrap();
        let uri = format!(
            "/users/{}/actions?start={}&end={}",
            Uuid::new_v4(),
            start
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
            end.format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
        );

        let response = app
            .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn test_user_actions_rejects_zero_limit() {
        let app = HttpDashboardServer::new(create_test_dashboard()).private_router();

        let start = OffsetDateTime::from_unix_timestamp(100).unwrap();
        let end = OffsetDateTime::from_unix_timestamp(200).unwrap();
        let uri = format!(
            "/users/{}/actions?start={}&end={}&limit=0",
            Uuid::new_v4(),
            start
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
            end.format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
        );

        let response = app
            .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn test_user_actions_rejects_limit_too_large() {
        let app = HttpDashboardServer::new(create_test_dashboard()).private_router();

        let start = OffsetDateTime::from_unix_timestamp(100).unwrap();
        let end = OffsetDateTime::from_unix_timestamp(200).unwrap();
        let uri = format!(
            "/users/{}/actions?start={}&end={}&limit=1001",
            Uuid::new_v4(),
            start
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
            end.format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
        );

        let response = app
            .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn test_error_mapping_validation() {
        let err = ApiError::Backend(BackendError::Validation("test".to_string()));
        let response = err.into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn test_error_mapping_not_found() {
        let err = ApiError::Backend(BackendError::NotFound("test".to_string()));
        let response = err.into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn test_error_mapping_internal() {
        let err = ApiError::Backend(BackendError::Internal("test".to_string()));
        let response = err.into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    fn test_error_mapping_bad_request() {
        let err = ApiError::BadRequest("test".to_string());
        let response = err.into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn test_default_limit() {
        assert_eq!(default_limit(), 100);
    }

    #[test]
    fn test_max_limit() {
        assert_eq!(MAX_LIMIT, 1000);
    }

    struct MockTelemetrySource;

    #[async_trait::async_trait]
    impl crate::analytics::TelemetrySource for MockTelemetrySource {
        async fn fetch_stream(
            &self,
            _user_id: UserId,
            _start: OffsetDateTime,
            _end: OffsetDateTime,
        ) -> Result<Vec<crate::analytics::TelemetryEvent>, crate::analytics::AnalyticsError>
        {
            Ok(vec![])
        }
    }
    #[tokio::test]
    async fn daily_work_endpoint_validates_boundaries_and_returns_totals() {
        let user = Uuid::new_v4();
        for (query, status) in [
            ("boundaries=0,50000,100000", StatusCode::OK),
            ("boundaries=0,0", StatusCode::BAD_REQUEST),
            ("boundaries=0,31708800001", StatusCode::BAD_REQUEST),
            ("boundaries=garbage,100", StatusCode::BAD_REQUEST),
            (
                "boundaries=0,100&exclude_device_ids=invalid",
                StatusCode::BAD_REQUEST,
            ),
        ] {
            let app = HttpDashboardServer::new(create_test_dashboard()).private_router();
            let response = app
                .oneshot(
                    Request::builder()
                        .uri(format!("/users/{user}/daily-work?{query}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), status);
            if status == StatusCode::OK {
                let body = axum::body::to_bytes(response.into_body(), 1024)
                    .await
                    .unwrap();
                assert_eq!(&body[..], b"[0,0]");
            }
        }
    }

    #[tokio::test]
    async fn test_user_analytics_returns_200() {
        let app = HttpDashboardServer::new(create_test_dashboard()).private_router();

        let start = OffsetDateTime::from_unix_timestamp(100).unwrap();
        let end = OffsetDateTime::from_unix_timestamp(200).unwrap();
        let uri = format!(
            "/users/{}/analytics?start={}&end={}",
            Uuid::new_v4(),
            start
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
            end.format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
        );

        let response = app
            .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    struct InMemoryUserRepo(std::sync::Mutex<Vec<UserSummary>>);

    #[async_trait::async_trait]
    impl UserRepository for InMemoryUserRepo {
        async fn create_user(&self, name: &str) -> Result<UserSummary, BackendError> {
            let user = UserSummary {
                id: UserId(Uuid::new_v4()),
                name: name.to_owned(),
                role: None,
            };
            self.0.lock().unwrap().push(user.clone());
            Ok(user)
        }

        async fn list_users(&self) -> Result<Vec<UserSummary>, BackendError> {
            Ok(self.0.lock().unwrap().clone())
        }

        async fn find_user(&self, user_id: UserId) -> Result<Option<UserSummary>, BackendError> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .iter()
                .find(|u| u.id == user_id)
                .cloned())
        }

        async fn update_user_role(
            &self,
            user_id: UserId,
            role: Option<&str>,
        ) -> Result<Option<UserSummary>, BackendError> {
            let mut guard = self.0.lock().unwrap();
            let Some(user) = guard.iter_mut().find(|u| u.id == user_id) else {
                return Ok(None);
            };
            user.role = role.map(str::to_owned);
            Ok(Some(user.clone()))
        }
    }

    #[tokio::test]
    async fn role_update_team_overview_and_role_benchmark_endpoints() {
        let user_id = UserId(Uuid::new_v4());
        let repo = Arc::new(InMemoryUserRepo(std::sync::Mutex::new(vec![UserSummary {
            id: user_id,
            name: "Alice".to_owned(),
            role: None,
        }])));
        let analytics = Arc::new(crate::analytics::AnalyticsEngine::with_defaults(Arc::new(
            MockTelemetrySource,
        )));
        let dashboard = Arc::new(
            DashboardService::new(repo, Arc::new(MockActionRepo)).with_analytics(analytics),
        );

        let app = HttpDashboardServer::new(dashboard.clone()).private_router();
        let patch_resp = app
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/users/{}/role", user_id.0))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"role":"  Backend  "}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(patch_resp.status(), StatusCode::OK);
        let updated: UserSummary = serde_json::from_slice(
            &axum::body::to_bytes(patch_resp.into_body(), 4096)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(updated.role.as_deref(), Some("Backend"));

        let start = OffsetDateTime::from_unix_timestamp(0)
            .unwrap()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();
        let end = OffsetDateTime::from_unix_timestamp(1000)
            .unwrap()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();

        let overview_app = HttpDashboardServer::new(dashboard.clone()).private_router();
        let overview_resp = overview_app
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/api/team/overview?start={start}&end={end}&boundaries=0,500000,1000000&classifier=rules"
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(overview_resp.status(), StatusCode::OK);
        let report: crate::dashboard::TeamOverviewReport = serde_json::from_slice(
            &axum::body::to_bytes(overview_resp.into_body(), 16_384)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(report.members.len(), 1);
        assert_eq!(report.members[0].role.as_deref(), Some("Backend"));
        assert_eq!(report.roles.len(), 1);
        assert_eq!(report.members[0].daily_work_ms.len(), 2);

        let bench_app = HttpDashboardServer::new(dashboard).private_router();
        let bench_resp = bench_app
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/users/{}/role-benchmark?start={start}&end={end}&classifier=rules",
                        user_id.0
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bench_resp.status(), StatusCode::OK);
        let bench: crate::dashboard::UserRoleBenchmark = serde_json::from_slice(
            &axum::body::to_bytes(bench_resp.into_body(), 4096)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(bench.role.as_deref(), Some("Backend"));
        assert!(bench.benchmark.is_none());
    }
}
