pub mod manager;
pub mod protocol;
pub mod session;
pub mod token;

pub use manager::BrowserAdapterManager;
pub use session::{websocket_config, BrowserSessionAdapter, MAX_MESSAGE_SIZE};