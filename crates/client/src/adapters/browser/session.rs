use std::{io, sync::Arc, time::Duration};

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use timetracker_model::{AdapterStatus, Observation, ObservationType};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{mpsc, watch},
    task::JoinSet,
    time::{Instant, MissedTickBehavior},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{Error as WebSocketError, Message, protocol::WebSocketConfig},
};
use uuid::Uuid;

use super::protocol::{self, Incoming};
use crate::{
    ClientError,
    adapters::{AdapterOutput, DesktopAdapter},
    embedding::{EnabledEmbeddings, TabEmbedder},
    embedding_runtime::ManagedEmbeddings,
};

/// Maximum complete UTF-8 message size, including reassembled fragments.
pub const MAX_MESSAGE_SIZE: usize = 64 * 1024;
const MAX_WRITE_BUFFER_SIZE: usize = 2 * MAX_MESSAGE_SIZE;
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// Use when upgrading the manager's socket, before reading hello or sending ready.
/// Tokio-tungstenite cannot change these limits on an established connection.
pub fn websocket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(4096)
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_WRITE_BUFFER_SIZE)
        .max_message_size(Some(MAX_MESSAGE_SIZE))
        .max_frame_size(Some(MAX_MESSAGE_SIZE))
}

/// Browser event adapter for one authenticated WebSocket connection.
///
/// The manager must validate origin, pairing token and source identity, complete
/// hello/ready, and then move this adapter into its owned Tokio session task.
/// Upgrade using [`websocket_config`] so message assembly is bounded before any
/// application data is received. On task completion the owner drops the socket;
/// this adapter never reconnects or retains events for later delivery.
pub struct BrowserSessionAdapter<Connection> {
    /// The profile/session identity validated by the parent adapter.
    pub source_id: String,
    /// The established, authenticated WebSocket connection.
    pub connection: Connection,
    embeddings: Option<Arc<ManagedEmbeddings>>,
}

impl<Connection> BrowserSessionAdapter<Connection> {
    pub fn new(source_id: String, connection: Connection) -> Self {
        Self {
            source_id,
            connection,
            embeddings: None,
        }
    }
    pub(crate) fn with_embeddings(mut self, embeddings: Option<Arc<ManagedEmbeddings>>) -> Self {
        self.embeddings = embeddings;
        self
    }
}

impl<S> BrowserSessionAdapter<WebSocketStream<S>>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + Sync,
{
    fn validate_handoff(&self) -> Result<(), &'static str> {
        if !protocol::valid_source_id(&self.source_id) {
            return Err("Invalid authenticated browser source identity.");
        }
        let config = self.connection.get_config();
        if !config
            .max_message_size
            .is_some_and(|size| size <= MAX_MESSAGE_SIZE)
            || !config
                .max_frame_size
                .is_some_and(|size| size <= MAX_MESSAGE_SIZE)
            || config.max_write_buffer_size > MAX_WRITE_BUFFER_SIZE
        {
            return Err("Browser socket must be upgraded with bounded websocket_config().");
        }
        Ok(())
    }

    async fn send(&mut self, message: Message) -> Result<(), ClientError> {
        tokio::time::timeout(WRITE_TIMEOUT, self.connection.send(message))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Browser socket write stalled."))?
            .map_err(|_| {
                io::Error::new(io::ErrorKind::BrokenPipe, "Browser socket write failed.")
            })?;
        Ok(())
    }

    async fn fail(&mut self, code: &str, reason: &'static str) -> ClientError {
        let error = serde_json::json!({"v": 1, "type": "error", "code": code, "message": reason});
        let _ = self.send(Message::text(error.to_string())).await;
        let _ = self.send(Message::Close(None)).await;
        io::Error::new(io::ErrorKind::InvalidData, reason).into()
    }

    async fn embedding_status(&mut self, status: &str) -> Result<(), ClientError> {
        let message = serde_json::json!({"v":1, "type":"embedding_status", "status":status});
        self.send(Message::text(message.to_string())).await
    }

    async fn collect(&mut self, output: &mpsc::Sender<AdapterOutput>) -> Result<(), ClientError> {
        let mut heartbeat =
            tokio::time::interval_at(Instant::now() + HEARTBEAT_INTERVAL, HEARTBEAT_INTERVAL);
        heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut pending_pong: Option<(String, Instant)> = None;
        let mut startup = JoinSet::new();
        let mut inferences = JoinSet::<(Observation, Option<Vec<i16>>, u64)>::new();
        let mut active: Option<EnabledEmbeddings> = None;
        let mut generation = 0_u64;

        loop {
            let deadline = pending_pong.as_ref().map(|(_, deadline)| *deadline);
            let received = tokio::select! {
                // Expiry takes priority even when a peer floods the socket.
                biased;
                _ = async {
                    match deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                } => return Err(self.fail("heartbeat_timeout", "Browser heartbeat timed out.").await),
                _ = heartbeat.tick(), if pending_pong.is_none() => {
                    let id = Uuid::new_v4().to_string();
                    let ping = serde_json::json!({"v": 1, "type": "ping", "id": id});
                    self.send(Message::text(ping.to_string())).await?;
                    pending_pong = Some((id, Instant::now() + HEARTBEAT_TIMEOUT));
                    continue;
                }
                Some(result) = startup.join_next(), if !startup.is_empty() => {
                    match result {
                        Ok(Ok(model)) => {
                            active = Some(EnabledEmbeddings::new(model));
                            self.embedding_status("ready").await?;
                        }
                        Ok(Err(error)) => {
                            tracing::warn!(%error, "Could not start local tab embeddings");
                            self.embedding_status("error").await?;
                        }
                        Err(error) if error.is_cancelled() => {}
                        Err(_) => self.embedding_status("error").await?,
                    }
                    continue;
                }
                Some(result) = inferences.join_next(), if !inferences.is_empty() => {
                    if let Ok((mut observation, vector, started)) = result {
                        if started == generation && let Some(vector) = vector {
                            TabEmbedder::attach(&mut observation, vector);
                        }
                        let _ = output.try_send(AdapterOutput::Observation(observation));
                    }
                    continue;
                }
                received = self.connection.next() => received,
            };

            let text = match received {
                Some(Ok(Message::Text(text))) if text.len() <= MAX_MESSAGE_SIZE => text,
                Some(Ok(Message::Close(_))) => {
                    // Flush the library's queued close reply without waiting for the peer.
                    let _ = tokio::time::timeout(WRITE_TIMEOUT, self.connection.flush()).await;
                    return Ok(());
                }
                None | Some(Err(WebSocketError::ConnectionClosed)) => return Ok(()),
                Some(Ok(Message::Ping(_))) => {
                    // RFC 6455 pongs are separate from application JSON heartbeats.
                    tokio::time::timeout(WRITE_TIMEOUT, self.connection.flush()).await??;
                    continue;
                }
                Some(Ok(Message::Pong(_))) => continue,
                Some(Err(WebSocketError::Capacity(_))) => {
                    return Err(self
                        .fail("message_too_large", "Browser message exceeds 64 KiB.")
                        .await);
                }
                Some(Err(_)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "Browser socket read failed.",
                    )
                    .into());
                }
                _ => {
                    return Err(self
                        .fail("invalid_message", "Expected a UTF-8 text browser message.")
                        .await);
                }
            };

            match protocol::decode(&text, &self.source_id) {
                Ok(Incoming::EmbeddingSettings(false)) => {
                    generation = generation.wrapping_add(1);
                    startup.abort_all();
                    startup.detach_all();
                    active = None;
                    self.embedding_status("disabled").await?;
                }
                Ok(Incoming::EmbeddingSettings(true)) => {
                    if active.is_some() {
                        self.embedding_status("ready").await?;
                    } else if startup.is_empty() {
                        if let Some(manager) = self.embeddings.clone() {
                            self.embedding_status("preparing").await?;
                            startup.spawn(async move { manager.start().await });
                        } else {
                            self.embedding_status("unsupported").await?;
                        }
                    }
                }
                Ok(Incoming::Observation(observation)) => {
                    if inferences.len() < 4
                        && let Some(model) = active.as_ref().map(|active| Arc::clone(&active.0))
                        && let Some(input) = TabEmbedder::input(&observation)
                    {
                        let started = generation;
                        inferences.spawn(async move {
                            let vector = model.embed(&input).await.ok();
                            (observation, vector, started)
                        });
                        continue;
                    }
                    // A full intake is an accepted loss. Never await capacity or create an outbox.
                    match output.try_send(AdapterOutput::Observation(observation)) {
                        Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                        Err(mpsc::error::TrySendError::Closed(_)) => return Ok(()),
                    }
                }
                Ok(Incoming::Ping(id)) => {
                    let pong = serde_json::json!({"v": 1, "type": "pong", "id": id});
                    self.send(Message::text(pong.to_string())).await?;
                }
                Ok(Incoming::Pong(id)) => {
                    if pending_pong
                        .as_ref()
                        .is_some_and(|(expected, _)| *expected == id)
                    {
                        pending_pong = None;
                        let _ = output.try_send(AdapterOutput::SensorHeartbeat(
                            ObservationType::BrowserActivity,
                        ));
                    }
                }
                Ok(Incoming::PeerError) => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "Browser peer reported a protocol error.",
                    )
                    .into());
                }
                Err(reason) => return Err(self.fail("invalid_message", reason).await),
            }
        }
    }
}

#[async_trait]
impl<S> DesktopAdapter for BrowserSessionAdapter<WebSocketStream<S>>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + Sync,
{
    fn id(&self) -> &'static str {
        "browser.session"
    }

    fn observation_type(&self) -> ObservationType {
        ObservationType::BrowserActivity
    }

    async fn probe(&self) -> AdapterStatus {
        match self.validate_handoff() {
            Ok(()) => AdapterStatus::Available,
            Err(reason) => AdapterStatus::Unavailable {
                reason: reason.into(),
            },
        }
    }

    async fn run(
        &mut self,
        output: mpsc::Sender<AdapterOutput>,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<(), ClientError> {
        // This outer select also cancels a blocked control write on shutdown.
        tokio::select! {
            biased;
            _ = shutdown.wait_for(|stopping| *stopping) => Ok(()),
            _ = output.closed() => Ok(()),
            result = async {
                self.validate_handoff().map_err(io::Error::other)?;
                self.collect(&output).await
            } => result,
        }
    }
}

#[cfg(test)]
mod tests;
