//! Each slice control's range, default, kind and label, read from the same `om-ui` widget models
//! the GPUI window builds, so the web front end never types a range by hand. Built on a control
//! thread; the models only read the engine while they are made, and send nothing.

use crate::control::slice_params;
use crate::control_law::{sampled_law, snap_spec, tick_specs, SnapSpec, TickSpec, TravelLaw};
use om_core::param_id::{ChannelParam, DeckParam, DvsParam, EqBand, MixerParam, MAX_CHANNELS};
use om_core::{ParamId, XfaderAssign};
use om_dvs::DvsMode;
use om_ui::binding::MixerBinding;
use om_ui::control::{Knob, Ranged, Readout};
use om_ui::fader_law::FaderLaw;
use om_ui::meter::MeterParams;
use om_ui::widgets::channel::ChannelStrip;
use om_ui::widgets::crossfader::CrossfaderSection;
use om_ui::widgets::cue::CueSection;
use om_ui::widgets::loops::{SIZES, SIZE_NAMES};
use om_ui::widgets::master::MasterSection;
use om_ui::widgets::pitch::RANGES;
use om_ui::widgets::transport::TransportButton;

/// How a control is pressed or moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlKind {
    /// On or off: the front end sends the opposite of the state the snapshot reports.
    Toggle,
    /// A press: the front end sends 1.
    Trigger,
    /// Held: the front end sends 1 when pressed and 0 when released.
    Momentary,
    /// A value anywhere in `min..=max`.
    Continuous,
    /// One of `options`: the front end sends the value of the one pressed.
    Choice,
}

/// One value a [`ControlKind::Choice`] control takes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChoiceOption {
    pub value: f64,
    /// The word printed on it.
    pub label: &'static str,
    /// What it does, for a tooltip.
    pub hint: &'static str,
}

/// One front-end control: its key, canonical id and the shape of its value, in engine units.
#[derive(Debug, Clone, PartialEq)]
pub struct ControlSpec {
    pub key: String,
    pub id: String,
    pub min: f64,
    pub max: f64,
    /// What a double-click restores.
    pub default: f64,
    /// The value a knob's pointer sits at 12 o'clock for, when its model has one.
    pub detent: Option<f64>,
    pub kind: ControlKind,
    /// The word GPUI prints on the control; empty where it prints none.
    pub label: String,
    /// How travel maps to the value: the taper GPUI's fader uses, else linear.
    pub law: TravelLaw,
    /// The dB marks GPUI draws beside the control; empty where it draws none.
    pub ticks: Vec<TickSpec>,
    /// The detent pull GPUI applies while the control is dragged, if any.
    pub snap: Option<SnapSpec>,
    /// How GPUI prints the knob's value under its label; `None` for a control that is no knob.
    pub readout: Option<Readout>,
    /// What a choice offers, in the order it is drawn; empty for every other kind.
    pub options: Vec<ChoiceOption>,
}

/// The value shape of one control, before its key and id are attached.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Shape {
    min: f64,
    max: f64,
    default: f64,
    detent: Option<f64>,
    kind: ControlKind,
    label: String,
    law: TravelLaw,
    ticks: Vec<TickSpec>,
    snap: Option<SnapSpec>,
    readout: Option<Readout>,
    options: Vec<ChoiceOption>,
}

/// Every slice control for `decks` decks and the mixer's channels, with ranges from the models.
pub fn slice_controls(mixer: &MixerBinding, decks: u8) -> Vec<ControlSpec> {
    let channels = u8::try_from(mixer.num_channels()).unwrap_or(MAX_CHANNELS);
    let models = Models::new(mixer, channels);
    let params = slice_params(decks, channels).into_iter();
    params
        .filter_map(|(key, id)| {
            let shape = models.shape(&id)?;
            Some(spec(key, id.to_string(), shape))
        })
        .collect()
}

pub(crate) fn spec(key: String, id: String, s: Shape) -> ControlSpec {
    ControlSpec {
        key,
        id,
        min: s.min,
        max: s.max,
        default: s.default,
        detent: s.detent,
        kind: s.kind,
        label: s.label,
        law: s.law,
        ticks: s.ticks,
        snap: s.snap,
        readout: s.readout,
        options: s.options,
    }
}

/// The GPUI models the mixer ranges come from.
struct Models {
    strips: Vec<ChannelStrip>,
    master: MasterSection,
    crossfader: CrossfaderSection,
    cue: CueSection,
}

impl Models {
    fn new(mixer: &MixerBinding, channels: u8) -> Self {
        let meter = MeterParams::default();
        let strip = |ch| ChannelStrip::new(mixer.clone(), usize::from(ch), meter);
        Self {
            strips: (0..channels).map(strip).collect(),
            master: MasterSection::new(mixer.clone(), meter),
            crossfader: CrossfaderSection::new(mixer.clone()),
            cue: CueSection::new(mixer.clone()),
        }
    }

    fn shape(&self, id: &ParamId) -> Option<Shape> {
        match id {
            ParamId::Deck { p, .. } => deck_shape(p),
            ParamId::Mixer(MixerParam::Channel { ch, p }) => self
                .strips
                .get(usize::from(*ch))
                .map(|s| channel_shape(s, *ch, p)),
            ParamId::Mixer(MixerParam::Master) => {
                Some(tapered(knob(&self.master.fader), FaderLaw::Master))
            }
            ParamId::Mixer(MixerParam::Crossfader) => Some(ranged(&self.crossfader.slider, "")),
            ParamId::Mixer(MixerParam::CueMix) => Some(knob(&self.cue.mix)),
            ParamId::Mixer(MixerParam::CueLevel) => Some(snapping(&self.cue.level)),
            ParamId::Dvs(DvsParam::Mode) => Some(dvs_mode()),
            _ => None,
        }
    }
}

// GPUI's knob drag pulls trim, filter and EQ to their detents (`drag.rs`, `knob_of`), and tapers
// the channel and master faders (`drag.rs`, `fader_law`); every other control is plain.
fn channel_shape(strip: &ChannelStrip, ch: u8, p: &ChannelParam) -> Shape {
    match p {
        ChannelParam::Pfl => switch("Cue"),
        ChannelParam::Xfader => crossfader_side(ch),
        ChannelParam::Trim => snapping(&strip.trim),
        ChannelParam::Filter => snapping(&strip.filter),
        ChannelParam::Eq(band) => snapping(&strip.eq[band_index(*band)]),
        _ => tapered(ranged(&strip.fader, ""), FaderLaw::Channel),
    }
}

/// Which side of the crossfader brings channel `ch` in, drawn as the sides lie.
fn crossfader_side(ch: u8) -> Shape {
    let option = |assign: XfaderAssign, label, hint| ChoiceOption {
        value: f64::from(assign.index()),
        label,
        hint,
    };
    Shape {
        max: f64::from(XfaderAssign::Right.index()),
        default: f64::from(XfaderAssign::start(usize::from(ch)).index()),
        kind: ControlKind::Choice,
        options: vec![
            option(
                XfaderAssign::Left,
                "Left",
                "The crossfader fades it in on the left",
            ),
            option(
                XfaderAssign::Thru,
                "Thru",
                "The crossfader does not fade it",
            ),
            option(
                XfaderAssign::Right,
                "Right",
                "The crossfader fades it in on the right",
            ),
        ],
        ..trigger("Crossfader side".to_owned())
    }
}

/// The modes a turntable deck switches between while mixing; Thru is set on the DVS page.
fn dvs_mode() -> Shape {
    let option = |mode: DvsMode, label, hint| ChoiceOption {
        value: f64::from(mode.index()),
        label,
        hint,
    };
    Shape {
        max: f64::from(DvsMode::Thru.index()),
        default: f64::from(DvsMode::default().index()),
        kind: ControlKind::Choice,
        options: vec![
            option(
                DvsMode::Absolute,
                "ABS",
                "Absolute: the needle sets the position and speed",
            ),
            option(
                DvsMode::Relative,
                "REL",
                "Relative: the record sets speed and movement only",
            ),
            option(
                DvsMode::Internal,
                "INT",
                "Internal: the deck plays by itself",
            ),
        ],
        ..trigger("Turntable mode".to_owned())
    }
}

/// `shape` with `law`'s taper and the dB marks GPUI draws for it.
fn tapered(shape: Shape, law: FaderLaw) -> Shape {
    Shape {
        law: sampled_law(law),
        ticks: tick_specs(law),
        ..shape
    }
}

pub(crate) fn snapping(k: &Knob) -> Shape {
    Shape {
        snap: snap_spec(k),
        ..knob(k)
    }
}

// `ChannelStrip::eq` is in engine order: low, mid, high.
fn band_index(band: EqBand) -> usize {
    match band {
        EqBand::Low => 0,
        EqBand::Mid => 1,
        EqBand::High => 2,
    }
}

fn deck_shape(p: &DeckParam) -> Option<Shape> {
    match p {
        DeckParam::Play => Some(toggle(TransportButton::Play)),
        DeckParam::Cue => Some(trigger(TransportButton::Cue.label().to_owned())),
        DeckParam::Sync => Some(toggle(TransportButton::Sync)),
        DeckParam::Keylock => Some(toggle(TransportButton::KeyLock)),
        DeckParam::Slip => Some(toggle(TransportButton::Slip)),
        // The engine starts with snapping on.
        DeckParam::Quantize => Some(Shape {
            default: 1.0,
            ..toggle(TransportButton::Quantize)
        }),
        DeckParam::SyncMaster => Some(toggle(TransportButton::Master)),
        DeckParam::Reverse => Some(switch("Reverse")),
        DeckParam::LoopReloop => Some(trigger("Reloop".to_owned())),
        DeckParam::NudgeBack => Some(momentary("Nudge slower")),
        DeckParam::NudgeForward => Some(momentary("Nudge faster")),
        DeckParam::Rate => Some(tempo()),
        DeckParam::Seek => Some(seek()),
        DeckParam::Hotcue { index, .. } => Some(trigger((index + 1).to_string())),
        DeckParam::LoopQuantized(beats) => Some(trigger(loop_name(*beats))),
        DeckParam::LoopExit => Some(trigger(String::new())),
        DeckParam::GridDouble => Some(trigger("Double tempo".to_owned())),
        DeckParam::GridHalf => Some(trigger("Halve tempo".to_owned())),
        DeckParam::GridDownbeatHere => Some(trigger("Downbeat here".to_owned())),
        DeckParam::GridNudgeBack => Some(trigger("Nudge grid back".to_owned())),
        DeckParam::GridNudgeForward => Some(trigger("Nudge grid forward".to_owned())),
        DeckParam::GridBeatsPerBar => Some(Shape {
            min: 3.0,
            max: 7.0,
            default: 4.0,
            detent: None,
            kind: ControlKind::Choice,
            label: "Meter".to_owned(),
            options: vec![
                (3.0, "3/4", "3 beats per bar"),
                (4.0, "4/4", "4 beats per bar"),
                (5.0, "5/4", "5 beats per bar"),
                (6.0, "6/4", "6 beats per bar"),
                (7.0, "7/4", "7 beats per bar"),
            ]
            .into_iter()
            .map(|(value, label, hint)| ChoiceOption { value, label, hint })
            .collect(),
            ..plain()
        }),
        // A controller's wheel: there is nothing on screen to draw.
        DeckParam::Jog => None,
    }
}

fn loop_name(beats: f64) -> String {
    let at = SIZES.iter().position(|s| (s - beats).abs() < f64::EPSILON);
    at.map(|i| SIZE_NAMES[i].to_owned()).unwrap_or_default()
}

/// The tempo fader on its narrowest range, as `PitchFader::new` starts (rate 1.0 in the middle).
fn tempo() -> Shape {
    let range = RANGES[0];
    Shape {
        min: 1.0 - range,
        max: 1.0 + range,
        default: 1.0,
        detent: None,
        kind: ControlKind::Continuous,
        label: String::new(),
        ..plain()
    }
}

/// `om_engine::deck::Deck::set_deck_param`: seek takes 0..1 of the track's length.
fn seek() -> Shape {
    Shape {
        min: 0.0,
        max: 1.0,
        default: 0.0,
        detent: None,
        kind: ControlKind::Continuous,
        label: String::new(),
        ..plain()
    }
}

fn knob(k: &Knob) -> Shape {
    Shape {
        detent: k.detent,
        readout: Some(k.readout),
        ..ranged(&k.range, &k.label)
    }
}

fn ranged(r: &Ranged, label: &str) -> Shape {
    Shape {
        min: r.min,
        max: r.max,
        default: r.default,
        detent: None,
        kind: ControlKind::Continuous,
        label: label.to_owned(),
        ..plain()
    }
}

// The engine reads a press as a value of 0.5 or more.
fn toggle(button: TransportButton) -> Shape {
    switch(button.label())
}

pub(crate) fn switch(label: &str) -> Shape {
    Shape {
        kind: ControlKind::Toggle,
        label: label.to_owned(),
        ..trigger(String::new())
    }
}

fn momentary(label: &str) -> Shape {
    Shape {
        kind: ControlKind::Momentary,
        ..trigger(label.to_owned())
    }
}

fn trigger(label: String) -> Shape {
    Shape {
        min: 0.0,
        max: 1.0,
        default: 0.0,
        detent: None,
        kind: ControlKind::Trigger,
        label,
        ..plain()
    }
}

// The law, marks and pull of a control GPUI draws without any.
fn plain() -> Shape {
    Shape {
        min: 0.0,
        max: 1.0,
        default: 0.0,
        detent: None,
        kind: ControlKind::Continuous,
        label: String::new(),
        law: TravelLaw::Linear,
        ticks: Vec::new(),
        snap: None,
        readout: None,
        options: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slice_control_ids;
    use om_core::ParameterRouter;
    use om_engine::DjEngine;
    use std::sync::Arc;

    fn mixer() -> MixerBinding {
        let engine = Arc::new(DjEngine::new(2).0);
        MixerBinding::typed(engine, Arc::new(ParameterRouter::new()))
    }

    fn controls() -> Vec<ControlSpec> {
        slice_controls(&mixer(), 2)
    }

    fn find(key: &str) -> ControlSpec {
        let all = controls();
        all.into_iter().find(|c| c.key == key).unwrap()
    }

    #[test]
    fn every_slice_key_has_a_shape_and_the_same_id() {
        let specs = controls();
        let ids = slice_control_ids(2, 2);
        assert_eq!(specs.len(), ids.len());
        for (spec, (key, id)) in specs.iter().zip(&ids) {
            assert_eq!((&spec.key, &spec.id), (key, id));
            assert!(
                spec.min <= spec.default && spec.default <= spec.max,
                "{key}"
            );
        }
    }

    #[test]
    fn mixer_ranges_are_the_gpui_models() {
        let trim = find("ch0.trim");
        assert_eq!((trim.min, trim.max, trim.default), (0.0, 4.0, 1.0));
        assert_eq!((trim.detent, trim.label.as_str()), (Some(1.0), "GAIN"));
        let low = find("ch1.eq.low");
        assert!(low.min < 0.0 && low.max > 0.0);
        assert_eq!(
            (low.default, low.detent, low.label.as_str()),
            (0.0, Some(0.0), "LOW")
        );
        let fader = find("ch0.fader");
        assert_eq!((fader.min, fader.max, fader.default), (0.0, 1.0, 1.0));
        let master = find("mixer.master");
        assert_eq!(
            (master.max, master.default, master.detent),
            (2.0, 1.0, Some(1.0))
        );
        assert_eq!(find("mixer.crossfader").default, 0.5);
    }

    #[test]
    fn the_tapered_faders_carry_the_gpui_law_and_marks() {
        let fader = find("ch0.fader");
        assert_eq!(fader.law, sampled_law(FaderLaw::Channel));
        assert_eq!(fader.ticks, tick_specs(FaderLaw::Channel));
        assert_eq!(fader.snap, None);
        assert_eq!(fader.ticks[0].label, "0");
        let master = find("mixer.master");
        assert_eq!(master.law, sampled_law(FaderLaw::Master));
        assert_eq!(master.ticks, tick_specs(FaderLaw::Master));
        // GPUI drags the master as a fader: its unity detent marks the scale but never pulls.
        assert_eq!(master.snap, None);
        let TravelLaw::Knots(knots) = &master.law else {
            panic!("the master is tapered")
        };
        assert_eq!(knots[75], (0.75, 1.0), "unity at three quarters");
    }

    #[test]
    fn the_knobs_carry_the_gpui_detent_pull() {
        let strip = ChannelStrip::new(mixer(), 0, MeterParams::default());
        for (key, k) in [
            ("ch0.eq.low", &strip.eq[0]),
            ("ch0.filter", &strip.filter),
            ("ch0.trim", &strip.trim),
        ] {
            let spec = find(key);
            assert_eq!(spec.snap, snap_spec(k), "{key}");
            assert_eq!(
                (spec.law.clone(), spec.ticks.len()),
                (TravelLaw::Linear, 0),
                "{key}"
            );
        }
        assert_eq!(
            find("ch0.trim").snap,
            Some(SnapSpec {
                at: 1.0,
                width: 0.12
            })
        );
        assert_eq!(
            find("ch0.filter").snap,
            Some(SnapSpec {
                at: 0.0,
                width: 0.06
            })
        );
        // 3% of the EQ's -48..+6 dB, either side of 0 dB.
        let low = find("ch0.eq.low").snap.unwrap();
        assert!(low.at == 0.0 && (low.width - 1.62).abs() < 1e-12);
    }

    #[test]
    fn the_knobs_carry_the_gpui_readout_and_nothing_else_does() {
        let strip = ChannelStrip::new(mixer(), 1, MeterParams::default());
        assert_eq!(find("ch1.trim").readout, Some(strip.trim.readout));
        assert_eq!(find("ch1.filter").readout, Some(strip.filter.readout));
        assert_eq!(find("ch1.eq.high").readout, Some(strip.eq[2].readout));
        assert_eq!(find("mixer.master").readout, Some(Readout::Gain));
        let knobs = ["trim", "filter", ".eq.", "mixer.master", "mixer.cue."];
        for spec in controls() {
            let is_knob = knobs.iter().any(|k| spec.key.contains(k));
            assert_eq!(spec.readout.is_some(), is_knob, "{}", spec.key);
        }
    }

    /// The default is where the engine starts the channel, and every option is a value the engine
    /// reads back as itself.
    #[test]
    fn the_crossfader_side_offers_what_the_engine_takes() {
        for (key, start) in [("ch0.xfader", 1.0), ("ch1.xfader", 2.0)] {
            let side = find(key);
            assert_eq!(side.kind, ControlKind::Choice);
            assert_eq!((side.min, side.max, side.default), (0.0, 2.0, start));
            let options: Vec<_> = side.options.iter().map(|o| (o.label, o.value)).collect();
            assert_eq!(options, [("Left", 1.0), ("Thru", 0.0), ("Right", 2.0)]);
        }
        for spec in controls().iter().filter(|s| s.kind != ControlKind::Choice) {
            assert!(spec.options.is_empty(), "{}", spec.key);
        }
    }

    #[test]
    fn the_headphone_cue_controls_come_from_the_gpui_models() {
        let pfl = find("ch1.pfl");
        assert_eq!((pfl.kind, pfl.label.as_str()), (ControlKind::Toggle, "Cue"));
        let mix = find("mixer.cue.mix");
        assert_eq!((mix.min, mix.max, mix.default), (0.0, 1.0, 0.0));
        assert_eq!(
            (mix.label.as_str(), mix.readout),
            ("MIX", Some(Readout::Percent))
        );
        let level = find("mixer.cue.level");
        assert_eq!((level.min, level.max, level.default), (0.0, 2.0, 1.0));
        assert_eq!((level.label.as_str(), level.detent), ("VOL", Some(1.0)));
    }

    #[test]
    fn tempo_and_crossfader_are_plain() {
        for key in ["deck0.tempo", "mixer.crossfader"] {
            let spec = find(key);
            assert_eq!(spec.law, TravelLaw::Linear, "{key}");
            assert!(spec.ticks.is_empty() && spec.snap.is_none(), "{key}");
        }
    }

    #[test]
    fn deck_controls_have_their_kinds() {
        assert_eq!(find("deck0.play").kind, ControlKind::Toggle);
        assert_eq!(find("deck0.play").label, "Play");
        assert_eq!(find("deck1.sync").kind, ControlKind::Toggle);
        let tempo = find("deck0.tempo");
        assert!((tempo.min - 0.92).abs() < 1e-9 && (tempo.max - 1.08).abs() < 1e-9);
        assert_eq!((tempo.default, tempo.detent), (1.0, None));
        assert_eq!(find("deck0.hotcue7").label, "8");
        assert_eq!(find("deck0.hotcue7.clear").kind, ControlKind::Trigger);
        assert_eq!(find("deck1.loop.0.25").label, "1/4");
        assert_eq!(find("deck1.loop.32").label, "32");
        assert_eq!(find("deck0.seek").kind, ControlKind::Continuous);
        assert_eq!(find("deck0.cue").kind, ControlKind::Trigger);
        assert_eq!(
            (
                find("deck0.cue").label.as_str(),
                find("deck0.cue").id.as_str()
            ),
            ("Cue", "deck.0.cue")
        );
    }
}
