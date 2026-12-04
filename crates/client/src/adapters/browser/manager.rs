use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use timetracker_model::{AdapterStatus, ObservationType};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, mpsc, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::{
    WebSocketStream, accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{ErrorResponse, Request, Response},
        http::{Response as HttpResponse, StatusCode},
    },
};
use tracing::{error, info, warn};

use super::protocol::*;
use super::token::{get_or_create_token, verify_token};
use crate::{
    ClientError,
    adapters::{AdapterOutput, DesktopAdapter},
};

pub struct BrowserAdapterManager {
    pub bind_addr: SocketAddr,
    pub allowed_origins: Vec<String>,
    active_sessions: Arc<Mutex<HashMap<String, JoinHandle<()>>>>,
}

impl BrowserAdapterManager {
    pub fn new(bind_addr: SocketAddr, allowed_origins: Vec<String>) -> Self {
        Self {
            bind_addr,
            allowed_origins,
            active_sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    async fn handle_connection(
        stream: TcpStream,
        allowed_origins: Vec<String>,
        expected_token: String,
        sessions: Arc<Mutex<HashMap<String, JoinHandle<()>>>>,
        _output: mpsc::Sender<AdapterOutput>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        #[allow(clippy::result_large_err)]
        let callback = |req: &Request, response: Response| -> Result<Response, ErrorResponse> {
            if !allowed_origins.is_empty() {
                let is_allowed = req
                    .headers()
                    .get("Origin")
                    .and_then(|h| h.to_str().ok())
                    .is_some_and(|origin_str| allowed_origins.iter().any(|o| o == origin_str));

                if !is_allowed {
                    let err_res = HttpResponse::builder()
                        .status(StatusCode::FORBIDDEN)
                        .body(Some("Forbidden origin".to_string()))
                        .map_err(|_| {
                            HttpResponse::builder()
                                .status(StatusCode::INTERNAL_SERVER_ERROR)
                                .body(None)
                                .unwrap()
                        })?;
                    return Err(err_res);
                }
            }
            Ok(response)
        };

        let mut ws_stream: WebSocketStream<TcpStream> = accept_hdr_async(stream, callback).await?;

        let hello_msg = tokio::time::timeout(Duration::from_secs(5), ws_stream.next()).await;
        let raw_text = match hello_msg {
            Ok(Some(Ok(Message::Text(text)))) => text,
            _ => {
                let err = OutgoingMessage::Error {
                    v: PROTOCOL_VERSION,
                    code: "handshake_timeout".into(),
                    message: "Handshake timed out or invalid payload format".into(),
                };
                let _ = ws_stream
                    .send(Message::Text(serde_json::to_string(&err)?.into()))
                    .await;
                return Err("Handshake failed".into());
            }
        };

        if raw_text.len() > MAX_MESSAGE_SIZE {
            return Err("Payload size exceeds 64 KiB limit".into());
        }

        let parsed: IncomingMessage = serde_json::from_str(&raw_text)?;
        let (source_id, client_token) = match parsed {
            IncomingMessage::Hello {
                v,
                source_id,
                token,
                ..
            } if v == PROTOCOL_VERSION => (source_id, token),
            _ => {
                let err = OutgoingMessage::Error {
                    v: PROTOCOL_VERSION,
                    code: "invalid_protocol".into(),
                    message: "Expected hello message v1".into(),
                };
                let _ = ws_stream
                    .send(Message::Text(serde_json::to_string(&err)?.into()))
                    .await;
                return Err("Protocol version mismatch".into());
            }
        };

        if !verify_token(&expected_token, &client_token) {
            let err = OutgoingMessage::Error {
                v: PROTOCOL_VERSION,
                code: "invalid_token".into(),
                message: "Pairing token is missing or invalid.".into(),
            };
            let _ = ws_stream
                .send(Message::Text(serde_json::to_string(&err)?.into()))
                .await;
            ws_stream.close(None).await?;
            return Err("Invalid token".into());
        }

        let ready = OutgoingMessage::Ready {
            v: PROTOCOL_VERSION,
        };
        ws_stream
            .send(Message::Text(serde_json::to_string(&ready)?.into()))
            .await?;

        let session_source_id = source_id.clone();
        let session_sessions = Arc::clone(&sessions);

        let session_task = tokio::spawn(async move {
            while let Some(msg) = ws_stream.next().await {
                if let Ok(Message::Text(text)) = msg {
                    if text.len() > MAX_MESSAGE_SIZE {
                        continue;
                    }
                    match serde_json::from_str::<IncomingMessage>(&text) {
                        Ok(IncomingMessage::Event(_envelope)) => {}
                        Ok(IncomingMessage::Ping { id, .. }) => {
                            let pong = OutgoingMessage::Pong {
                                v: PROTOCOL_VERSION,
                                id,
                            };
                            let _ = ws_stream
                                .send(Message::Text(serde_json::to_string(&pong).unwrap().into()))
                                .await;
                        }
                        _ => {}
                    }
                }
            }
            session_sessions.lock().await.remove(&session_source_id);
        });

        {
            let mut lock = sessions.lock().await;
            if let Some(old_task) = lock.insert(source_id.clone(), session_task) {
                info!("Replacing existing session for source_id: {source_id}");
                old_task.abort();
            }
        }

        Ok(())
    }
}

#[async_trait]
impl DesktopAdapter for BrowserAdapterManager {
    fn id(&self) -> &'static str {
        "browser_adapter_manager"
    }

    fn observation_type(&self) -> ObservationType {
        ObservationType::BrowserActivity
    }

    async fn probe(&self) -> AdapterStatus {
        if !self.bind_addr.ip().is_loopback() {
            return AdapterStatus::Unavailable {
                reason: "Browser adapter must bind strictly to a loopback interface.".into(),
            };
        }
        AdapterStatus::Available
    }

    async fn run(
        &mut self,
        output: mpsc::Sender<AdapterOutput>,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<(), ClientError> {
        let listener = TcpListener::bind(&self.bind_addr)
            .await
            .map_err(|e| format!("Failed to bind WebSocket listener: {e}"))?;

        info!("BrowserAdapterManager listening on ws://{}", self.bind_addr);

        let pairing_token =
            get_or_create_token().map_err(|e| format!("Failed to retrieve pairing token: {e}"))?;

        loop {
            tokio::select! {
                res = listener.accept() => {
                    match res {
                        Ok((stream, addr)) => {
                            let allowed = self.allowed_origins.clone();
                            let token = pairing_token.clone();
                            let sessions = Arc::clone(&self.active_sessions);
                            let output_tx = output.clone();

                            tokio::spawn(async move {
                                if let Err(e) = Self::handle_connection(stream, allowed, token, sessions, output_tx).await {
                                    warn!("Browser session connection error ({addr}): {e}");
                                }
                            });
                        }
                        Err(e) => {
                            error!("Error accepting incoming WebSocket connection: {e}");
                        }
                    }
                }
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        info!("Shutting down BrowserAdapterManager listener and aborting active sessions...");
                        let mut sessions = self.active_sessions.lock().await;
                        for (_, handle) in sessions.drain() {
                            handle.abort();
                        }
                        break;
                    }
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    #[tokio::test]
    async fn probe_returns_available_for_loopback() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 50052);
        let manager = BrowserAdapterManager::new(addr, vec![]);
        assert!(matches!(manager.probe().await, AdapterStatus::Available));
    }

    #[tokio::test]
    async fn probe_returns_unavailable_for_non_loopback() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)), 50052);
        let manager = BrowserAdapterManager::new(addr, vec![]);
        assert!(matches!(
            manager.probe().await,
            AdapterStatus::Unavailable { .. }
        ));
    }
}
