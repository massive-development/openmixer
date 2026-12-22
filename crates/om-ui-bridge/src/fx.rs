//! The FX racks for a front end: a control spec for every unit's switch, mix and parameters, and a
//! view of what each rack is set to. Both come from the engine's descriptors through
//! `om_ui::widgets::fx_panel`, so any registered effect gets controls. Control threads only; the
//! engine side is atomics.

use crate::control_spec::{snapping, spec, switch, ControlSpec};
use om_core::param_id::{FxParam, FxRack};
use om_core::ParamId;
use om_engine::fx::{FxRackControl, FxUnitControl};
use om_ui::binding::MixerBinding;
use om_ui::widgets::fx_panel::{beat_text, capitalised, FxPanel};

/// One rack: the master's, or a channel's.
#[derive(Debug, Clone, PartialEq)]
pub struct FxRackView {
    /// The 0-based channel; `None` for the master rack.
    pub channel: Option<usize>,
    pub units: Vec<FxUnitView>,
}

/// One unit of a rack; its keys name entries of [`fx_controls`].
#[derive(Debug, Clone, PartialEq)]
pub struct FxUnitView {
    /// The effect's name as printed (`Echo`).
    pub name: String,
    pub enabled: bool,
    pub enable_key: String,
    /// `120.0 BPM    1 beat = 500 ms`.
    pub tempo: String,
    /// The wet/dry mix first, then the effect's parameters in descriptor order.
    pub knobs: Vec<FxKnobView>,
}

/// One knob's control key and where the engine has it, in engine units.
#[derive(Debug, Clone, PartialEq)]
pub struct FxKnobView {
    pub key: String,
    pub value: f64,
}

/// A control spec for every unit of every rack. A key is the control's canonical id.
pub fn fx_controls(mixer: &MixerBinding) -> Vec<ControlSpec> {
    let mut panel = FxPanel::new(mixer.clone());
    let mut out = Vec::new();
    for scope in 0..panel.num_scopes() {
        panel.set_scope(scope);
        for unit in 0..panel.unit_count() {
            panel.set_unit(unit);
            out.extend(unit_controls(&panel, scope_rack(scope), unit));
        }
    }
    out
}

/// Every rack as the engine has it now: the master's, then one per channel.
pub fn fx_racks(mixer: &MixerBinding) -> Vec<FxRackView> {
    let master = rack_view(mixer.fx().master_rack(), None);
    let channels = (0..mixer.num_channels())
        .filter_map(|ch| Some(rack_view(mixer.fx().channel_rack(ch)?, Some(ch))));
    std::iter::once(master).chain(channels).collect()
}

// The panel's scope 0 is the master, scope n channel n - 1.
fn scope_rack(scope: usize) -> Option<FxRack> {
    rack_of(scope.checked_sub(1))
}

// `None` for a channel no id can name.
fn rack_of(channel: Option<usize>) -> Option<FxRack> {
    match channel {
        None => Some(FxRack::Master),
        Some(ch) => u8::try_from(ch).ok().map(FxRack::Channel),
    }
}

fn key(rack: &Option<FxRack>, unit: usize, p: FxParam) -> Option<String> {
    let id = ParamId::Fx {
        rack: (*rack)?,
        unit: Some(u16::try_from(unit).ok()?),
        p,
    };
    Some(id.to_string())
}

// The switch, the mix, then one knob per descriptor, as the panel built them.
fn unit_controls(panel: &FxPanel, rack: Option<FxRack>, unit: usize) -> Vec<ControlSpec> {
    let named = |p, shape| key(&rack, unit, p).map(|id| spec(id.clone(), id, shape));
    let names = panel.unit().map(param_names).unwrap_or_default();
    let params = names
        .into_iter()
        .zip(&panel.params)
        .filter_map(|(name, knob)| named(FxParam::Effect(name.to_owned()), snapping(knob)));
    named(FxParam::Enable, switch("On"))
        .into_iter()
        .chain(named(FxParam::Mix, snapping(&panel.mix)))
        .chain(params)
        .collect()
}

fn param_names(unit: &FxUnitControl) -> Vec<&'static str> {
    let params = unit.params();
    (0..params.len())
        .filter_map(|i| params.spec(i))
        .map(|spec| spec.name)
        .collect()
}

fn rack_view(rack: &FxRackControl, channel: Option<usize>) -> FxRackView {
    let id = rack_of(channel);
    let units = (0..rack.num_units())
        .filter_map(|i| unit_view(rack.unit(i)?, &id, i))
        .collect();
    FxRackView { channel, units }
}

fn unit_view(unit: &FxUnitControl, rack: &Option<FxRack>, index: usize) -> Option<FxUnitView> {
    let mix = FxKnobView {
        key: key(rack, index, FxParam::Mix)?,
        value: f64::from(unit.mix()),
    };
    let params = param_names(unit)
        .into_iter()
        .enumerate()
        .filter_map(|(i, name)| {
            Some(FxKnobView {
                key: key(rack, index, FxParam::Effect(name.to_owned()))?,
                value: f64::from(unit.params().target(i)?),
            })
        });
    Some(FxUnitView {
        name: capitalised(unit.effect_name()),
        enabled: unit.is_enabled(),
        enable_key: key(rack, index, FxParam::Enable)?,
        tempo: beat_text(unit.tempo()),
        knobs: std::iter::once(mix).chain(params).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ControlKind;
    use om_core::{ParameterRouter, ParameterTarget};
    use om_engine::fx::FxFactory;
    use om_engine::DjEngine;
    use std::collections::HashSet;
    use std::sync::Arc;

    fn mixer(decks: usize) -> MixerBinding {
        let engine = Arc::new(DjEngine::new(decks).0);
        MixerBinding::typed(engine, Arc::new(ParameterRouter::new()))
    }

    #[test]
    fn every_key_is_a_valid_id_and_appears_once() {
        let specs = fx_controls(&mixer(4));
        let keys: HashSet<&str> = specs.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys.len(), specs.len());
        for spec in &specs {
            let id: ParamId = spec.id.parse().unwrap();
            id.validate().unwrap();
            assert_eq!((id.to_string(), &spec.key), (spec.id.clone(), &spec.id));
        }
    }

    #[test]
    fn the_master_and_every_channel_hold_every_built_in_effect() {
        let mixer = mixer(2);
        let racks = fx_racks(&mixer);
        let channels: Vec<_> = racks.iter().map(|r| r.channel).collect();
        assert_eq!(channels, [None, Some(0), Some(1)]);
        let names: Vec<String> = FxFactory::builtin_names()
            .iter()
            .map(|n| capitalised(n))
            .collect();
        for rack in &racks {
            let shown: Vec<_> = rack.units.iter().map(|u| u.name.clone()).collect();
            assert_eq!(shown, names);
        }
    }

    #[test]
    fn parameter_ranges_are_the_descriptors() {
        let mixer = mixer(2);
        let specs = fx_controls(&mixer);
        let rack = mixer.fx().master_rack();
        for i in 0..rack.num_units() {
            let params = rack.unit(i).unwrap().params();
            for d in (0..params.len()).filter_map(|p| params.spec(p)) {
                let id = format!("fx.master.fx{i}.{}", d.name);
                let spec = specs.iter().find(|s| s.id == id).expect(&id);
                let want = (f64::from(d.min), f64::from(d.max), f64::from(d.default));
                assert_eq!((spec.min, spec.max, spec.default), want, "{id}");
                assert_eq!(spec.label, capitalised(d.name));
                assert!(crate::readout_name(spec.readout.unwrap()).is_some());
            }
        }
    }

    #[test]
    fn every_key_a_view_names_has_a_spec_of_its_kind() {
        let mixer = mixer(2);
        let specs = fx_controls(&mixer);
        let kind = |key: &str| specs.iter().find(|s| s.key == key).map(|s| s.kind);
        for unit in fx_racks(&mixer).iter().flat_map(|r| &r.units) {
            assert_eq!(kind(&unit.enable_key), Some(ControlKind::Toggle));
            for knob in &unit.knobs {
                assert_eq!(kind(&knob.key), Some(ControlKind::Continuous));
            }
        }
    }

    /// A write from elsewhere (MIDI, a mapping) shows in the view.
    #[test]
    fn a_change_made_on_the_rack_shows_in_the_view() {
        let mixer = mixer(2);
        let rack = mixer.fx().channel_rack(1).unwrap();
        let echo = rack.find_unit("echo").unwrap();
        for (p, value) in [("enable", 1.0), ("mix", 0.25), ("feedback", 0.5)] {
            assert!(rack.set_parameter(&format!("fx{echo}.{p}"), value));
        }
        let racks = fx_racks(&mixer);
        let unit = &racks[2].units[echo];
        let value = |p: &str| {
            unit.knobs
                .iter()
                .find(|k| k.key.ends_with(p))
                .unwrap()
                .value
        };
        assert!(unit.enabled);
        assert_eq!((value(".mix"), value(".feedback")), (0.25, 0.5));
        assert!(!racks[1].units[echo].enabled, "the other racks keep theirs");
    }
}
