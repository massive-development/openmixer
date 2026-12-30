/// Why a Discord or connector operation failed. No variant ever carries a token.
#[derive(Debug, thiserror::Error)]
pub enum DiscordError {
    #[error("invalid Discord setting: {0}")]
    InvalidConfig(&'static str),
    #[error("Discord rejected the bot token")]
    Unauthorized,
    #[error("HTTP {status}: {message}")]
    Http { status: u16, message: String },
    #[error("network error: {0}")]
    Network(String),
    #[error("unexpected data: {0}")]
    Protocol(String),
    #[error("connection closed (code {code:?}): {reason}")]
    Closed { code: Option<u16>, reason: String },
    /// A close that says reconnecting will not help.
    #[error("Discord ended the connection (code {code}): {reason}")]
    Rejected { code: u16, reason: &'static str },
    /// Discord will not resume the gateway session; a new login is needed.
    #[error("Discord ended the session")]
    SessionEnded,
    #[error("timed out waiting for {0}")]
    Timeout(&'static str),
    #[error("Discord refused the bot: the voice channel requires end-to-end encryption (DAVE) and it was not accepted")]
    E2eeRequired,
    #[error("the voice server offers no supported encryption mode")]
    CryptoModeUnavailable,
    /// The caller asked to stop; not a failure.
    #[error("stopped")]
    Stopped,
}

impl DiscordError {
    /// True when trying again cannot succeed without the user changing something.
    pub fn is_fatal(&self) -> bool {
        match self {
            Self::InvalidConfig(_)
            | Self::Unauthorized
            | Self::Rejected { .. }
            | Self::E2eeRequired
            | Self::CryptoModeUnavailable
            | Self::Stopped => true,
            // 429 is a rate limit: waiting fixes it.
            Self::Http { status, .. } => (400..500).contains(status) && *status != 429,
            _ => false,
        }
    }
}
