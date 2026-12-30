//! The report map: one JSON data file per device saying where each control sits in the input
//! reports, what it is bound to and which output report bytes light its LEDs.
//!
//! ```json
//! { "version": 1, "name": "Example pad",
//!   "device": { "vendorId": "0x1234", "productId": "0x0001", "interface": 0 },
//!   "inputs": [ { "id": 1, "length": 8, "controls": [
//!       { "name": "play_a", "type": "button", "byte": 1, "bit": 0 },
//!       { "name": "cross", "type": "axis", "byte": 2, "bits": 12, "max": 4095 },
//!       { "name": "browse", "type": "encoder", "byte": 4, "bits": 4 } ] } ],
//!   "mappings": [ { "control": "play_a", "target": "deck.0.play", "mode": "toggle" } ],
//!   "outputs": [ { "id": 128, "length": 4 } ],
//!   "lights": [ { "name": "play_a_led", "report": 128, "byte": 1, "source": "deck.0.play" } ] }
//! ```
//!
//! `length` counts the whole buffer, the report id byte included when `id` is not 0; `byte` counts
//! from the start of that buffer. Fields are little-endian, `bit` 0 is the least significant.
//! `type`: button (1 bit), axis (`min`..`max`), encoder (a counter that wraps at `bits` bits).
//! Unknown keys are rejected, so a typo cannot pass silently.

use crate::hid::backend::HidDeviceInfo;
use crate::hid::error::HidError;
use crate::mapping::{default_center, Blink, Light, MapMode, OutputMode, Scale};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{HashMap, HashSet};

pub const MAP_VERSION: u32 = 1;
/// Largest report this app reads or writes.
pub(crate) const MAX_REPORT: usize = 1024;

fn invalid(message: impl Into<String>) -> HidError {
    HidError::Invalid(message.into())
}

#[derive(Deserialize)]
#[serde(untagged)]
enum IdText {
    Number(u16),
    Text(String),
}

fn hex_id<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    match IdText::deserialize(d)? {
        IdText::Number(n) => Ok(n),
        IdText::Text(t) => t
            .strip_prefix("0x")
            .and_then(|h| u16::from_str_radix(h, 16).ok())
            .ok_or_else(|| serde::de::Error::custom("id must be a number or \"0x1234\"")),
    }
}

fn hex_text<S: Serializer>(id: &u16, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&format!("0x{id:04x}"))
}

/// Which HID interface a map is for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DeviceMatch {
    #[serde(deserialize_with = "hex_id", serialize_with = "hex_text")]
    pub vendor_id: u16,
    #[serde(deserialize_with = "hex_id", serialize_with = "hex_text")]
    pub product_id: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_page: Option<u16>,
}

impl DeviceMatch {
    pub fn matches(&self, info: &HidDeviceInfo) -> bool {
        self.vendor_id == info.vendor_id
            && self.product_id == info.product_id
            && self.interface.is_none_or(|i| i == info.interface)
            && self.usage_page.is_none_or(|p| p == info.usage_page)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlKind {
    Button,
    Axis,
    Encoder,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Control {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: ControlKind,
    pub byte: usize,
    #[serde(default)]
    pub bit: u8,
    /// Width; 1 for a button, default 8 otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bits: Option<u8>,
    #[serde(default)]
    pub min: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
}

impl Control {
    pub fn width(&self) -> u32 {
        u32::from(self.bits.unwrap_or(match self.kind {
            ControlKind::Button => 1,
            ControlKind::Axis | ControlKind::Encoder => 8,
        }))
    }

    pub(crate) fn mask(&self) -> u32 {
        u32::MAX >> (32 - self.width().clamp(1, 32))
    }

    /// The raw value that means position 1.
    pub fn top(&self) -> u32 {
        self.max.unwrap_or_else(|| self.mask())
    }

    fn validate(&self, id: u8, length: usize) -> Result<(), HidError> {
        let fail = |why: &str| Err(invalid(format!("control \"{}\": {why}", self.name)));
        if self.name.is_empty() {
            return fail("missing name");
        }
        if self.bit > 7 || !(1..=32).contains(&self.width()) {
            return fail("bit must be 0-7 and bits 1-32");
        }
        if self.kind == ControlKind::Button && self.width() != 1 {
            return fail("a button is one bit");
        }
        if id != 0 && self.byte == 0 {
            return fail("byte 0 is the report id");
        }
        let end = self
            .byte
            .checked_mul(8)
            .map(|b| b + usize::from(self.bit) + self.width() as usize);
        if self.byte >= length || end.is_none_or(|end| end > length * 8) {
            return fail("does not fit the report");
        }
        if self.kind == ControlKind::Axis && !(self.min < self.top() && self.top() <= self.mask()) {
            return fail("needs min < max within its width");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputReport {
    #[serde(default)]
    pub id: u8,
    pub length: usize,
    pub controls: Vec<Control>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputReport {
    #[serde(default)]
    pub id: u8,
    pub length: usize,
}

/// One binding from a named control to a parameter id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HidBinding {
    pub control: String,
    pub target: String,
    /// Default by control type: button, absolute or relative.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<MapMode>,
    #[serde(default)]
    pub min: f64,
    #[serde(default = "one")]
    pub max: f64,
    /// Encoder step per tick; default `(max - min) / 127`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial: Option<f64>,
    #[serde(default)]
    pub invert: bool,
    /// As in a MIDI map: the value at the middle of travel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center: Option<f64>,
}

fn one() -> f64 {
    1.0
}

impl HidBinding {
    pub(crate) fn scale(&self, kind: ControlKind) -> Scale {
        Scale {
            mode: self.mode.unwrap_or_else(|| default_mode(kind)),
            min: self.min,
            max: self.max,
            step: self.step.unwrap_or((self.max - self.min) / 127.0),
            invert: self.invert,
            center: self
                .center
                .or_else(|| default_center(&self.target, self.min, self.max)),
        }
    }
}

pub(crate) fn default_mode(kind: ControlKind) -> MapMode {
    match kind {
        ControlKind::Button => MapMode::Button,
        ControlKind::Axis => MapMode::Absolute,
        ControlKind::Encoder => MapMode::Relative,
    }
}

/// Whether a control of this type can drive a binding in `mode`.
pub(crate) fn mode_fits(kind: ControlKind, mode: MapMode) -> bool {
    match kind {
        ControlKind::Button => matches!(mode, MapMode::Button | MapMode::Toggle),
        ControlKind::Axis => mode == MapMode::Absolute,
        ControlKind::Encoder => mode == MapMode::Relative,
    }
}

/// One LED, driven by engine state like a MIDI feedback rule.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LightSpec {
    pub name: String,
    #[serde(default)]
    pub report: u8,
    pub byte: usize,
    /// Set for a single-bit LED; otherwise the whole byte takes the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit: Option<u8>,
    pub source: String,
    #[serde(default = "full")]
    pub on: u8,
    #[serde(default)]
    pub off: u8,
    #[serde(default)]
    pub mode: OutputMode,
    #[serde(default = "half")]
    pub threshold: f64,
    #[serde(default)]
    pub min: f64,
    #[serde(default = "one")]
    pub max: f64,
    #[serde(default)]
    pub blink: Blink,
    #[serde(default = "quarter_second")]
    pub blink_ms: i32,
}

fn full() -> u8 {
    u8::MAX
}
fn half() -> f64 {
    0.5
}
fn quarter_second() -> i32 {
    250
}

impl LightSpec {
    pub(crate) fn light(&self) -> Light {
        Light {
            mode: self.mode,
            on_value: i32::from(self.on),
            off_value: i32::from(self.off),
            threshold: self.threshold,
            min: self.min,
            max: self.max,
            blink: self.blink,
            blink_ms: self.blink_ms,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HidMap {
    pub version: u32,
    #[serde(default)]
    pub name: String,
    pub device: DeviceMatch,
    pub inputs: Vec<InputReport>,
    #[serde(default)]
    pub mappings: Vec<HidBinding>,
    #[serde(default)]
    pub outputs: Vec<OutputReport>,
    #[serde(default)]
    pub lights: Vec<LightSpec>,
}

impl HidMap {
    /// Parses and validates a map. Fails without producing a partial map.
    pub fn parse(json: &str) -> Result<Self, HidError> {
        let map: Self = serde_json::from_str(json).map_err(|e| invalid(e.to_string()))?;
        map.validate()?;
        Ok(map)
    }

    pub fn to_json(&self) -> String {
        // Strings, numbers and lists only: serialising cannot fail.
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn controls(&self) -> impl Iterator<Item = &Control> {
        self.inputs.iter().flat_map(|r| &r.controls)
    }

    pub fn validate(&self) -> Result<(), HidError> {
        if self.version != MAP_VERSION {
            return Err(invalid(format!(
                "map version {} is not supported",
                self.version
            )));
        }
        self.validate_inputs()?;
        self.validate_mappings()?;
        self.validate_lights()
    }

    fn validate_inputs(&self) -> Result<(), HidError> {
        check_reports(self.inputs.iter().map(|r| (r.id, r.length)))?;
        let mut names = HashSet::new();
        for report in &self.inputs {
            for control in &report.controls {
                control.validate(report.id, report.length)?;
                if !names.insert(control.name.as_str()) {
                    return Err(invalid(format!("duplicate control \"{}\"", control.name)));
                }
            }
        }
        Ok(())
    }

    fn validate_mappings(&self) -> Result<(), HidError> {
        let kinds: HashMap<&str, ControlKind> =
            self.controls().map(|c| (c.name.as_str(), c.kind)).collect();
        for (i, m) in self.mappings.iter().enumerate() {
            let fail = |why: &str| Err(invalid(format!("mapping {i}: {why}")));
            let Some(&kind) = kinds.get(m.control.as_str()) else {
                return fail("unknown control");
            };
            if m.target.is_empty() {
                return fail("missing target");
            }
            if !(m.min.is_finite() && m.max.is_finite()) || m.min == m.max {
                return fail("min and max must be finite and differ");
            }
            if !mode_fits(kind, m.scale(kind).mode) {
                return fail("the mode does not fit this control type");
            }
        }
        Ok(())
    }

    fn validate_lights(&self) -> Result<(), HidError> {
        check_reports(self.outputs.iter().map(|r| (r.id, r.length)))?;
        for light in &self.lights {
            let fail = |why: &str| Err(invalid(format!("light \"{}\": {why}", light.name)));
            let Some(report) = self.outputs.iter().find(|r| r.id == light.report) else {
                return fail("unknown output report");
            };
            if light.byte >= report.length || (report.id != 0 && light.byte == 0) {
                return fail("byte is outside the report data");
            }
            if light.bit.is_some_and(|b| b > 7) {
                return fail("bit must be 0-7");
            }
            if light.source.is_empty() || light.min == light.max || light.blink_ms < 1 {
                return fail("needs a source, min != max and a positive blinkMs");
            }
        }
        Ok(())
    }
}

/// Report ids are unique, lengths bounded, and numbered and unnumbered reports are not mixed.
fn check_reports(reports: impl Iterator<Item = (u8, usize)>) -> Result<(), HidError> {
    let mut ids = HashSet::new();
    for (id, length) in reports {
        if !(1..=MAX_REPORT).contains(&length) {
            return Err(invalid(format!(
                "report {id}: length must be 1-{MAX_REPORT}"
            )));
        }
        if !ids.insert(id) {
            return Err(invalid(format!("duplicate report id {id}")));
        }
    }
    if ids.len() > 1 && ids.contains(&0) {
        return Err(invalid(
            "report id 0 (unnumbered) cannot be mixed with numbered reports",
        ));
    }
    Ok(())
}
