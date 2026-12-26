//! SMPTE timecode for OpenMixer: frame arithmetic, MIDI timecode (MTC) and linear timecode (LTC).
//! Pure: no I/O, threads or clocks. Original code from the public MMA MTC and SMPTE 12M layouts.
//!
//! Timecode is a convenience for lighting and video desks. It is not a safety system.

mod follow;
mod frame;
mod lead;
mod ltc;
mod mtc;

pub use follow::Flywheel;
pub use frame::{FrameRate, Timecode};
pub use lead::{Candidate, LeadSelector};
pub use ltc::{ltc_bits, LtcDecoder, LtcGenerator, LTC_BITS};
pub use mtc::{full_frame, MtcDecoder, MtcMessage, MtcSender};
