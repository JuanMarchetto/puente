use std::time::Duration;

/// Structured errors with context.
/// Library uses thiserror; CLI wraps with anyhow.
#[derive(Debug, thiserror::Error)]
pub enum PuenteError {
    #[error("surfpool failed to start in {elapsed:?}: {stderr}")]
    SurfpoolStartup { stderr: String, elapsed: Duration },

    #[error("anvil failed to start in {elapsed:?}: {stderr}")]
    AnvilStartup { stderr: String, elapsed: Duration },

    #[error("port {port} in use (check for existing puente or surfpool/anvil processes)")]
    PortInUse { port: u16 },

    #[error("mock endpoint deploy failed: {message}")]
    MockDeploy { message: String },

    #[error("relay error on {chain}: {message}")]
    Relay { chain: String, message: String },

    #[error("CPI fidelity mismatch: {message}")]
    Fidelity { message: String },

    #[error("config error: {message}")]
    Config { message: String },

    #[error("process {name} (pid {pid}) failed to stop cleanly")]
    ProcessCleanup { name: String, pid: u32 },

    #[error("websocket connection failed after {attempts} attempts: {message}")]
    WsConnect { attempts: u32, message: String },

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("toml parse error: {0}")]
    Toml(#[from] toml::de::Error),

    #[error("RPC error: {message}")]
    RpcError { message: String },

    #[error("relay channel closed")]
    RelayShutdown,

    #[error("delivery failed: {message}")]
    DeliveryFailed { message: String },

    #[error("CCTP attestation failed: {message}")]
    CctpAttestation { message: String },

    #[error("CCTP message parse error: {message}")]
    CctpMessageParse { message: String },

    #[error("CCTP nonce {nonce} already used on domain {domain}")]
    CctpNonceReplay { domain: u32, nonce: u64 },
}

pub type Result<T> = std::result::Result<T, PuenteError>;
