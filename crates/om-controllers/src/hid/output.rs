//! LED feedback: keeps a shadow of every output report, sets lamp bytes from engine state and
//! hands back the reports that changed.

use crate::hid::map::HidMap;
use crate::mapping::Lamps;
use om_core::StateReader;

struct Report {
    bytes: Vec<u8>,
    dirty: bool,
}

/// The output reports of one opened device.
pub struct HidFeedback {
    lamps: Lamps,
    /// Per lamp: report index, byte and optional bit.
    places: Vec<(usize, usize, Option<u8>)>,
    reports: Vec<Report>,
}

impl HidFeedback {
    pub fn new(map: &HidMap) -> Self {
        let reports = map
            .outputs
            .iter()
            .map(|o| {
                // An unnumbered report is written after a 0 id byte.
                let mut bytes = vec![0; o.length + usize::from(o.id == 0)];
                bytes[0] = o.id;
                Report {
                    bytes,
                    dirty: false,
                }
            })
            .collect();
        let mut places = Vec::new();
        let mut lamps = Vec::new();
        for light in &map.lights {
            if let Some(report) = map.outputs.iter().position(|o| o.id == light.report) {
                let byte = light.byte + usize::from(light.report == 0);
                places.push((report, byte, light.bit));
                lamps.push((light.source.as_str(), light.light()));
            }
        }
        Self {
            lamps: Lamps::new(lamps),
            places,
            reports,
        }
    }

    /// One pass at `now_ms`; calls `send` with each whole report that changed, id byte first.
    pub fn update(
        &mut self,
        state: &dyn StateReader,
        now_ms: f64,
        mut send: impl FnMut(&[u8]),
    ) -> usize {
        let (places, reports) = (&self.places, &mut self.reports);
        self.lamps.update(state, now_ms, |lamp, value| {
            let (report, byte, bit) = places[lamp];
            let report = &mut reports[report];
            let value = value.clamp(0, 255) as u8;
            match bit {
                Some(bit) if value != 0 => report.bytes[byte] |= 1 << bit,
                Some(bit) => report.bytes[byte] &= !(1 << bit),
                None => report.bytes[byte] = value,
            }
            report.dirty = true;
        });
        let mut sent = 0;
        for report in self.reports.iter_mut().filter(|r| r.dirty) {
            send(&report.bytes);
            report.dirty = false;
            sent += 1;
        }
        sent
    }
}
