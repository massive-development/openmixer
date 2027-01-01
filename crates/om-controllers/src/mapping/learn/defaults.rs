//! Learn ranges and behaviours for the controls whose id text alone does not give them. The
//! numbers are the ones the engine clamps to.

use super::{LearnRequest, LearnType};
use om_core::param_id::{
    AutomixParam, BroadcastParam, ChannelParam, ConnectorParam, ControllerParam, DeckParam,
    DiscordParam, DvsParam, FxParam, LaserParam, LibraryParam, MixerParam, RecordParam, StemParam,
    SyncParam, VideoParam, MAX_DECKS,
};
use om_core::{AutomixStyle, ParamId};
use om_engine::fx::{builtin_params, MAX_BPM, MIN_BPM};

/// Overrides the suffix-based defaults in `r` for `id`.
pub(super) fn apply(r: &mut LearnRequest, id: &ParamId) {
    match id {
        ParamId::Deck {
            p: DeckParam::Seek, ..
        } => set_range(r, 0.0, 1.0, 0.0),
        ParamId::Mixer(p) => mixer(r, p),
        // Signed ticks from an encoder: one per detent, offset-64 unless the page says otherwise.
        ParamId::Deck {
            p: DeckParam::Jog, ..
        }
        | ParamId::Library(LibraryParam::Browse) => delta(r),
        ParamId::Stem {
            p: StemParam::Volume,
            ..
        } => set_range(r, 0.0, f64::from(om_engine::MAX_STEM_GAIN), 1.0),
        ParamId::Stem {
            p: StemParam::Mute, ..
        } => r.learn_type = LearnType::Toggle,
        ParamId::Fx { unit, p, .. } => fx(r, *unit, p),
        ParamId::Sync(SyncParam::Leader) => set_range(r, -1.0, f64::from(MAX_DECKS - 1), -1.0),
        ParamId::Automix(p) => match p {
            AutomixParam::Enable => r.learn_type = LearnType::Toggle,
            AutomixParam::Style => set_range(r, 0.0, last_style(), 0.0),
            AutomixParam::Start | AutomixParam::Cancel | AutomixParam::Skip => button(r),
        },
        ParamId::Record(RecordParam::Start | RecordParam::Stop | RecordParam::Toggle)
        | ParamId::Broadcast(
            BroadcastParam::Start | BroadcastParam::Stop | BroadcastParam::Toggle,
        )
        | ParamId::Video(VideoParam::Reload)
        | ParamId::Laser(LaserParam::Disarm)
        | ParamId::Library(
            LibraryParam::BrowseUp | LibraryParam::BrowseDown | LibraryParam::Load(_),
        )
        | ParamId::Controller(ControllerParam::Shift) => button(r),
        // Absolute, relative, internal, thru.
        ParamId::Dvs(DvsParam::Mode) => set_range(r, 0.0, 3.0, 0.0),
        ParamId::Dvs(DvsParam::Enable)
        | ParamId::Video(VideoParam::Enable)
        | ParamId::Connector(ConnectorParam::Enable)
        | ParamId::Discord(DiscordParam::Enable) => r.learn_type = LearnType::Toggle,
        _ => {}
    }
}

fn mixer(r: &mut LearnRequest, p: &MixerParam) {
    match p {
        // Thru, left, right.
        MixerParam::Channel {
            p: ChannelParam::Xfader,
            ..
        } => set_range(r, 0.0, 2.0, 0.0),
        MixerParam::CrossfaderCurve => r.learn_type = LearnType::Toggle,
        MixerParam::CueMix => set_range(r, 0.0, 1.0, 0.0),
        _ => {}
    }
}

fn fx(r: &mut LearnRequest, unit: Option<u16>, p: &FxParam) {
    match p {
        FxParam::Enable => r.learn_type = LearnType::Toggle,
        FxParam::Bpm => set_range(r, MIN_BPM, MAX_BPM, 120.0),
        FxParam::Mix => set_range(r, 0.0, 1.0, 1.0),
        FxParam::Effect(name) => {
            let units = builtin_params();
            let spec = unit
                .and_then(|u| units.get(usize::from(u)))
                .and_then(|(_, specs)| specs.iter().find(|s| s.name == name));
            if let Some(s) = spec {
                set_range(r, s.min.into(), s.max.into(), s.default.into());
            }
        }
    }
}

fn last_style() -> f64 {
    let mut n = 0;
    while AutomixStyle::from_value(f64::from(n + 1)) != AutomixStyle::from_value(0.0) {
        n += 1;
    }
    f64::from(n)
}

fn set_range(r: &mut LearnRequest, min: f64, max: f64, initial: f64) {
    (r.min, r.max, r.initial) = (min, max, initial);
}

fn delta(r: &mut LearnRequest) {
    set_range(r, -127.0, 127.0, 0.0);
    r.step = 1.0;
    r.learn_type = LearnType::Relative;
}

fn button(r: &mut LearnRequest) {
    r.learn_type = LearnType::Button;
}
