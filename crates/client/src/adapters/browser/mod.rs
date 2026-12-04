//! Interfaces for best-effort browser event collection over a local WebSocket.

mod manager;
mod protocol;
mod session;

pub use manager::BrowserAdapterManager;
pub use session::{BrowserSessionAdapter, MAX_MESSAGE_SIZE, websocket_config};
