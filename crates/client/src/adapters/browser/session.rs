use async_trait::async_trait;
use timetracker_model::{AdapterStatus, ObservationType};
use tokio::sync::{mpsc, watch};

use crate::{
    ClientError,
    adapters::{AdapterOutput, DesktopAdapter},
};

/// Browser event adapter for one authenticated WebSocket connection.
///
/// `Connection` represents the owned WebSocket transport chosen by the future
/// implementation. The manager completes the hello/ready handshake before
/// handing the connection to this adapter.
pub struct BrowserSessionAdapter<Connection> {
    /// The profile/session identity validated by the parent adapter.
    pub source_id: String,
    /// The established, authenticated WebSocket connection.
    pub connection: Connection,
}

impl<Connection> BrowserSessionAdapter<Connection> {
    pub fn new(_source_id: String, _connection: Connection) -> Self {
        todo!("Associate an authenticated browser source with its WebSocket connection.")
    }
}

#[async_trait]
impl<Connection: Send + Sync> DesktopAdapter for BrowserSessionAdapter<Connection> {
    fn id(&self) -> &'static str {
        todo!("Return the browser session adapter's stable ID.")
    }

    fn observation_type(&self) -> ObservationType {
        todo!("Return ObservationType::BrowserActivity.")
    }

    async fn probe(&self) -> AdapterStatus {
        todo!("Report readiness of the established browser connection.")
    }

    async fn run(
        &mut self,
        _output: mpsc::Sender<AdapterOutput>,
        _shutdown: watch::Receiver<bool>,
    ) -> Result<(), ClientError> {
        // TODO: Validate browser JSON, map it to observations, and process connection heartbeats.
        // TODO: Drop events on a full output channel and honor disconnect/shutdown.
        todo!(
            "Forward browser observations without event acknowledgments, replay, or deduplication."
        )
    }
}
