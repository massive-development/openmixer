/// Why the connector could not start. No variant ever carries the token.
#[derive(Debug, thiserror::Error)]
pub enum ConnectorError {
    #[error("invalid connector setting: {0}")]
    InvalidConfig(&'static str),
    #[error("another connector server is already using this audio feed")]
    AlreadyActive,
    #[error("cannot listen: {0}")]
    Listen(std::io::Error),
    #[error("cannot start a connector thread: {0}")]
    Thread(std::io::Error),
    #[error("no system randomness: {0}")]
    Random(String),
}
