use sqlx::postgres::PgPoolOptions;
use std::env;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::watch;
use tracing::{error, info};

use timetracker_backend::auth::{AuthService, hash_password, jwt_key};
use timetracker_backend::repositories::{AdminAccountRepository, PostgresAdminAccountRepository};
use timetracker_backend::{
    BackendError,
    analytics::AnalyticsEngine,
    api::{ApiServer, GrpcMetricsServer, HttpDashboardServer, dashboard_origin},
    collection::MetricsCollectionService,
    dashboard::DashboardService,
    repositories::{
        DeviceRepository, EventRepository, PostgresDeviceRepository, PostgresEventRepository,
        PostgresTelemetrySource, PostgresUserActionRepository, PostgresUserRepository,
        UserActionRepository, UserRepository,
    },
};

fn read_env_var(name: &str) -> Result<String, BackendError> {
    env::var(name).map_err(|e| {
        BackendError::Validation(format!("Failed to read environment variable {name}: {e}"))
    })
}

fn read_socket_addr(name: &str) -> Result<SocketAddr, BackendError> {
    let var = read_env_var(name)?;
    var.parse::<SocketAddr>().map_err(|e| {
        BackendError::Validation(format!("Invalid socket address in {name} ('{var}'): {e}"))
    })
}

async fn wait_for_shutdown_signal(shutdown_tx: watch::Sender<bool>) {
    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            error!("Failed to listen for Ctrl+C signal: {e}");
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(e) => error!("Failed to listen for SIGTERM signal: {e}"),
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {
            info!("Received Ctrl+C, initiating graceful shutdown...");
        },
        _ = terminate => {
            info!("Received SIGTERM, initiating graceful shutdown...");
        },
    }

    let _ = shutdown_tx.send(true);
}

#[tokio::main]
async fn main() -> Result<(), BackendError> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,timetracker_backend=debug".into()),
        )
        .init();
    info!("Starting TimeTracker backend service...");

    let jwt_secret = read_env_var("JWT_SECRET")?;
    jwt_key(&jwt_secret)?;
    let origin = dashboard_origin()?;
    info!(dashboard_origin = ?origin, "Configured dashboard CORS origin");
    let database_url = read_env_var("DATABASE_URL")?;
    let initial_admin_username = read_env_var("INITIAL_ADMIN_USERNAME")?;
    let initial_admin_password = read_env_var("INITIAL_ADMIN_PASSWORD")?;
    let grpc_bind_addr = read_socket_addr("GRPC_BIND_ADDR")?;
    let http_bind_addr = read_socket_addr("HTTP_BIND_ADDR")?;
    info!("Connecting to PostgreSQL database...");

    let db_pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(&database_url)
        .await
        .map_err(|e| {
            error!("Failed to connect to PostgreSQL: {e}");
            BackendError::Internal(format!("Failed to connect to PostgreSQL: {e}"))
        })?;
    info!("Successfully connected to PostgreSQL");

    sqlx::raw_sql(include_str!("../schema.sql"))
        .execute(&db_pool)
        .await
        .map_err(|e| {
            BackendError::Internal(format!("Failed to initialize PostgreSQL schema: {e}"))
        })?;

    let admin_repository = PostgresAdminAccountRepository::new(db_pool.clone());
    let initial_admin_password_hash = hash_password(&initial_admin_password)?;
    admin_repository
        .ensure_initial_account(&initial_admin_username, &initial_admin_password_hash)
        .await?;

    let device_repository: Arc<dyn DeviceRepository> =
        Arc::new(PostgresDeviceRepository::new(db_pool.clone()));
    let event_repository: Arc<dyn EventRepository> =
        Arc::new(PostgresEventRepository::new(db_pool.clone()));
    let user_repository: Arc<dyn UserRepository> =
        Arc::new(PostgresUserRepository::new(db_pool.clone()));
    let user_action_repository: Arc<dyn UserActionRepository> =
        Arc::new(PostgresUserActionRepository::new(db_pool.clone()));
    let telemetry_source = Arc::new(PostgresTelemetrySource::new(db_pool));
    let analytics_engine = Arc::new(AnalyticsEngine::with_defaults(telemetry_source));

    let auth = Arc::new(AuthService::new(
        Arc::new(admin_repository),
        device_repository.clone(),
        jwt_secret,
    ));

    let collection_service = Arc::new(MetricsCollectionService::new(
        device_repository,
        event_repository,
    ));
    let dashboard_service = Arc::new(
        DashboardService::new(user_repository, user_action_repository)
            .with_analytics(analytics_engine),
    );

    let grpc_server = GrpcMetricsServer::new(collection_service).with_auth(auth.clone());
    let http_server = HttpDashboardServer::new(dashboard_service).with_auth(auth);

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    tokio::spawn(wait_for_shutdown_signal(shutdown_tx.clone()));

    info!("Starting gRPC server on {grpc_bind_addr}");
    let grpc_future = grpc_server.serve(grpc_bind_addr, shutdown_rx.clone());

    info!("Starting HTTP dashboard server on {http_bind_addr}");
    let http_future = http_server.serve(http_bind_addr, shutdown_rx);

    let result = tokio::try_join!(grpc_future, http_future);

    let _ = shutdown_tx.send(true);

    if let Err(ref e) = result {
        error!("Fatal server error encountered: {e}");
    } else {
        info!("Backend servers stopped cleanly");
    }
    result?;

    Ok(())
}
