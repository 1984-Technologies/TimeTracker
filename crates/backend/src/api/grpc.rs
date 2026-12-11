#![allow(
    clippy::result_large_err,
    reason = "This gRPC module uses tonic::Status for transport errors"
)]

use async_trait::async_trait;
use std::net::SocketAddr;
use std::sync::Arc;
use time::OffsetDateTime;
use timetracker_model::{
    AdapterStatus, DeviceId, Event, EventId, EventKind, ObservationKind, ObservationType,
};
use tokio::sync::watch;
use tonic::{Request, Response, Status, transport::Server};
use uuid::Uuid;

use crate::{BackendError, api::ApiServer, collection::MetricsCollectionService};
pub use timetracker_proto::metrics as proto;

use proto::{
    AdapterStatusMessage, EventMessage, ObservationTypeProto, UploadEventsRequest,
    UploadEventsResponse, adapter_status_message,
    client_metrics_uploader_server::{ClientMetricsUploader, ClientMetricsUploaderServer},
    event_message,
};

#[derive(Clone)]
pub struct GrpcMetricsServer {
    pub(crate) collection: Arc<MetricsCollectionService>,
    auth: Option<Arc<crate::auth::AuthService>>,
}

impl GrpcMetricsServer {
    pub fn new(collection: Arc<MetricsCollectionService>) -> Self {
        Self {
            collection,
            auth: None,
        }
    }
    pub fn with_auth(mut self, auth: Arc<crate::auth::AuthService>) -> Self {
        self.auth = Some(auth);
        self
    }
}

fn parse_uuid(raw: &str, field_name: &str) -> Result<Uuid, Status> {
    if raw.trim().is_empty() {
        return Err(Status::invalid_argument(format!(
            "Field '{field_name}' cannot be empty"
        )));
    }
    Uuid::parse_str(raw)
        .map_err(|e| Status::invalid_argument(format!("Invalid UUID in '{field_name}': {e}")))
}

fn convert_proto_event(
    proto_event: EventMessage,
    batch_device_id: DeviceId,
) -> Result<Event, Status> {
    let event_id = EventId(parse_uuid(&proto_event.id, "events[].id")?);
    let event_device_id = DeviceId(parse_uuid(&proto_event.device_id, "events[].device_id")?);

    if event_device_id != batch_device_id {
        return Err(Status::invalid_argument(format!(
            "Event {} has device_id {} which does not match request device_id {}",
            event_id.0, event_device_id.0, batch_device_id.0
        )));
    }

    let occurred_at =
        OffsetDateTime::from_unix_timestamp_nanos(i128::from(proto_event.occurred_at_unix_nanos))
            .map_err(|e| {
            Status::invalid_argument(format!("Invalid timestamp in event {}: {e}", event_id.0))
        })?;

    let proto_kind = proto_event.kind.ok_or_else(|| {
        Status::invalid_argument(format!("Missing event kind in event {}", event_id.0))
    })?;

    let kind = match proto_kind {
        event_message::Kind::CollectorStarted(_) => EventKind::CollectorStarted,
        event_message::Kind::CollectorStopped(_) => EventKind::CollectorStopped,
        event_message::Kind::Heartbeat(_) => EventKind::Heartbeat,
        event_message::Kind::SensorHeartbeat(value) => EventKind::SensorHeartbeat {
            observation_type: convert_observation_type(value)?,
        },
        event_message::Kind::IdleChanged(idle) => {
            EventKind::Observation(ObservationKind::IdleChanged { idle })
        }
        event_message::Kind::FocusedApplicationChanged(app) => {
            // An empty app ID represents no focused window.
            EventKind::Observation(ObservationKind::FocusedApplicationChanged {
                embedding_gemma_2: convert_tab_embedding(app.embedding_gemma_2)?,
                app_id: app.app_id,
                title: app.title,
            })
        }
        event_message::Kind::KeyboardButtonPressed(keyboard) => {
            if keyboard.key.trim().is_empty() {
                return Err(Status::invalid_argument(
                    "KeyboardButtonPressed.key cannot be empty",
                ));
            }

            EventKind::Observation(ObservationKind::KeyboardButtonPressed { key: keyboard.key })
        }
        event_message::Kind::MouseClicked(mouse) => {
            if mouse.button.trim().is_empty() {
                return Err(Status::invalid_argument(
                    "MouseClicked.button cannot be empty",
                ));
            }

            EventKind::Observation(ObservationKind::MouseClicked {
                button: mouse.button,
                x: mouse.x,
                y: mouse.y,
            })
        }
        event_message::Kind::MouseMoved(mouse) => {
            EventKind::Observation(ObservationKind::MouseMoved {
                x: mouse.x,
                y: mouse.y,
            })
        }
        event_message::Kind::SystemSleepChanged(sleeping) => {
            EventKind::Observation(ObservationKind::SystemSleepChanged { sleeping })
        }
        event_message::Kind::ActiveBrowserTabChanged(changed) => {
            require_source_id(&changed.source_id, "ActiveBrowserTabChanged.source_id")?;
            EventKind::Observation(ObservationKind::ActiveBrowserTabChanged {
                source_id: changed.source_id,
                window_id: changed.window_id,
                tab_id: changed.tab_id,
                title: changed.title,
                domain: changed
                    .domain
                    .as_deref()
                    .and_then(timetracker_model::normalize_browser_domain),
                embedding_gemma_2: convert_tab_embedding(changed.embedding_gemma_2)?,
            })
        }
        event_message::Kind::ActiveBrowserTabTitleChanged(changed) => {
            require_source_id(&changed.source_id, "ActiveBrowserTabTitleChanged.source_id")?;
            EventKind::Observation(ObservationKind::ActiveBrowserTabTitleChanged {
                source_id: changed.source_id,
                window_id: changed.window_id,
                tab_id: changed.tab_id,
                title: changed.title,
                domain: changed
                    .domain
                    .as_deref()
                    .and_then(timetracker_model::normalize_browser_domain),
                embedding_gemma_2: convert_tab_embedding(changed.embedding_gemma_2)?,
            })
        }
        event_message::Kind::BrowserWindowFocusChanged(changed) => {
            require_source_id(&changed.source_id, "BrowserWindowFocusChanged.source_id")?;
            EventKind::Observation(ObservationKind::BrowserWindowFocusChanged {
                source_id: changed.source_id,
                window_id: changed.window_id,
                focused: changed.focused,
            })
        }
        event_message::Kind::MouseKeyboardActivitySummary(summary) => {
            EventKind::Observation(ObservationKind::MouseKeyboardActivitySummary {
                keypress_count: summary.keypress_count,
                mouse_click_count: summary.mouse_click_count,
                mouse_move_count: summary.mouse_move_count,
                window_duration_ms: summary.window_duration_ms,
                kinematics: summary
                    .kinematics
                    .map(|k| timetracker_model::KinematicSummary {
                        trajectory_count: k.trajectory_count,
                        mean_throughput_mbps: k.mean_throughput_mbps,
                        throughput_variance_mbps2: k.throughput_variance_mbps2,
                        mean_velocity_asymmetry_bps: k.mean_velocity_asymmetry_bps,
                        mean_straightness_ratio_bps: k.mean_straightness_ratio_bps,
                        mean_pre_click_hover_ms: k.mean_pre_click_hover_ms,
                        approach_angle_alignment_bps: k.approach_angle_alignment_bps,
                    }),
            })
        }
        event_message::Kind::AdapterStatus(status_msg) => convert_adapter_status(status_msg)?,
    };

    Ok(Event {
        id: event_id,
        device_id: event_device_id,
        occurred_at,
        kind,
    })
}

fn convert_tab_embedding(wire: Vec<i32>) -> Result<Vec<i16>, Status> {
    if wire.is_empty() {
        return Ok(Vec::new());
    }
    if wire.len() != timetracker_model::EMBEDDING_GEMMA_2_DIMENSIONS {
        return Err(Status::invalid_argument(
            "Wrong EmbeddingGemma 2 vector dimension",
        ));
    }
    let vector: Vec<i16> = wire
        .into_iter()
        .map(i16::try_from)
        .collect::<Result<_, _>>()
        .map_err(|_| Status::invalid_argument("EmbeddingGemma 2 sample is out of range"))?;
    if vector.iter().all(|sample| *sample == 0) {
        return Err(Status::invalid_argument("EmbeddingGemma 2 vector is zero"));
    }
    Ok(vector)
}

fn require_source_id(source_id: &str, field_name: &str) -> Result<(), Status> {
    if source_id.trim().is_empty() {
        return Err(Status::invalid_argument(format!(
            "{field_name} cannot be empty"
        )));
    }
    Ok(())
}

fn convert_observation_type(value: i32) -> Result<ObservationType, Status> {
    let obs_type_proto = ObservationTypeProto::try_from(value).map_err(|_| {
        Status::invalid_argument(format!("Unknown observation_type value: {}", value))
    })?;

    Ok(match obs_type_proto {
        ObservationTypeProto::ObservationTypeUnspecified => {
            return Err(Status::invalid_argument(
                "observation_type must be specified",
            ));
        }
        ObservationTypeProto::Idle => ObservationType::Idle,
        ObservationTypeProto::FocusedApplication => ObservationType::FocusedApplication,
        ObservationTypeProto::Keyboard => ObservationType::Keyboard,
        ObservationTypeProto::MouseClick => ObservationType::MouseClick,
        ObservationTypeProto::MouseMove => ObservationType::MouseMove,
        ObservationTypeProto::BrowserActivity => ObservationType::BrowserActivity,
        ObservationTypeProto::MouseKeyboardActivity => ObservationType::MouseKeyboardActivity,
    })
}

fn convert_adapter_status(msg: AdapterStatusMessage) -> Result<EventKind, Status> {
    if msg.adapter_id.trim().is_empty() {
        return Err(Status::invalid_argument("adapter_id cannot be empty"));
    }

    let observation_type = convert_observation_type(msg.observation_type)?;
    let status = match msg.status {
        Some(adapter_status_message::Status::Available(true)) => AdapterStatus::Available,
        Some(adapter_status_message::Status::Available(false)) => {
            return Err(Status::invalid_argument(
                "Available flag cannot be false without a reason",
            ));
        }
        Some(adapter_status_message::Status::UnavailableReason(reason)) => {
            AdapterStatus::Unavailable { reason }
        }
        None => {
            return Err(Status::invalid_argument(
                "AdapterStatusMessage.status must be set",
            ));
        }
    };

    Ok(EventKind::AdapterStatus {
        adapter_id: msg.adapter_id,
        observation_type,
        status,
    })
}

#[tonic::async_trait]
impl ClientMetricsUploader for GrpcMetricsServer {
    async fn upload_events(
        &self,
        request: Request<UploadEventsRequest>,
    ) -> Result<Response<UploadEventsResponse>, Status> {
        let auth = self
            .auth
            .as_ref()
            .ok_or_else(|| Status::unauthenticated("Authentication is not configured"))?;
        let metadata = request.metadata().clone();
        let payload = request.into_inner();

        let batch_device_id = DeviceId(parse_uuid(&payload.device_id, "device_id")?);
        super::auth::authenticate_grpc(auth, &metadata, batch_device_id).await?;

        let domain_events: Vec<Event> = payload
            .events
            .into_iter()
            .map(|raw_event| convert_proto_event(raw_event, batch_device_id))
            .collect::<Result<Vec<Event>, Status>>()?;

        let receipt = self
            .collection
            .collect(batch_device_id, &domain_events)
            .await
            .map_err(|err| match err {
                BackendError::NotFound(message) => Status::not_found(message),
                BackendError::Conflict(message) => Status::already_exists(message),
                BackendError::Validation(message) => Status::invalid_argument(message),
                BackendError::Internal(message) => Status::internal(message),
            })?;

        let accepted_event_ids = receipt
            .accepted
            .into_iter()
            .map(|id| id.0.to_string())
            .collect();

        Ok(Response::new(UploadEventsResponse { accepted_event_ids }))
    }
}

#[async_trait]
impl ApiServer for GrpcMetricsServer {
    async fn serve(
        &self,
        address: SocketAddr,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<(), BackendError> {
        if self.auth.is_none() {
            return Err(BackendError::Validation(
                "Configure authentication before serving gRPC".into(),
            ));
        }
        let svc = ClientMetricsUploaderServer::new(self.clone());

        Server::builder()
            .add_service(svc)
            .serve_with_shutdown(address, async move {
                while !*shutdown.borrow_and_update() {
                    if shutdown.changed().await.is_err() {
                        break;
                    }
                }
            })
            .await
            .map_err(|error| BackendError::Internal(error.to_string()))?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repositories::{DeviceRepository, EventRepository};
    use std::collections::HashMap;
    use timetracker_model::UserId;
    use tonic::Code;

    struct TestDeviceRepo(HashMap<DeviceId, UserId>);
    #[async_trait]
    impl DeviceRepository for TestDeviceRepo {
        async fn find(
            &self,
            device_id: timetracker_model::DeviceId,
        ) -> Result<Option<crate::auth::DeviceRecord>, BackendError> {
            Ok(self
                .0
                .get(&device_id)
                .map(|user_id| crate::auth::DeviceRecord {
                    device_id,
                    user_id: *user_id,
                    credential_hash: "0".repeat(64),
                }))
        }
        async fn list(&self) -> Result<Vec<crate::auth::DeviceRecord>, BackendError> {
            todo!()
        }
        async fn create_approved(
            &self,
            _request: timetracker_model::auth::DeviceApprovalRequest,
        ) -> Result<crate::auth::DeviceRecord, BackendError> {
            todo!()
        }

        async fn owner_of(&self, device_id: DeviceId) -> Result<Option<UserId>, BackendError> {
            Ok(self.0.get(&device_id).copied())
        }
    }

    struct TestEventRepo;
    #[async_trait]
    impl EventRepository for TestEventRepo {
        async fn insert_batch(
            &self,
            _user_id: UserId,
            events: &[Event],
        ) -> Result<Vec<EventId>, BackendError> {
            Ok(events.iter().map(|e| e.id).collect())
        }
    }

    fn setup_grpc_server(known_device: Option<DeviceId>) -> GrpcMetricsServer {
        let mut map = HashMap::new();
        if let Some(dev) = known_device {
            map.insert(dev, UserId(Uuid::new_v4()));
        }
        let devices = Arc::new(TestDeviceRepo(map));
        let admins = Arc::new(crate::repositories::PostgresAdminAccountRepository::new(
            sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://unused@127.0.0.1:1/unused")
                .unwrap(),
        ));
        use base64::Engine;
        let auth = Arc::new(crate::auth::AuthService::new(
            admins,
            devices.clone(),
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([42u8; 32]),
        ));
        let service = Arc::new(MetricsCollectionService::new(
            devices,
            Arc::new(TestEventRepo),
        ));
        GrpcMetricsServer::new(service).with_auth(auth)
    }

    fn authenticated_request(payload: UploadEventsRequest) -> Request<UploadEventsRequest> {
        let now = OffsetDateTime::now_utc().unix_timestamp() as u64;
        let claims = timetracker_model::auth::JwtClaims {
            sub: Uuid::parse_str(&payload.device_id).unwrap_or_default(),
            kind: timetracker_model::auth::PrincipalKind::Device,
            iss: "timetracker".into(),
            aud: "timetracker-api".into(),
            iat: now,
            exp: now + 900,
        };
        let token = jsonwebtoken::encode(
            &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
            &claims,
            &jsonwebtoken::EncodingKey::from_secret(&[42; 32]),
        )
        .unwrap();
        let mut request = Request::new(payload);
        request
            .metadata_mut()
            .insert("authorization", format!("Bearer {token}").parse().unwrap());
        request
    }

    #[tokio::test]
    async fn upload_events_without_configured_authentication_fails_closed() {
        let collection = Arc::new(MetricsCollectionService::new(
            Arc::new(TestDeviceRepo(HashMap::new())),
            Arc::new(TestEventRepo),
        ));
        let server = GrpcMetricsServer::new(collection);
        let request = Request::new(UploadEventsRequest {
            device_id: Uuid::new_v4().to_string(),
            events: vec![],
        });
        assert_eq!(
            server.upload_events(request).await.unwrap_err().code(),
            Code::Unauthenticated
        );
    }

    fn valid_proto_event(event_id: Uuid, device_id: Uuid) -> EventMessage {
        EventMessage {
            id: event_id.to_string(),
            device_id: device_id.to_string(),
            occurred_at_unix_nanos: 1_700_000_000_000_000_000,
            kind: Some(event_message::Kind::Heartbeat(true)),
        }
    }

    #[tokio::test]
    async fn upload_events_succeeds_for_valid_batch() {
        let device_uuid = Uuid::new_v4();
        let event_uuid = Uuid::new_v4();
        let server = setup_grpc_server(Some(DeviceId(device_uuid)));

        let req = authenticated_request(UploadEventsRequest {
            device_id: device_uuid.to_string(),
            events: vec![valid_proto_event(event_uuid, device_uuid)],
        });

        let response = server.upload_events(req).await.unwrap().into_inner();
        assert_eq!(response.accepted_event_ids, vec![event_uuid.to_string()]);
    }

    #[tokio::test]
    async fn upload_events_accepts_no_focused_window() {
        let device_uuid = Uuid::new_v4();
        let event_uuid = Uuid::new_v4();
        let heartbeat_uuid = Uuid::new_v4();
        let server = setup_grpc_server(Some(DeviceId(device_uuid)));
        let mut event = valid_proto_event(event_uuid, device_uuid);
        event.kind = Some(event_message::Kind::FocusedApplicationChanged(
            proto::FocusedApplicationChangedMessage {
                embedding_gemma_2: vec![],
                app_id: String::new(),
                title: None,
            },
        ));

        let converted = convert_proto_event(event.clone(), DeviceId(device_uuid)).unwrap();
        assert_eq!(
            converted.kind,
            EventKind::Observation(ObservationKind::FocusedApplicationChanged {
                embedding_gemma_2: vec![],
                app_id: String::new(),
                title: None,
            })
        );
        let response = server
            .upload_events(authenticated_request(UploadEventsRequest {
                device_id: device_uuid.to_string(),
                events: vec![event, valid_proto_event(heartbeat_uuid, device_uuid)],
            }))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(
            response.accepted_event_ids,
            vec![event_uuid.to_string(), heartbeat_uuid.to_string()]
        );
    }

    #[tokio::test]
    async fn upload_events_rejects_malformed_uuid_with_invalid_argument() {
        let device_uuid = Uuid::new_v4();
        let server = setup_grpc_server(Some(DeviceId(device_uuid)));

        let mut bad_event = valid_proto_event(Uuid::new_v4(), device_uuid);
        bad_event.id = "not-a-valid-uuid".to_string();

        let req = authenticated_request(UploadEventsRequest {
            device_id: device_uuid.to_string(),
            events: vec![valid_proto_event(Uuid::new_v4(), device_uuid), bad_event],
        });

        let err = server.upload_events(req).await.unwrap_err();
        assert_eq!(err.code(), Code::InvalidArgument);
    }

    #[tokio::test]
    async fn upload_events_rejects_unknown_device_with_unauthenticated() {
        let server = setup_grpc_server(None);
        let unknown_device = Uuid::new_v4();

        let req = authenticated_request(UploadEventsRequest {
            device_id: unknown_device.to_string(),
            events: vec![valid_proto_event(Uuid::new_v4(), unknown_device)],
        });

        let err = server.upload_events(req).await.unwrap_err();
        assert_eq!(err.code(), Code::Unauthenticated);
    }

    #[test]
    fn validates_tab_embedding_shape() {
        let mut vector = vec![0; timetracker_model::EMBEDDING_GEMMA_2_DIMENSIONS];
        assert!(convert_tab_embedding(vector.clone()).is_err());
        vector[1] = 123;
        assert_eq!(convert_tab_embedding(vector.clone()).unwrap()[1], 123);
        vector[1] = 40_000;
        assert!(convert_tab_embedding(vector).is_err());
        assert!(convert_tab_embedding(vec![1]).is_err());
        assert!(convert_tab_embedding(Vec::new()).unwrap().is_empty());
    }

    #[test]
    fn converts_sensor_heartbeats_by_output_type() {
        let device = Uuid::new_v4();
        let mut event = valid_proto_event(Uuid::new_v4(), device);
        event.kind = Some(event_message::Kind::SensorHeartbeat(
            ObservationTypeProto::Idle.into(),
        ));
        assert_eq!(
            convert_proto_event(event.clone(), DeviceId(device))
                .unwrap()
                .kind,
            EventKind::SensorHeartbeat {
                observation_type: ObservationType::Idle
            },
        );
        event.kind = Some(event_message::Kind::SensorHeartbeat(0));
        assert_eq!(
            convert_proto_event(event, DeviceId(device))
                .unwrap_err()
                .code(),
            Code::InvalidArgument
        );
    }

    #[test]
    fn convert_proto_event_preserves_kinematic_summary() {
        let device_uuid = Uuid::new_v4();
        let event_uuid = Uuid::new_v4();
        let mut proto_event = valid_proto_event(event_uuid, device_uuid);
        proto_event.kind = Some(event_message::Kind::MouseKeyboardActivitySummary(
            proto::MouseKeyboardActivitySummaryMessage {
                keypress_count: 12,
                mouse_click_count: 2,
                mouse_move_count: 45,
                window_duration_ms: 10_000,
                kinematics: Some(proto::KinematicSummaryMessage {
                    trajectory_count: 3,
                    mean_throughput_mbps: 4250,
                    throughput_variance_mbps2: 310,
                    mean_velocity_asymmetry_bps: 3100,
                    mean_straightness_ratio_bps: 10800,
                    mean_pre_click_hover_ms: 85,
                    approach_angle_alignment_bps: 7400,
                }),
            },
        ));

        let converted = convert_proto_event(proto_event, DeviceId(device_uuid)).unwrap();
        assert_eq!(
            converted.kind,
            EventKind::Observation(ObservationKind::MouseKeyboardActivitySummary {
                keypress_count: 12,
                mouse_click_count: 2,
                mouse_move_count: 45,
                window_duration_ms: 10_000,
                kinematics: Some(timetracker_model::KinematicSummary {
                    trajectory_count: 3,
                    mean_throughput_mbps: 4250,
                    throughput_variance_mbps2: 310,
                    mean_velocity_asymmetry_bps: 3100,
                    mean_straightness_ratio_bps: 10800,
                    mean_pre_click_hover_ms: 85,
                    approach_angle_alignment_bps: 7400,
                }),
            })
        );
    }
}
