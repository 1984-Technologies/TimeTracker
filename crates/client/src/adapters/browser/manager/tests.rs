use super::*;
use serde_json::{Value, json};
use timetracker_model::ObservationKind;
use tokio_tungstenite::{WebSocketStream, connect_async, tungstenite::client::IntoClientRequest};

const SOURCE: &str = "11111111-1111-4111-8111-111111111111/22222222-2222-4222-8222-222222222222";
const OTHER: &str = "33333333-3333-4333-8333-333333333333/44444444-4444-4444-8444-444444444444";
const ORIGIN: &str = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
type Peer = WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

struct Harness {
    address: SocketAddr,
    manager: BrowserAdapterManager,
    pairing: Arc<PairingTokenStore>,
    output: mpsc::Receiver<AdapterOutput>,
    shutdown: watch::Sender<bool>,
    task: tokio::task::JoinHandle<Result<(), ClientError>>,
    directory: std::path::PathBuf,
}
impl Drop for Harness {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}
impl Harness {
    async fn start() -> Self {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = port.local_addr().unwrap();
        drop(port);
        let directory =
            std::env::temp_dir().join(format!("timetracker-browser-test-{}", Uuid::new_v4()));
        let pairing = Arc::new(PairingTokenStore::load_at(directory.join("token")).unwrap());
        let manager = BrowserAdapterManager::new(address, vec![ORIGIN.into()])
            .with_pairing(Arc::clone(&pairing));
        let mut adapter = manager.clone();
        let (output_tx, output) = mpsc::channel(16);
        let (shutdown, shutdown_rx) = watch::channel(false);
        let task = tokio::spawn(async move { adapter.run(output_tx, shutdown_rx).await });
        let harness = Self {
            address,
            manager,
            pairing,
            output,
            shutdown,
            task,
            directory,
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if TcpStream::connect(address).await.is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        harness
    }
    async fn socket(&self) -> Peer {
        let mut request = format!("ws://{}/browser-events", self.address)
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("Origin", ORIGIN.parse().unwrap());
        connect_async(request).await.unwrap().0
    }
    async fn authenticate(&self, source: &str, token: &str) -> (Peer, Value) {
        let mut peer = self.socket().await;
        send(
            &mut peer,
            json!({"v":1,"type":"hello","source_id":source,"browser":"chromium","token":token}),
        )
        .await;
        let response = read(&mut peer).await;
        (peer, response)
    }
    async fn ready(&self, source: &str) -> Peer {
        let (peer, response) = self.authenticate(source, &self.pairing.current()).await;
        assert_eq!(response, json!({"v":1,"type":"ready"}));
        peer
    }
    async fn stop(&mut self) {
        self.shutdown.send_replace(true);
        tokio::time::timeout(Duration::from_secs(1), &mut self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(1), self.output.recv())
                .await
                .unwrap()
                .is_none()
        );
    }
}
async fn send(peer: &mut Peer, value: Value) {
    peer.send(Message::text(value.to_string())).await.unwrap();
}
async fn read(peer: &mut Peer) -> Value {
    let received = tokio::time::timeout(Duration::from_secs(1), peer.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(received.to_text().unwrap()).unwrap()
}
async fn closed(peer: &mut Peer) {
    let message = tokio::time::timeout(Duration::from_secs(1), peer.next())
        .await
        .unwrap();
    assert!(
        matches!(message, None | Some(Err(_)) | Some(Ok(Message::Close(_)))),
        "{message:?}"
    );
}
async fn fence(peer: &mut Peer) {
    send(peer, json!({"v":1,"type":"ping","id":"test"})).await;
    assert_eq!(read(peer).await, json!({"v":1,"type":"pong","id":"test"}));
}

#[tokio::test]
async fn handshake_keeps_session_alive_and_forwards_events() {
    let mut harness = Harness::start().await;
    let mut peer = harness.ready(SOURCE).await;
    fence(&mut peer).await;
    send(
        &mut peer,
        json!({"v":1,"type":"event","source_id":SOURCE,"occurred_at_ms":1796119200123_i64,
        "event":{"kind":"active_tab_changed","window_id":3,"tab_id":17}}),
    )
    .await;
    fence(&mut peer).await;
    let output = harness.output.recv().await.unwrap();
    assert!(
        matches!(output, AdapterOutput::Observation(observation) if matches!(observation.kind, ObservationKind::ActiveBrowserTabChanged { tab_id:17, .. }))
    );
    assert_eq!(harness.manager.connected_browsers(), ["Chromium"]);
    peer.close(None).await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while !harness.manager.connected_browsers().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    harness.stop().await;
}

#[tokio::test]
async fn invalid_token_is_isolated_and_source_replacement_preserves_other_sessions() {
    let mut harness = Harness::start().await;
    let (_rejected, response) = harness
        .authenticate(SOURCE, &super::super::token::generate_pairing_token())
        .await;
    assert_eq!(response["code"], "invalid_token");
    assert!(harness.manager.connected_browsers().is_empty());
    let mut old = harness.ready(SOURCE).await;
    let mut other = harness.ready(OTHER).await;
    let mut replacement = harness.ready(SOURCE).await;
    closed(&mut old).await;
    fence(&mut replacement).await;
    fence(&mut other).await;
    assert_eq!(
        harness.manager.connected_browsers(),
        ["Chromium", "Chromium"]
    );
    let mut newest = harness.ready(SOURCE).await;
    closed(&mut replacement).await;
    fence(&mut newest).await;
    harness.stop().await;
    assert!(harness.manager.connected_browsers().is_empty());
}

#[tokio::test]
async fn shutdown_cancels_pending_upgrades_hellos_and_live_sessions() {
    let mut harness = Harness::start().await;
    let _pending_upgrade = TcpStream::connect(harness.address).await.unwrap();
    let mut pending_hello = harness.socket().await;
    let mut live = harness.ready(SOURCE).await;
    harness.stop().await;
    closed(&mut pending_hello).await;
    closed(&mut live).await;
    assert!(TcpStream::connect(harness.address).await.is_err());
}

#[tokio::test]
async fn rotation_revokes_live_and_pending_connections_and_requires_new_token() {
    let mut harness = Harness::start().await;
    let old_token = harness.pairing.current();
    let mut live = harness.ready(SOURCE).await;
    let mut pending = harness.socket().await;
    let new_token = harness.pairing.regenerate().unwrap();
    closed(&mut live).await;
    closed(&mut pending).await;
    let (_, response) = harness.authenticate(SOURCE, &old_token).await;
    assert_eq!(response["code"], "invalid_token");
    assert!(harness.manager.connected_browsers().is_empty());
    let (mut peer, response) = harness.authenticate(SOURCE, &new_token).await;
    assert_eq!(response["type"], "ready");
    fence(&mut peer).await;
    harness.stop().await;
}

#[tokio::test]
async fn rejects_web_origins_missing_origin_wrong_path_and_invalid_source() {
    let mut harness = Harness::start().await;
    for (path, origin) in [
        ("/browser-events", Some("https://example.com")),
        ("/browser-events", None),
        ("/other", Some(ORIGIN)),
        ("/browser-events", Some("moz-extension://not-allowed")),
    ] {
        let mut request = format!("ws://{}{path}", harness.address)
            .into_client_request()
            .unwrap();
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("Origin", origin.parse().unwrap());
        }
        assert!(connect_async(request).await.is_err());
    }
    let (_, response) = harness
        .authenticate("fake/source", &harness.pairing.current())
        .await;
    assert_eq!(response["code"], "invalid_protocol");
    let mut peer = harness.ready(SOURCE).await;
    fence(&mut peer).await;
    harness.stop().await;
}

#[tokio::test]
async fn direct_run_rejects_non_loopback_and_honors_initial_shutdown() {
    let mut manager = BrowserAdapterManager::new("0.0.0.0:0".parse().unwrap(), vec![]);
    assert!(matches!(
        manager.probe().await,
        AdapterStatus::Unavailable { .. }
    ));
    let (output, _receiver) = mpsc::channel(1);
    let (_shutdown, shutdown_rx) = watch::channel(false);
    assert!(manager.run(output.clone(), shutdown_rx).await.is_err());
    let (_shutdown, shutdown_rx) = watch::channel(true);
    manager.run(output, shutdown_rx).await.unwrap();
}

#[test]
fn default_origin_policy_accepts_only_extension_origins() {
    assert!(origin_allowed(ORIGIN, &[]));
    assert!(origin_allowed(
        "moz-extension://12345678-1234-1234-1234-123456789abc",
        &[]
    ));
    for origin in [
        "null",
        "http://localhost",
        "https://example.com",
        "chrome-extension://id/path",
        "chrome-extension://id?query",
        "chrome-extension://user@id",
    ] {
        assert!(!origin_allowed(origin, &[]));
    }
}
