//! What MIDI learn offers: every control the router takes, in the groups the picker shows.
//!
//! Left out on purpose: `sync.<d>.sync` (the same switch as `deck.<d>.sync`) and the per-unit FX
//! tempo (the rack tempo sets every unit).

use crate::widgets::loops::SIZES;
use om_core::param_id::{
    AutomixParam, BroadcastParam, ChannelParam, ConnectorParam, ControllerParam, DeckParam,
    DiscordParam, DvsParam, EqBand, FxParam, FxRack, LaserParam, LibraryParam, LightingParam,
    MixerParam, RecordParam, SamplerParam, StemParam, SyncParam, VideoParam, HOTCUES_PER_DECK,
    SAMPLER_PADS, STEMS_PER_DECK,
};
use om_core::ParamId;
use om_engine::fx::builtin_params;
use std::str::FromStr;

/// The router ids MIDI learn can bind, grouped so each group's ids are together.
pub fn learnable_targets(decks: usize) -> Vec<String> {
    let mut ids = Vec::new();
    let decks = decks as u8;
    for deck in 0..decks {
        deck_ids(&mut ids, deck);
    }
    for ch in 0..decks {
        channel_ids(&mut ids, ch);
    }
    ids.extend(master_ids());
    if decks > 0 {
        let racks = (0..decks).map(FxRack::Channel);
        for rack in racks.chain([FxRack::Master]) {
            fx_ids(&mut ids, rack);
        }
    }
    ids.extend(sync_ids());
    ids.extend(sampler_ids());
    ids.extend(service_ids());
    ids.extend(browse_ids(decks));
    ids.push(ParamId::Controller(ControllerParam::Shift));
    ids.iter().map(ParamId::to_string).collect()
}

/// The heading the picker files `id` under.
pub fn learn_group(id: &str) -> String {
    let Ok(parsed) = ParamId::from_str(id) else {
        return "Other".to_owned();
    };
    match parsed {
        ParamId::Deck { deck, p } => {
            let part = match p {
                DeckParam::Hotcue { .. } => " hot cues",
                DeckParam::LoopQuantized(_) | DeckParam::LoopExit | DeckParam::LoopReloop => {
                    " loops"
                }
                _ => "",
            };
            format!("Deck {}{part}", deck + 1)
        }
        ParamId::Stem { deck, .. } => format!("Deck {} stems", deck + 1),
        ParamId::Mixer(MixerParam::Channel { ch, .. }) => format!("Channel {}", ch + 1),
        ParamId::Mixer(_) => "Mixer".to_owned(),
        ParamId::Fx {
            rack: FxRack::Channel(ch),
            ..
        } => format!("Channel {} effects", ch + 1),
        ParamId::Fx { .. } => "Master effects".to_owned(),
        ParamId::Sync(_) => "Sync".to_owned(),
        ParamId::Sampler { .. } => "Sampler".to_owned(),
        ParamId::Automix(_) => "Automix".to_owned(),
        ParamId::Record(_) | ParamId::Broadcast(_) => "Recording and broadcast".to_owned(),
        ParamId::Dvs(_) | ParamId::Video(_) => "Turntables and video".to_owned(),
        ParamId::Connector(_) | ParamId::Discord(_) => "Connections".to_owned(),
        ParamId::Lighting(_) | ParamId::Laser(_) => "Lighting".to_owned(),
        ParamId::Library(_) => "Library".to_owned(),
        ParamId::Controller(_) => "Controller".to_owned(),
        ParamId::Ext { .. } => "Other".to_owned(),
    }
}

fn browse_ids(decks: u8) -> impl Iterator<Item = ParamId> {
    let moves = [
        LibraryParam::Browse,
        LibraryParam::BrowseUp,
        LibraryParam::BrowseDown,
    ];
    moves
        .into_iter()
        .chain((0..decks).map(LibraryParam::Load))
        .map(ParamId::Library)
}

fn deck_ids(ids: &mut Vec<ParamId>, deck: u8) {
    let mut push = |p| ids.push(ParamId::Deck { deck, p });
    for p in [
        DeckParam::Play,
        DeckParam::Cue,
        DeckParam::Seek,
        DeckParam::Jog,
        DeckParam::Rate,
        DeckParam::Keylock,
        DeckParam::Reverse,
        DeckParam::NudgeBack,
        DeckParam::NudgeForward,
        DeckParam::Slip,
        DeckParam::Quantize,
        DeckParam::Sync,
        DeckParam::SyncMaster,
    ] {
        push(p);
    }
    for clear in [false, true] {
        for index in 0..HOTCUES_PER_DECK {
            push(DeckParam::Hotcue { index, clear });
        }
    }
    for beats in SIZES {
        push(DeckParam::LoopQuantized(beats));
    }
    push(DeckParam::LoopExit);
    push(DeckParam::LoopReloop);
    for stem in 0..STEMS_PER_DECK {
        for p in [StemParam::Volume, StemParam::Mute, StemParam::Filter] {
            ids.push(ParamId::Stem { deck, stem, p });
        }
    }
}

fn channel_ids(ids: &mut Vec<ParamId>, ch: u8) {
    for p in [
        ChannelParam::Trim,
        ChannelParam::Eq(EqBand::High),
        ChannelParam::Eq(EqBand::Mid),
        ChannelParam::Eq(EqBand::Low),
        ChannelParam::Filter,
        ChannelParam::Fader,
        ChannelParam::Pfl,
        ChannelParam::Xfader,
    ] {
        ids.push(ParamId::Mixer(MixerParam::Channel { ch, p }));
    }
}

fn master_ids() -> impl Iterator<Item = ParamId> {
    [
        MixerParam::Crossfader,
        MixerParam::CrossfaderCurve,
        MixerParam::Master,
        MixerParam::CueLevel,
        MixerParam::CueMix,
    ]
    .into_iter()
    .map(ParamId::Mixer)
}

fn fx_ids(ids: &mut Vec<ParamId>, rack: FxRack) {
    let mut push = |unit, p| ids.push(ParamId::Fx { rack, unit, p });
    push(None, FxParam::Bpm);
    for (unit, (_, specs)) in (0u16..).zip(builtin_params()) {
        push(Some(unit), FxParam::Enable);
        push(Some(unit), FxParam::Mix);
        for spec in specs {
            push(Some(unit), FxParam::Effect(spec.name.to_owned()));
        }
    }
}

fn sync_ids() -> impl Iterator<Item = ParamId> {
    [
        SyncParam::Leader,
        SyncParam::Mode,
        SyncParam::KeepOnPause,
        SyncParam::KeepOnJump,
        SyncParam::KeepOnLoad,
    ]
    .into_iter()
    .map(ParamId::Sync)
}

fn sampler_ids() -> impl Iterator<Item = ParamId> {
    (0..SAMPLER_PADS).flat_map(|pad| {
        [
            SamplerParam::Trigger,
            SamplerParam::Gate,
            SamplerParam::Volume,
            SamplerParam::Pitch,
            SamplerParam::Mode,
        ]
        .map(|p| ParamId::Sampler { pad, p })
    })
}

fn service_ids() -> Vec<ParamId> {
    use AutomixParam as A;
    let automix = [A::Enable, A::Start, A::Cancel, A::Skip, A::Style].map(ParamId::Automix);
    let record = [RecordParam::Start, RecordParam::Stop, RecordParam::Toggle].map(ParamId::Record);
    let broadcast = [
        BroadcastParam::Start,
        BroadcastParam::Stop,
        BroadcastParam::Toggle,
    ]
    .map(ParamId::Broadcast);
    let mut ids = [automix.to_vec(), record.to_vec(), broadcast.to_vec()].concat();
    ids.extend([DvsParam::Enable, DvsParam::Mode].map(ParamId::Dvs));
    ids.extend([VideoParam::Enable, VideoParam::Reload].map(ParamId::Video));
    ids.push(ParamId::Connector(ConnectorParam::Enable));
    ids.push(ParamId::Discord(DiscordParam::Enable));
    ids.push(ParamId::Laser(LaserParam::Disarm));
    ids.extend(
        [
            LightingParam::Enable,
            LightingParam::Brightness,
            LightingParam::Pattern,
        ]
        .map(ParamId::Lighting),
    );
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binding::MixerBinding;
    use crate::meter::meter_params;
    use crate::theme::ThemeTokens;
    use crate::widgets::mixer::MixerPanel;
    use om_controllers::midi::LearnRequest;
    use om_core::ParameterRouter;
    use om_engine::DjEngine;
    use std::collections::HashSet;
    use std::sync::Arc;

    /// A learned knob puts the same value at 12 o'clock as the knob on screen.
    #[test]
    fn learned_detents_match_the_on_screen_knobs() {
        let engine = Arc::new(DjEngine::new(2).0);
        let binding = MixerBinding::typed(engine, Arc::new(ParameterRouter::new()));
        let panel = MixerPanel::new(binding, meter_params(&ThemeTokens::builtin_dark()));
        let strip = &panel.strips[0];
        let knobs = [
            ("mixer.ch0.trim", &strip.trim),
            ("mixer.ch0.filter", &strip.filter),
            ("mixer.ch0.eq.low", &strip.eq[0]),
            ("mixer.ch0.eq.mid", &strip.eq[1]),
            ("mixer.ch0.eq.high", &strip.eq[2]),
            ("mixer.master", &panel.master.fader),
            ("mixer.cue.level", &panel.cue.level),
        ];
        for (id, knob) in knobs {
            let learn = LearnRequest::for_target(id);
            assert_eq!(
                (learn.min, learn.max),
                (knob.range.min, knob.range.max),
                "{id}"
            );
            assert_eq!(Some(learn.initial), knob.detent, "{id}");
        }
    }

    #[test]
    fn every_learn_target_is_a_valid_router_id_listed_once() {
        let ids = learnable_targets(4);
        let unique: HashSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len());
        for id in &ids {
            let parsed: ParamId = id.parse().unwrap_or_else(|e| panic!("{id}: {e}"));
            assert_eq!(&parsed.to_string(), id);
            parsed.validate().unwrap_or_else(|e| panic!("{id}: {e}"));
            assert!(parsed.namespace().is_some(), "{id} is an engine id");
        }
    }

    /// One id from every family the issue lists, so a dropped family is noticed.
    #[test]
    fn learn_targets_cover_every_control_family() {
        let ids = learnable_targets(2);
        for id in [
            "deck.0.play",
            "deck.1.cue",
            "deck.0.seek",
            "deck.0.keylock",
            "deck.0.slip",
            "deck.0.quantize",
            "deck.0.hotcue7",
            "deck.1.hotcue0.clear",
            "deck.0.loop.quantized.0.25",
            "deck.0.loop.quantized.32",
            "deck.0.loop.exit",
            "deck.0.loop.reloop",
            "stem.1.3.volume",
            "stem.1.3.mute",
            "stem.1.3.filter",
            "mixer.ch0.eq.low",
            "mixer.ch1.filter",
            "mixer.ch1.pfl",
            "mixer.ch0.xfader",
            "mixer.crossfader.curve",
            "mixer.cue.level",
            "mixer.cue.mix",
            "fx.ch0.bpm",
            "fx.ch1.fx0.enable",
            "fx.ch0.fx0.feedback",
            "fx.master.fx7.time",
            "sync.leader",
            "sampler.pad7.pitch",
            "automix.start",
            "automix.style",
            "record.toggle",
            "broadcast.stop",
            "dvs.enable",
            "dvs.mode",
            "video.reload",
            "connector.enable",
            "discord.enable",
            "laser.disarm",
            "lighting.enable",
            "lighting.brightness",
            "lighting.pattern",
        ] {
            assert!(ids.contains(&id.to_owned()), "missing learn target {id}");
        }
    }

    #[test]
    fn a_deck_that_does_not_exist_is_not_offered() {
        let ids = learnable_targets(0);
        for root in ["deck.", "stem.", "mixer.ch", "fx."] {
            assert!(!ids.iter().any(|id| id.starts_with(root)), "{root}");
        }
        assert!(ids.contains(&"mixer.crossfader".to_owned()));
    }

    #[test]
    fn each_group_is_one_run_of_the_list() {
        let ids = learnable_targets(4);
        let mut seen: Vec<String> = Vec::new();
        for group in ids.iter().map(|id| learn_group(id)) {
            assert_ne!(group, "Other");
            if seen.last() != Some(&group) {
                assert!(!seen.contains(&group), "{group} is split");
                seen.push(group);
            }
        }
        assert!(seen.contains(&"Deck 1 hot cues".to_owned()));
    }
}
