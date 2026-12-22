//! The FX racks as the front end sees them (`om_ui_bridge::fx_racks` in wire form) and what of them
//! changed since the last report. An event, not the 30 Hz packet: which knobs a unit has is data of
//! the effect, and a rack nobody touches then costs nothing on the wire.

use om_ui_bridge::{FxKnobView, FxRackView, FxUnitView};
use serde::Serialize;

/// Event carrying one rack's [`FxRackDto`] whenever it changes.
pub const FX_EVENT: &str = "fx-state";

/// One rack: the master's, or a channel's.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FxRackDto {
    /// The 0-based channel; null for the master rack.
    pub channel: Option<usize>,
    pub units: Vec<FxUnitDto>,
}

/// One unit: the effect in it, its switch and its knobs.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FxUnitDto {
    pub name: String,
    pub enabled: bool,
    /// The switch's key in `controls`.
    pub enable_key: String,
    /// The tempo the unit runs at, as printed.
    pub tempo: String,
    /// The mix first, then the effect's parameters.
    pub knobs: Vec<FxKnobDto>,
}

/// One knob: its key in `controls` and its value, in engine units.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FxKnobDto {
    pub key: String,
    pub value: f64,
}

impl From<FxRackView> for FxRackDto {
    fn from(rack: FxRackView) -> Self {
        Self {
            channel: rack.channel,
            units: rack.units.into_iter().map(FxUnitDto::from).collect(),
        }
    }
}

impl From<FxUnitView> for FxUnitDto {
    fn from(unit: FxUnitView) -> Self {
        Self {
            name: unit.name,
            enabled: unit.enabled,
            enable_key: unit.enable_key,
            tempo: unit.tempo,
            knobs: unit.knobs.into_iter().map(FxKnobDto::from).collect(),
        }
    }
}

impl From<FxKnobView> for FxKnobDto {
    fn from(knob: FxKnobView) -> Self {
        Self {
            key: knob.key,
            value: knob.value,
        }
    }
}

/// The racks as last reported.
#[derive(Default)]
pub(crate) struct ReportedFx(Vec<FxRackDto>);

impl ReportedFx {
    /// The racks that differ from the last call's; all of them the first time.
    pub(crate) fn changes(&mut self, now: Vec<FxRackDto>) -> Vec<FxRackDto> {
        let changed = now
            .iter()
            .enumerate()
            .filter(|(i, rack)| self.0.get(*i) != Some(rack))
            .map(|(_, rack)| rack.clone())
            .collect();
        self.0 = now;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_core::{ParameterRouter, ParameterTarget};
    use om_engine::DjEngine;
    use om_ui::binding::MixerBinding;
    use std::sync::Arc;

    fn racks(mixer: &MixerBinding) -> Vec<FxRackDto> {
        let views = om_ui_bridge::fx_racks(mixer);
        views.into_iter().map(FxRackDto::from).collect()
    }

    #[test]
    fn only_the_rack_a_controller_changed_is_reported() {
        let engine = Arc::new(DjEngine::new(2).0);
        let mixer = MixerBinding::typed(engine, Arc::new(ParameterRouter::new()));
        let mut reported = ReportedFx::default();
        assert_eq!(reported.changes(racks(&mixer)).len(), 3);
        assert!(reported.changes(racks(&mixer)).is_empty());
        let rack = mixer.fx().channel_rack(0).unwrap();
        assert!(rack.set_parameter("fx0.enable", 1.0));
        let changed = reported.changes(racks(&mixer));
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].channel, Some(0));
        assert!(changed[0].units[0].enabled);
    }

    #[test]
    fn the_wire_form_is_camel_case_with_a_null_master() {
        let rack = FxRackDto {
            channel: None,
            units: vec![FxUnitDto {
                name: "Echo".into(),
                enabled: true,
                enable_key: "k".into(),
                tempo: "t".into(),
                knobs: vec![FxKnobDto {
                    key: "m".into(),
                    value: 0.5,
                }],
            }],
        };
        assert_eq!(
            serde_json::to_string(&rack).unwrap(),
            r#"{"channel":null,"units":[{"name":"Echo","enabled":true,"enableKey":"k","tempo":"t","knobs":[{"key":"m","value":0.5}]}]}"#
        );
    }
}
