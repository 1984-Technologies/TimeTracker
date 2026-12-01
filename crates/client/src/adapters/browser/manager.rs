use std::net::SocketAddr;

use async_trait::async_trait;
use timetracker_model::{AdapterStatus, ObservationType};
use tokio::sync::{mpsc, watch};

use crate::{
    ClientError,
    adapters::{AdapterOutput, DesktopAdapter},
};

/// Parent adapter that owns one loopback WebSocket listener and its session tasks.
///
/// Each authenticated connection is handed to a `BrowserSessionAdapter` on the
/// same listening port. Browser events are delivered on a best-effort basis.
pub struct BrowserAdapterManager {
    /// Loopback listening address; the protocol's default is `127.0.0.1:50052`.
    pub bind_addr: SocketAddr,
    /// Extension origins permitted to complete the WebSocket handshake.
    pub allowed_origins: Vec<String>,
}

impl BrowserAdapterManager {
    pub fn new(_bind_addr: SocketAddr, _allowed_origins: Vec<String>) -> Self {
        todo!("Configure the parent browser adapter and its connection lifecycle state.")
    }
}

#[async_trait]
impl DesktopAdapter for BrowserAdapterManager {
    fn id(&self) -> &'static str {
        todo!("Return the parent browser adapter's stable ID.")
    }

    fn observation_type(&self) -> ObservationType {
        todo!("Return ObservationType::BrowserActivity.")
    }

    async fn probe(&self) -> AdapterStatus {
        todo!(
            "Check listener configuration and availability without requiring a connected browser."
        )
    }

    async fn run(
        &mut self,
        _output: mpsc::Sender<AdapterOutput>,
        _shutdown: watch::Receiver<bool>,
    ) -> Result<(), ClientError> {
        // TODO: Load the local pairing token, serve /browser-events, and authenticate hello messages.
        // TODO: Own per-connection tasks, isolate failures, and stop/join them on shutdown.
        todo!("Accept browser connections and supervise their best-effort event adapters.")
    }
}
