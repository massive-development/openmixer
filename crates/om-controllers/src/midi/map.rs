//! User-editable JSON controller map. Schema:
//!
//! ```json
//! { "name": "My controller", "mappings": [
//!   { "type": "cc", "channel": 1, "number": 7, "target": "mixer.ch0.fader" },
//!   { "type": "cc", "number": 21, "target": "mixer.ch0.eq.low", "mode": "relative",
//!     "step": 0.5, "min": -48, "max": 6, "initial": 0 },
//!   { "type": "note", "number": 36, "target": "deck.0.play", "mode": "toggle" },
//!   { "type": "pitchbend", "target": "deck.0.rate", "min": 0.92, "max": 1.08 } ] }
//! ```
//!
//! `center` (optional) is the value at the middle of travel, linear on each side of it. Without
//! it, a filter, EQ, trim, master or cue level binding that spans the control's own range uses the
//! control's detent; any other binding is linear.
//! `type`: cc|note|pitchbend. `channel`: 1-16, omitted or 0 = any.
//! `pickup` (optional, absolute modes): soft takeover, the control is ignored until it reaches or
//! crosses the parameter's current value. `shift` (optional): the binding is on the shift layer,
//! active while a control bound to `controller.shift` is held.
//! `mode`: absolute (default), relative (offset 64), relative2c, button (default for notes), toggle,
//! absolute14 (CC pair: `number` is the MSB, `lsb` the LSB controller, default number + 32).
//! The root `version` is 2 (current); a file without it is version 1 and loads unchanged. A version
//! newer than [`MAP_VERSION`] is rejected, and so is a number field that does not parse. The `outputs` array holds the feedback rules
//! ([`OutputRule`]); each one is validated when the map is parsed.

pub use crate::mapping::MapMode;
use crate::mapping::{between, default_center, Scale};
use crate::midi::error::MidiError;
use crate::midi::event::MidiKind;
use crate::midi::output_rule::OutputRule;
use serde_json::Value;

/// Schema version written by [`MidiMap::to_json`].
pub const MAP_VERSION: u32 = 2;

/// One binding from a control to a parameter id.
#[derive(Clone, Debug, PartialEq)]
pub struct Mapping {
    pub kind: MidiKind,
    /// 0 = any channel.
    pub channel: i32,
    pub number: i32,
    pub target: String,
    pub mode: MapMode,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub initial: f64,
    pub invert: bool,
    /// The value at the middle of travel; `None` takes the control's detent (see
    /// [`Mapping::scale`]).
    pub center: Option<f64>,
    /// Absolute14 only: the LSB controller number, -1 otherwise.
    pub lsb_number: i32,
    /// Soft takeover: an absolute control waits until it reaches the parameter's value.
    pub pickup: bool,
    /// On the shift layer: fires only while a `controller.shift` control is held.
    pub shift: bool,
}

impl Default for Mapping {
    fn default() -> Self {
        Self {
            kind: MidiKind::Cc,
            channel: 0,
            number: 0,
            target: String::new(),
            mode: MapMode::Absolute,
            min: 0.0,
            max: 1.0,
            step: 0.01,
            initial: 0.0,
            invert: false,
            center: None,
            lsb_number: -1,
            pickup: false,
            shift: false,
        }
    }
}

impl Mapping {
    /// The device-independent part of this binding.
    pub(crate) fn scale(&self) -> Scale {
        Scale {
            mode: self.mode,
            min: self.min,
            max: self.max,
            step: self.step,
            invert: self.invert,
            center: self
                .center
                .or_else(|| default_center(&self.target, self.min, self.max)),
        }
    }

    /// The rules [`MidiMap::parse`] applies, for a mapping built in code.
    pub fn validate(&self) -> Result<(), MidiError> {
        if self.target.is_empty() {
            return Err(invalid("missing target"));
        }
        if !(0..=16).contains(&self.channel) || !(0..=127).contains(&self.number) {
            return Err(invalid("channel must be 0-16 and number 0-127"));
        }
        if self.min == self.max {
            return Err(invalid("min and max must differ"));
        }
        if self.center.is_some_and(|c| !between(c, self.min, self.max)) {
            return Err(invalid(CENTER_RULE));
        }
        if self.mode == MapMode::Absolute14
            && (self.kind != MidiKind::Cc
                || !(0..=127).contains(&self.lsb_number)
                || self.lsb_number == self.number)
        {
            return Err(invalid("absolute14 needs a cc with a distinct lsb"));
        }
        Ok(())
    }
}

/// A parsed controller map: name, bindings and the raw feedback rules.
#[derive(Clone, Debug, PartialEq)]
pub struct MidiMap {
    pub version: u32,
    pub name: String,
    /// Optional device hint (the controller this map is for). Empty when unset.
    pub device: String,
    pub mappings: Vec<Mapping>,
    /// Feedback rules, validated on parse.
    pub outputs: Vec<OutputRule>,
}

impl Default for MidiMap {
    fn default() -> Self {
        Self {
            version: MAP_VERSION,
            name: String::new(),
            device: String::new(),
            mappings: Vec::new(),
            outputs: Vec::new(),
        }
    }
}

impl MidiMap {
    /// Parses a map. Fails without producing a partial map when any mapping is invalid.
    pub fn parse(json: &str) -> Result<Self, MidiError> {
        let root_value: Value =
            serde_json::from_str(json).map_err(|_| invalid("Map is not a JSON object"))?;
        let root = root_value
            .as_object()
            .ok_or_else(|| invalid("Map is not a JSON object"))?;
        let list = root
            .get("mappings")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("Map has no \"mappings\" array"))?;

        let version = match root.get("version") {
            Some(v) => number_of(Some(v)) as i64,
            None => 1,
        };
        if !(1..=i64::from(MAP_VERSION)).contains(&version) {
            return Err(invalid(format!("Map version {version} is not supported")));
        }

        let mappings = list
            .iter()
            .enumerate()
            .map(|(i, v)| {
                parse_mapping(v).map_err(|e| invalid(format!("mapping {i}: {}", e.message())))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let outputs = root
            .get("outputs")
            .and_then(Value::as_array)
            .map(|list| parse_outputs(list))
            .transpose()?
            .unwrap_or_default();

        Ok(Self {
            version: version as u32,
            name: text_of(root.get("name")),
            device: text_of(root.get("device")),
            mappings,
            outputs,
        })
    }
}

/// Parses every feedback rule; the first failure names its index.
fn parse_outputs(list: &[Value]) -> Result<Vec<OutputRule>, MidiError> {
    list.iter()
        .enumerate()
        .map(|(i, v)| OutputRule::parse(v).map_err(|e| invalid(format!("output {i}: {e}"))))
        .collect()
}

/// Rule failure while parsing one mapping. Kept apart from `MidiError` so the message stays the
/// bare reason; the caller prefixes the mapping index.
struct RuleError(String);

impl RuleError {
    fn message(&self) -> &str {
        &self.0
    }
}

type RuleResult<T = ()> = Result<T, RuleError>;

fn rule<T>(message: impl Into<String>) -> RuleResult<T> {
    Err(RuleError(message.into()))
}

fn parse_mapping(v: &Value) -> RuleResult<Mapping> {
    let o = v
        .as_object()
        .ok_or_else(|| RuleError("not an object".into()))?;
    let mut m = Mapping::default();
    parse_kind(o, &mut m)?;
    parse_address(o, &mut m)?;
    parse_mode(o, &mut m)?;
    parse_range(o, &mut m)?;
    Ok(m)
}

type Object = serde_json::Map<String, Value>;

fn parse_kind(o: &Object, m: &mut Mapping) -> RuleResult {
    let ty = text_of(o.get("type")).to_lowercase();
    m.kind = match ty.as_str() {
        "cc" => MidiKind::Cc,
        "note" => MidiKind::Note,
        "pitchbend" => MidiKind::PitchBend,
        _ => return rule(format!("unknown type \"{ty}\"")),
    };
    Ok(())
}

fn parse_address(o: &Object, m: &mut Mapping) -> RuleResult {
    m.target = text_of(o.get("target"));
    if m.target.is_empty() {
        return rule("missing target");
    }
    m.channel = field(o, "channel")?.unwrap_or(0.0) as i32;
    if !(0..=16).contains(&m.channel) {
        return rule("channel must be 1-16");
    }
    m.number = if m.kind == MidiKind::PitchBend {
        0
    } else {
        field(o, "number")?.unwrap_or(0.0) as i32
    };
    if !(0..=127).contains(&m.number) {
        return rule("number must be 0-127");
    }
    Ok(())
}

fn parse_mode(o: &Object, m: &mut Mapping) -> RuleResult {
    m.mode = if m.kind == MidiKind::Note {
        MapMode::Button
    } else {
        MapMode::Absolute
    };
    if !o.contains_key("mode") {
        return Ok(());
    }
    let mode = text_of(o.get("mode")).to_lowercase();
    m.mode = match mode.as_str() {
        "absolute" => MapMode::Absolute,
        "relative" => MapMode::Relative,
        "relative2c" => MapMode::RelativeTwosComplement,
        "button" => MapMode::Button,
        "toggle" => MapMode::Toggle,
        "absolute14" => MapMode::Absolute14,
        _ => return rule(format!("unknown mode \"{mode}\"")),
    };
    Ok(())
}

fn parse_range(o: &Object, m: &mut Mapping) -> RuleResult {
    m.min = field(o, "min")?.unwrap_or(m.min);
    m.max = field(o, "max")?.unwrap_or(m.max);
    if m.min == m.max {
        return rule("min and max must differ");
    }
    m.step = field(o, "step")?.unwrap_or((m.max - m.min) / 127.0);
    m.initial = field(o, "initial")?.unwrap_or(m.min);
    m.invert = bool_of(o.get("invert"));
    m.pickup = bool_of(o.get("pickup"));
    m.shift = bool_of(o.get("shift"));
    parse_center(o, m)?;
    parse_lsb(o, m)
}

const CENTER_RULE: &str = "center must lie between min and max";

fn parse_center(o: &Object, m: &mut Mapping) -> RuleResult {
    m.center = field(o, "center")?;
    if m.center.is_some_and(|c| !between(c, m.min, m.max)) {
        return rule(CENTER_RULE);
    }
    Ok(())
}

fn parse_lsb(o: &Object, m: &mut Mapping) -> RuleResult {
    if m.mode != MapMode::Absolute14 {
        return Ok(());
    }
    if m.kind != MidiKind::Cc {
        return rule("absolute14 needs type cc");
    }
    m.lsb_number = field(o, "lsb")?.map_or(m.number + 32, |lsb| lsb as i32);
    if !(0..=127).contains(&m.lsb_number) || m.lsb_number == m.number {
        return rule("lsb must be 0-127 and differ from number");
    }
    Ok(())
}

/// A mapping's number, `None` when absent. A typo must not turn into 0.
fn field(o: &Object, key: &str) -> RuleResult<Option<f64>> {
    let number = match o.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse().ok().filter(|v: &f64| v.is_finite()),
        Some(_) => None,
    };
    match number {
        Some(number) => Ok(Some(number)),
        None => rule(format!("{key} must be a number")),
    }
}

/// Numeric view of a JSON value: numbers as they are,
/// numeric strings parsed, anything else 0.
pub(crate) fn number_of(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        _ => 0.0,
    }
}

/// Text view of a JSON value: strings as they are, missing or null as empty.
pub(crate) fn text_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        None | Some(Value::Null) => String::new(),
        Some(other) => other.to_string(),
    }
}

fn bool_of(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        other => number_of(other) != 0.0,
    }
}

pub(crate) fn invalid(message: impl Into<String>) -> MidiError {
    MidiError::Invalid(message.into())
}
