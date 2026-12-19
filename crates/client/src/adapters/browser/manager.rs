use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use timetracker_model::{AdapterStatus, ObservationType};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{mpsc, watch},
    task::JoinSet,
};
use tokio_tungstenite::{
    accept_hdr_async_with_config,
    tungstenite::{
        Message,
        handshake::server::{ErrorResponse, Request, Response},
        http::{Response as HttpResponse, StatusCode},
    },
};
use uuid::Uuid;

use super::{
    protocol::{PROTOCOL_VERSION, valid_source_id},
    session::{BrowserSessionAdapter, websocket_config},
    token::PairingTokenStore,
};
use crate::{
    ClientError,
    adapters::{AdapterOutput, DesktopAdapter},
};

pub const DEFAULT_BROWSER_ADDR: &str = "127.0.0.1:50052";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONNECTIONS: usize = 64;
type Sessions = Arc<Mutex<HashMap<String, Session>>>;

struct Session {
    id: Uuid,
    stop: watch::Sender<bool>,
    browser: Option<&'static str>,
}

#[derive(Clone)]
pub struct BrowserAdapterManager {
    pub bind_addr: SocketAddr,
    pub allowed_origins: Vec<String>,
    pairing: Option<Arc<PairingTokenStore>>,
    embeddings: Option<Arc<crate::embedding_runtime::ManagedEmbeddings>>,
    sessions: Sessions,
}

impl BrowserAdapterManager {
    pub fn new(bind_addr: SocketAddr, allowed_origins: Vec<String>) -> Self {
        Self {
            bind_addr,
            allowed_origins,
            pairing: None,
            embeddings: None,
            sessions: Arc::default(),
        }
    }

    pub fn with_pairing(mut self, pairing: Arc<PairingTokenStore>) -> Self {
        self.pairing = Some(pairing);
        self
    }

    #[cfg(feature = "desktop-ui")]
    pub(crate) fn with_embeddings(mut self) -> Self {
        self.embeddings = Some(Arc::default());
        self
    }

    #[cfg(feature = "desktop-ui")]
    pub(crate) fn embeddings(&self) -> Option<Arc<crate::embedding_runtime::ManagedEmbeddings>> {
        self.embeddings.clone()
    }

    pub fn connected_browsers(&self) -> Vec<&'static str> {
        let mut browsers: Vec<_> = self
            .sessions
            .lock()
            .unwrap()
            .values()
            .filter_map(|session| session.browser)
            .collect();
        browsers.sort_unstable();
        browsers
    }

    async fn handle_connection(
        stream: TcpStream,
        allowed_origins: Arc<Vec<String>>,
        expected_token: String,
        sessions: Sessions,
        embeddings: Option<Arc<crate::embedding_runtime::ManagedEmbeddings>>,
        output: mpsc::Sender<AdapterOutput>,
    ) -> Result<(), ClientError> {
        #[allow(clippy::result_large_err)]
        let callback = |req: &Request, response: Response| -> Result<Response, ErrorResponse> {
            let origin = req.headers().get("Origin").and_then(|h| h.to_str().ok());
            if req.uri().path() != "/browser-events"
                || !origin.is_some_and(|origin| origin_allowed(origin, &allowed_origins))
            {
                return Err(HttpResponse::builder()
                    .status(StatusCode::FORBIDDEN)
                    .body(Some("Forbidden browser endpoint or origin".into()))
                    .expect("static response"));
            }
            Ok(response)
        };
        let mut socket = tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            accept_hdr_async_with_config(stream, callback, Some(websocket_config())),
        )
        .await??;
        let hello = tokio::time::timeout(HANDSHAKE_TIMEOUT, socket.next()).await?;
        let Some(Ok(Message::Text(text))) = hello else {
            return Err("Expected browser hello".into());
        };
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Hello {
            v: u32,
            #[serde(rename = "type")]
            kind: String,
            source_id: String,
            token: String,
            #[serde(default)]
            browser: Option<String>,
        }
        let hello: Hello = serde_json::from_str(&text)?;
        let error = if hello.v != PROTOCOL_VERSION
            || hello.kind != "hello"
            || !valid_source_id(&hello.source_id)
            || hello
                .browser
                .as_deref()
                .is_some_and(|browser| !matches!(browser, "chromium" | "firefox"))
        {
            Some(("invalid_protocol", "Expected valid hello message v1"))
        } else if !super::token::verify_token(&expected_token, &hello.token) {
            Some(("invalid_token", "Pairing token is missing or invalid"))
        } else {
            None
        };
        if let Some((code, message)) = error {
            let response = serde_json::json!({"v":1,"type":"error","code":code,"message":message});
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                socket.send(Message::text(response.to_string())),
            )
            .await;
            return Ok(());
        }
        let browser = match hello.browser.as_deref() {
            Some("chromium") => "Chromium",
            Some("firefox") => "Firefox",
            _ => "Browser",
        };
        let source_id = hello.source_id;
        let session_id = Uuid::new_v4();
        let (stop, stopped) = watch::channel(false);
        let session = Session {
            id: session_id,
            stop,
            browser: None,
        };
        if let Some(previous) = sessions.lock().unwrap().insert(source_id.clone(), session) {
            previous.stop.send_replace(true);
        }
        let result = async {
            let mut ready = serde_json::json!({"v":1,"type":"ready"});
            if embeddings.is_some() {
                ready["embeddings"] = serde_json::Value::Bool(true);
            }
            tokio::time::timeout(
                Duration::from_secs(2),
                socket.send(Message::text(ready.to_string())),
            )
            .await??;
            if let Some(session) = sessions
                .lock()
                .unwrap()
                .get_mut(&source_id)
                .filter(|session| session.id == session_id)
            {
                session.browser = Some(browser);
            }
            BrowserSessionAdapter::new(source_id.clone(), socket)
                .with_embeddings(embeddings)
                .run(output, stopped)
                .await
        }
        .await;
        let mut active = sessions.lock().unwrap();
        // A replaced connection must not remove its successor's cancellation handle.
        if active
            .get(&source_id)
            .is_some_and(|session| session.id == session_id)
        {
            active.remove(&source_id);
        }
        result
    }
}

fn origin_allowed(origin: &str, allowed: &[String]) -> bool {
    let Ok(url) = url::Url::parse(origin) else {
        return false;
    };
    if !matches!(url.scheme(), "chrome-extension" | "moz-extension")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || !matches!(url.path(), "" | "/")
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    allowed.is_empty() || allowed.iter().any(|entry| entry == origin)
}

#[async_trait]
impl DesktopAdapter for BrowserAdapterManager {
    fn id(&self) -> &'static str {
        "browser.manager"
    }
    fn observation_type(&self) -> ObservationType {
        ObservationType::BrowserActivity
    }
    async fn probe(&self) -> AdapterStatus {
        if self.bind_addr.ip().is_loopback() {
            AdapterStatus::Available
        } else {
            AdapterStatus::Unavailable {
                reason: "Browser adapter must bind strictly to a loopback interface".into(),
            }
        }
    }
    async fn run(
        &mut self,
        output: mpsc::Sender<AdapterOutput>,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<(), ClientError> {
        if *shutdown.borrow() {
            return Ok(());
        }
        if !self.bind_addr.ip().is_loopback() {
            return Err("Browser adapter must bind to loopback".into());
        }
        let pairing = match &self.pairing {
            Some(pairing) => Arc::clone(pairing),
            None => Arc::new(PairingTokenStore::load()?),
        };
        let mut token = pairing.subscribe();
        let listener = TcpListener::bind(self.bind_addr).await?;
        let allowed = Arc::new(self.allowed_origins.clone());
        let sessions = Arc::clone(&self.sessions);
        let mut tasks = JoinSet::new();
        let result = loop {
            tokio::select! {
                biased;
                _ = async { let _ = shutdown.wait_for(|stopping| *stopping).await; } => break Ok(()),
                _ = output.closed() => break Ok(()),
                changed = token.changed() => {
                    if changed.is_err() { break Ok(()); }
                    token.borrow_and_update();
                    // Rotation also revokes already authenticated connections and in-flight hellos.
                    tasks.abort_all();
                    while tasks.join_next().await.is_some() {}
                    sessions.lock().unwrap().clear();
                }
                _ = tasks.join_next(), if !tasks.is_empty() => {},
                accepted = listener.accept() => {
                    let (stream, _) = match accepted { Ok(accepted) => accepted, Err(error) => break Err(error.into()) };
                    if tasks.len() >= MAX_CONNECTIONS { continue; }
                    let allowed = Arc::clone(&allowed);
                    let expected_token = token.borrow().clone();
                    let sessions = Arc::clone(&sessions);
                    let output = output.clone();
                    let embeddings = self.embeddings.clone();
                    tasks.spawn(async move {
                        // Peer payloads, including credentials and titles, are never logged.
                        let _ = Self::handle_connection(stream, allowed, expected_token, sessions, embeddings, output).await;
                    });
                }
            }
        };
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        sessions.lock().unwrap().clear();
        result
    }
}

#[cfg(test)]
mod tests;
