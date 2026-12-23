/// Errors from configuring or feeding the DVS components.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum DvsError {
    #[error("unsupported sample rate: {0} Hz (44100 to 96000)")]
    SampleRate(f64),
    #[error("invalid vinyl length: {0} s")]
    VinylLength(f64),
    #[error("unknown DVS mode: {0}")]
    Mode(String),
    #[error("not enough audio to analyse: need at least {needed} frames")]
    TooShort { needed: usize },
}
