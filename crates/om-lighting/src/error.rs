/// What can go wrong while setting up or talking to a light.
#[derive(Debug, thiserror::Error)]
pub enum LightingError {
    #[error("sample rate {0} Hz is outside 8000..=384000 Hz")]
    InvalidSampleRate(u32),
    #[error("invalid WLED host: {0}")]
    InvalidHost(String),
    #[error("could not reach WLED: {0}")]
    Request(String),
    #[error("WLED refused the request: {0}")]
    Rejected(String),
    #[error("unreadable reply from WLED: {0}")]
    Reply(String),
    #[error("could not search the network: {0}")]
    Discovery(String),
}
