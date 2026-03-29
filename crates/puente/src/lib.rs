pub mod anvil;
pub mod config;
pub mod delivery;
pub mod deploy;
pub mod env;
pub mod error;
pub mod oft_codec;
pub mod process;
pub mod relay;
pub mod surfpool;
pub mod types;
pub mod watcher;
pub mod wormhole;
pub mod wormhole_delivery;
pub mod wormhole_watcher;
pub mod ws_api;

pub use config::PuenteConfig;
pub use env::PuenteEnv;
pub use error::{PuenteError, Result};
pub use types::*;

/// Initialize tracing with a default subscriber.
/// Uses RUST_LOG env var for filtering (default: info).
pub fn init_tracing() {
    use tracing_subscriber::{EnvFilter, fmt};

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    fmt().with_env_filter(filter).with_target(true).init();
}
