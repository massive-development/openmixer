/// Why the decoder can or cannot read the record.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SignalState {
    /// A channel is silent (needle up, stopped record, broken cable).
    #[default]
    NoSignal,
    /// The record turns too slowly to read.
    Stopped,
    /// There is audio, but it is not readable timecode.
    Unreadable,
    /// Speed is readable; the absolute position is not confirmed yet.
    Acquiring,
    /// Speed and position are valid.
    Locked,
}

/// What the decoder knows at the end of the last processed block.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DvsReading {
    /// Signed speed factor; `0.0` when unreadable or stopped.
    pub speed: f64,
    /// Needle position, held while unreadable.
    pub position_seconds: f64,
    /// Vinyl length minus position.
    pub remaining_seconds: f64,
    /// Speed and position are both valid.
    pub locked: bool,
    pub state: SignalState,
    /// The pilot arrives on the right channel.
    pub swapped: bool,
    /// RMS of the left input, linear.
    pub left_rms: f32,
    /// RMS of the right input, linear.
    pub right_rms: f32,
    /// Share of the pilot channel explained by the pilot tone, 0..=1.
    pub purity: f32,
}

impl DvsReading {
    /// The record is moving and readable.
    pub fn is_playing(&self) -> bool {
        self.locked && self.speed != 0.0
    }

    /// The record is moving and its speed is readable, whether or not the position is confirmed.
    pub fn has_speed(&self) -> bool {
        (self.locked || self.state == SignalState::Acquiring) && self.speed != 0.0
    }
}
