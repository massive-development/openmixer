//! Turns input reports into control changes. One decoder per opened device, since it remembers
//! the last value of every control.

use crate::hid::map::{Control, ControlKind, HidMap};

/// One control that changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    /// Index into [`HidMap::controls`] order.
    pub control: usize,
    pub raw: u32,
    /// Encoders: signed ticks since the previous report, 0 for other controls.
    pub ticks: i64,
}

#[derive(Debug, Default)]
pub struct Decoder {
    last: Vec<Option<u32>>,
}

impl Decoder {
    pub fn new(map: &HidMap) -> Self {
        Self {
            last: vec![None; map.controls().count()],
        }
    }

    /// The changes in one report. The first report only sets the baseline, except that a button
    /// already held counts as pressed: a device that reports on change sends its first report
    /// because of that press. A report of an unknown id or too short is ignored.
    pub fn decode(&mut self, map: &HidMap, report: &[u8]) -> Vec<Change> {
        let mut changes = Vec::new();
        let mut first = 0;
        for input in &map.inputs {
            let ours = input.id == 0 || report.first() == Some(&input.id);
            if ours && report.len() >= input.length {
                for (i, control) in input.controls.iter().enumerate() {
                    let index = first + i;
                    if let Some(slot) = self.last.get_mut(index) {
                        changes.extend(update(slot, control, index, field(report, control)));
                    }
                }
            }
            first += input.controls.len();
        }
        changes
    }

    /// The release of every button last seen down, for a device that is going away.
    pub fn held(&self, map: &HidMap) -> Vec<Change> {
        map.controls()
            .zip(&self.last)
            .enumerate()
            .filter(|(_, (control, last))| {
                control.kind == ControlKind::Button && last.is_some_and(|raw| raw != 0)
            })
            .map(|(control, _)| Change {
                control,
                raw: 0,
                ticks: 0,
            })
            .collect()
    }
}

fn update(slot: &mut Option<u32>, control: &Control, index: usize, raw: u32) -> Option<Change> {
    let previous = slot.replace(raw);
    let mut change = Change {
        control: index,
        raw,
        ticks: 0,
    };
    match (control.kind, previous) {
        (ControlKind::Button, None) => (raw != 0).then_some(change),
        (_, None) => None,
        (_, Some(p)) if p == raw => None,
        (ControlKind::Encoder, Some(p)) => {
            // The shorter way round the counter.
            let span = i64::from(control.mask()) + 1;
            let mut ticks = (i64::from(raw) - i64::from(p)).rem_euclid(span);
            if ticks > span / 2 {
                ticks -= span;
            }
            change.ticks = ticks;
            Some(change)
        }
        _ => Some(change),
    }
}

/// The little-endian bit field of `control`. The caller has checked the report length.
fn field(report: &[u8], control: &Control) -> u32 {
    let start = control.byte * 8 + usize::from(control.bit);
    (0..control.width() as usize).fold(0, |value, i| {
        let bit = start + i;
        let set = report.get(bit / 8).is_some_and(|b| b >> (bit % 8) & 1 == 1);
        value | (u32::from(set) << i)
    })
}
