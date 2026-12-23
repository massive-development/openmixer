/// Why a broadcast could not start or stopped. No variant ever carries credentials.
#[derive(Debug, thiserror::Error)]
pub enum BroadcastError {
    #[error("already broadcasting")]
    AlreadyActive,
    #[error("the audio device has not been started yet")]
    NotPrepared,
    #[error("invalid broadcast setting: {0}")]
    InvalidConfig(&'static str),
    #[error("cannot connect to the server: {0}")]
    Connect(std::io::Error),
    #[error("the server rejected the stream: {0}")]
    Rejected(String),
    #[error("TLS: {0}")]
    Tls(String),
    #[error("audio encoding: {0}")]
    Encode(String),
    #[error("broadcast i/o: {0}")]
    Io(#[from] std::io::Error),
}
