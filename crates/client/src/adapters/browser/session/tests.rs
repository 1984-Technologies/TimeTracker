use serde_json::{Value, json};
use timetracker_model::{Observation, ObservationKind};
use tokio::{io::DuplexStream, task::JoinHandle};
use tokio_tungstenite::tungstenite::protocol::{
    Role,
    frame::{
        Frame,
        coding::{Data, OpCode},
    },
};

use super::*;

const SOURCE: &str = "11111111-1111-4111-8111-111111111111/22222222-2222-4222-8222-222222222222";
type Socket = WebSocketStream<DuplexStream>;

async fn sockets(capacity: usize, config: Option<WebSocketConfig>) -> (Socket, Socket) {
    let (server, peer) = tokio::io::duplex(capacity);
    // The test starts at the authenticated handoff boundary, after HTTP/hello/ready.
    let server = WebSocketStream::from_raw_socket(server, Role::Server, config).await;
    let peer = WebSocketStream::from_raw_socket(peer, Role::Client, None).await;
    (server, peer)
}

struct Session {
    peer: Socket,
    output: mpsc::Receiver<AdapterOutput>,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<Result<(), ClientError>>,
}

async fn start(capacity: usize) -> Session {
    start_with_socket_capacity(capacity, 4 * MAX_MESSAGE_SIZE).await
}

async fn start_with_socket_capacity(capacity: usize, socket_capacity: usize) -> Session {
    let (server, peer) = sockets(socket_capacity, Some(websocket_config())).await;
    let mut adapter = BrowserSessionAdapter::new(SOURCE.into(), server);
    assert_eq!(adapter.id(), "browser.session");
    assert_eq!(adapter.observation_type(), ObservationType::BrowserActivity);
    assert_eq!(adapter.probe().await, AdapterStatus::Available);
    let (output_tx, output) = mpsc::channel(capacity);
    let (shutdown, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move { adapter.run(output_tx, shutdown_rx).await });
    Session {
        peer,
        output,
        shutdown,
        task,
    }
}

fn event(tab_id: i64) -> Value {
    json!({"v":1, "type":"event", "source_id":SOURCE, "occurred_at_ms":1796119200123_i64,
        "event":{"kind":"active_tab_changed", "window_id":3, "tab_id":tab_id, "title":"Rust 🦀"}})
}

async fn send(peer: &mut Socket, value: Value) {
    tokio::time::timeout(
        Duration::from_secs(1),
        peer.send(Message::text(value.to_string())),
    )
    .await
    .unwrap()
    .unwrap();
}

async fn control(peer: &mut Socket) -> Value {
    let message = tokio::time::timeout(Duration::from_secs(1), peer.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

async fn fence(peer: &mut Socket) {
    send(peer, json!({"v":1, "type":"ping", "id":"fence 🦀"})).await;
    assert_eq!(
        control(peer).await,
        json!({"v":1, "type":"pong", "id":"fence 🦀"})
    );
}

async fn completed(task: JoinHandle<Result<(), ClientError>>) -> Result<(), ClientError> {
    tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .unwrap()
        .unwrap()
}

fn observation(output: AdapterOutput) -> Observation {
    match output {
        AdapterOutput::Observation(observation) => observation,
        _ => panic!("expected observation"),
    }
}

#[tokio::test]
async fn forwards_live_events_without_responses_deduplication_or_reordering() {
    let mut session = start(8).await;
    for tab in [17, 17, 2] {
        send(&mut session.peer, event(tab)).await;
    }
    // The first outbound message must be pong: events receive no acknowledgments.
    fence(&mut session.peer).await;
    for tab in [17, 17, 2] {
        let actual = observation(session.output.recv().await.unwrap());
        assert_eq!(
            actual.occurred_at.unix_timestamp_nanos(),
            1796119200123_i128 * 1_000_000
        );
        assert_eq!(
            actual.kind,
            ObservationKind::ActiveBrowserTabChanged {
                source_id: SOURCE.into(),
                window_id: 3,
                tab_id: tab,
                title: Some("Rust 🦀".into()),
                domain: None,
                embedding_gemma_2: Vec::new(),
            }
        );
    }
    session.shutdown.send_replace(true);
    completed(session.task).await.unwrap();
}

#[tokio::test]
async fn drops_full_intake_events_and_keeps_processing_heartbeats_and_new_events() {
    let mut session = start(1).await;
    send(&mut session.peer, event(1)).await;
    send(&mut session.peer, event(2)).await;
    fence(&mut session.peer).await;
    assert!(matches!(
        observation(session.output.recv().await.unwrap()).kind,
        ObservationKind::ActiveBrowserTabChanged { tab_id: 1, .. }
    ));
    assert!(session.output.try_recv().is_err());
    send(&mut session.peer, event(3)).await;
    fence(&mut session.peer).await;
    assert!(matches!(
        observation(session.output.recv().await.unwrap()).kind,
        ObservationKind::ActiveBrowserTabChanged { tab_id: 3, .. }
    ));
    assert!(session.output.try_recv().is_err());
    session.shutdown.send_replace(true);
    completed(session.task).await.unwrap();
}

#[tokio::test]
async fn malformed_or_binary_messages_end_only_their_own_session() {
    let mut healthy = start(8).await;
    for message in [
        Message::text("{secret-invalid-json"),
        Message::Binary(vec![1, 2].into()),
        Message::text(json!({"v":1,"type":"hello","token":"secret"}).to_string()),
    ] {
        let mut broken = start(8).await;
        broken.peer.send(message).await.unwrap();
        let error = control(&mut broken.peer).await;
        assert_eq!(error["type"], "error");
        assert_eq!(error["code"], "invalid_message");
        assert!(!error.to_string().contains("secret"));
        let error = completed(broken.task).await.unwrap_err();
        assert!(!error.to_string().contains("secret"));
        assert!(broken.output.recv().await.is_none());
        send(&mut healthy.peer, event(17)).await;
        fence(&mut healthy.peer).await;
        assert!(healthy.output.recv().await.is_some());
    }
    healthy.shutdown.send_replace(true);
    completed(healthy.task).await.unwrap();
}

#[tokio::test]
async fn accepts_exact_byte_limit_and_rejects_oversized_fragmented_messages() {
    let mut session = start(8).await;
    let mut value = event(17);
    value["event"]["title"] = json!("");
    let overhead = value.to_string().len();
    value["event"]["title"] = json!("я".repeat((MAX_MESSAGE_SIZE - overhead) / 2));
    if value.to_string().len() < MAX_MESSAGE_SIZE {
        value["event"]["title"] = json!(format!("{}x", value["event"]["title"].as_str().unwrap()));
    }
    let text = value.to_string();
    assert_eq!(text.len(), MAX_MESSAGE_SIZE);
    // Fragments are individually below the limit; the assembled text is exactly at it.
    let split = overhead; // Bytes can split a UTF-8 code point; reassembly must still work.
    session
        .peer
        .send(Message::Frame(Frame::message(
            text.as_bytes()[..split].to_vec(),
            OpCode::Data(Data::Text),
            false,
        )))
        .await
        .unwrap();
    session
        .peer
        .send(Message::Frame(Frame::message(
            text.as_bytes()[split..].to_vec(),
            OpCode::Data(Data::Continue),
            true,
        )))
        .await
        .unwrap();
    fence(&mut session.peer).await;
    assert!(session.output.recv().await.is_some());
    // Each frame fits, but their aggregate exceeds 64 KiB by one byte.
    let oversized = format!("{text} ");
    for (bytes, opcode, last) in [
        (&oversized.as_bytes()[..32768], Data::Text, false),
        (&oversized.as_bytes()[32768..], Data::Continue, true),
    ] {
        session
            .peer
            .send(Message::Frame(Frame::message(
                bytes.to_vec(),
                OpCode::Data(opcode),
                last,
            )))
            .await
            .unwrap();
    }
    assert_eq!(
        control(&mut session.peer).await["code"],
        "message_too_large"
    );
    assert!(completed(session.task).await.is_err());
    assert!(session.output.recv().await.is_none());
}

#[tokio::test(start_paused = true)]
async fn heartbeats_require_matching_pongs_even_while_events_arrive() {
    let mut session = start(8).await;
    fence(&mut session.peer).await;
    tokio::time::advance(HEARTBEAT_INTERVAL).await;
    let ping = control(&mut session.peer).await;
    assert_eq!(ping["type"], "ping");
    send(
        &mut session.peer,
        json!({"v":1,"type":"pong","id":ping["id"]}),
    )
    .await;
    fence(&mut session.peer).await;
    assert!(matches!(
        session.output.try_recv(),
        Ok(AdapterOutput::SensorHeartbeat(
            ObservationType::BrowserActivity
        ))
    ));
    tokio::time::advance(HEARTBEAT_INTERVAL).await;
    assert_eq!(control(&mut session.peer).await["type"], "ping");
    send(&mut session.peer, json!({"v":1,"type":"pong","id":"wrong"})).await;
    send(&mut session.peer, event(1)).await;
    fence(&mut session.peer).await;
    assert!(session.output.recv().await.is_some());
    tokio::time::advance(HEARTBEAT_TIMEOUT).await;
    assert_eq!(
        control(&mut session.peer).await["code"],
        "heartbeat_timeout"
    );
    assert!(completed(session.task).await.is_err());
}

#[tokio::test]
async fn responds_to_websocket_ping_and_clean_close() {
    let mut session = start(1).await;
    session
        .peer
        .send(Message::Ping(vec![1, 2, 3].into()))
        .await
        .unwrap();
    assert_eq!(
        session.peer.next().await.unwrap().unwrap(),
        Message::Pong(vec![1, 2, 3].into())
    );
    session.peer.close(None).await.unwrap();
    completed(session.task).await.unwrap();
}

#[tokio::test]
async fn exits_on_shutdown_sender_drop_closed_output_and_disconnect() {
    let session = start(1).await;
    session.shutdown.send_replace(true);
    completed(session.task).await.unwrap();
    let session = start(1).await;
    drop(session.shutdown);
    completed(session.task).await.unwrap();
    let session = start(1).await;
    drop(session.output);
    completed(session.task).await.unwrap();
    let session = start(1).await;
    drop(session.peer);
    assert!(completed(session.task).await.is_err());
}

#[tokio::test]
async fn shutdown_cancels_a_blocked_control_write() {
    let mut session = start_with_socket_capacity(1, 64).await;
    send(
        &mut session.peer,
        json!({"v":1,"type":"ping","id":"x".repeat(4096)}),
    )
    .await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(!session.task.is_finished());
    // Do not drain the peer: the pong cannot fit in the transport buffer.
    session.shutdown.send_replace(true);
    completed(session.task).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn bounds_stalled_control_writes() {
    let mut session = start_with_socket_capacity(1, 64).await;
    send(
        &mut session.peer,
        json!({"v":1,"type":"ping","id":"x".repeat(4096)}),
    )
    .await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(WRITE_TIMEOUT).await;
    assert!(
        completed(session.task)
            .await
            .unwrap_err()
            .to_string()
            .contains("write stalled")
    );
}

#[tokio::test]
async fn rejects_unbounded_handoff_and_invalid_source() {
    for (source, config) in [(SOURCE, None), ("invalid", Some(websocket_config()))] {
        let (server, _peer) = sockets(4096, config).await;
        let mut adapter = BrowserSessionAdapter::new(source.into(), server);
        assert!(matches!(
            adapter.probe().await,
            AdapterStatus::Unavailable { .. }
        ));
        let (output, _rx) = mpsc::channel(1);
        let (_shutdown, shutdown_rx) = watch::channel(false);
        assert!(adapter.run(output, shutdown_rx).await.is_err());
    }
}

#[tokio::test]
async fn client_pipeline_assigns_installation_and_event_ids_without_changing_observations() {
    use crate::{event_service::ClientEventService, queue::EventQueue, upload::GrpcUploadClient};
    use std::sync::Arc;
    use timetracker_model::{DeviceId, EventKind};
    use timetracker_proto::metrics::{
        UploadEventsRequest, UploadEventsResponse,
        client_metrics_uploader_server::{ClientMetricsUploader, ClientMetricsUploaderServer},
        event_message,
    };
    use tokio_stream::wrappers::TcpListenerStream;
    use tonic::{Request, Response, Status, transport::Server};

    struct Capture(mpsc::Sender<UploadEventsRequest>);
    #[tonic::async_trait]
    impl ClientMetricsUploader for Capture {
        async fn upload_events(
            &self,
            request: Request<UploadEventsRequest>,
        ) -> Result<Response<UploadEventsResponse>, Status> {
            let request = request.into_inner();
            let accepted_event_ids = request
                .events
                .iter()
                .map(|event| event.id.clone())
                .collect();
            self.0.send(request).await.unwrap();
            Ok(Response::new(UploadEventsResponse { accepted_event_ids }))
        }
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (capture_tx, mut capture_rx) = mpsc::channel(1);
    let (server_stop, server_shutdown) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        Server::builder()
            .add_service(ClientMetricsUploaderServer::new(Capture(capture_tx)))
            .serve_with_incoming_shutdown(TcpListenerStream::new(listener), async {
                let _ = server_shutdown.await;
            })
            .await
            .unwrap();
    });
    let uploader = GrpcUploadClient::new(format!("http://{address}")).unwrap();

    let mut session = start(8).await;
    let device_id = DeviceId(Uuid::new_v4());
    let queue = Arc::new(EventQueue::new());
    let service = ClientEventService::new(device_id, queue.clone(), uploader.clone());
    let record = tokio::spawn(async move { service.record_outputs(session.output).await });
    for kind in [
        "active_tab_changed",
        "active_tab_title_changed",
        "window_focus_changed",
    ] {
        let mut value = event(17);
        value["event"] = if kind == "window_focus_changed" {
            json!({"kind":kind,"focused":false})
        } else {
            json!({"kind":kind,"window_id":3,"tab_id":17,"domain":"docs.rs"})
        };
        send(&mut session.peer, value).await;
    }
    fence(&mut session.peer).await;
    session.shutdown.send_replace(true);
    completed(session.task).await.unwrap();
    completed(record).await.unwrap();
    let events = queue.pending(10).await.unwrap();
    assert_eq!(events.len(), 3);
    for event in &events {
        assert_eq!(event.device_id, device_id);
        assert!(!event.id.0.is_nil());
        assert_eq!(
            event.occurred_at.unix_timestamp_nanos(),
            1796119200123_i128 * 1_000_000
        );
    }
    assert_ne!(events[0].id, events[1].id);
    assert_ne!(events[1].id, events[2].id);
    assert!(matches!(
        events[0].kind,
        EventKind::Observation(ObservationKind::ActiveBrowserTabChanged { title: None, .. })
    ));
    assert!(matches!(
        events[1].kind,
        EventKind::Observation(ObservationKind::ActiveBrowserTabTitleChanged { title: None, .. })
    ));
    assert!(matches!(
        events[2].kind,
        EventKind::Observation(ObservationKind::BrowserWindowFocusChanged {
            window_id: None,
            focused: false,
            ..
        })
    ));

    let accepted = uploader.send(device_id, &events).await.unwrap();
    assert_eq!(
        accepted,
        events.iter().map(|event| event.id).collect::<Vec<_>>()
    );
    let uploaded = capture_rx.recv().await.unwrap();
    assert_eq!(uploaded.device_id, device_id.0.to_string());
    for (wire, event) in uploaded.events.iter().zip(&events) {
        assert_eq!(wire.id, event.id.0.to_string());
        assert_eq!(wire.device_id, device_id.0.to_string());
        assert_eq!(wire.occurred_at_unix_nanos, 1796119200123_i64 * 1_000_000);
        match wire.kind.as_ref().unwrap() {
            event_message::Kind::ActiveBrowserTabChanged(tab) => {
                assert_eq!(tab.source_id, SOURCE);
                assert_eq!(tab.domain.as_deref(), Some("docs.rs"));
                assert_eq!((tab.window_id, tab.tab_id, &tab.title), (3, 17, &None));
            }
            event_message::Kind::ActiveBrowserTabTitleChanged(tab) => {
                assert_eq!(tab.source_id, SOURCE);
                assert_eq!(tab.domain.as_deref(), Some("docs.rs"));
                assert_eq!((tab.window_id, tab.tab_id, &tab.title), (3, 17, &None));
            }
            event_message::Kind::BrowserWindowFocusChanged(focus) => {
                assert_eq!(focus.source_id, SOURCE);
                assert_eq!(focus.window_id, None);
                assert!(!focus.focused);
            }
            _ => panic!("expected a browser observation"),
        }
    }
    server_stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(1), server)
        .await
        .unwrap()
        .unwrap();
}
