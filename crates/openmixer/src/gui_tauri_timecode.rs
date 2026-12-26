//! The Timecode settings page: edits of the `timecode` preferences and what the page shows.

use om_ui::preferences::{MAX_LTC_CHANNEL, MAX_TIMECODE_LEAD, MAX_TIMECODE_OFFSET_SECONDS};
use om_ui_tauri::{TimecodeChange, TimecodeDeck, TimecodePage, TimecodePort, TimecodeStatusDto};
use openmixer::composition::AppComposition;
use openmixer::timecode_service::TimecodeStatus;

/// Applies one edit to the preferences and the running service; true when something changed.
pub fn edit_timecode(app: &mut AppComposition, change: TimecodeChange) -> Result<bool, String> {
    let offset_track = match change {
        TimecodeChange::Offset { deck, .. } => Some(
            deck.checked_sub(1)
                .and_then(|deck| app.deck_tracks.get(deck))
                .and_then(|track| track.id)
                .ok_or("Load a library track on that deck first.")?,
        ),
        _ => None,
    };
    let prefs = &mut app.prefs.timecode;
    let before = prefs.clone();
    match change {
        TimecodeChange::MtcEnable { value } => prefs.mtc_enabled = value,
        TimecodeChange::MidiPort { value } => prefs.midi_port = value,
        TimecodeChange::LtcEnable { value } => prefs.ltc_enabled = value,
        TimecodeChange::LtcChannel { value } => {
            prefs.ltc_channel = u16::try_from(value)
                .ok()
                .filter(|&c| c <= MAX_LTC_CHANNEL)
                .ok_or("That output channel does not exist.")?;
        }
        TimecodeChange::LtcLevel { value } => prefs.ltc_level = value.min(100) as u8,
        TimecodeChange::Rate { value } => prefs.rate = value,
        TimecodeChange::Lead { value } => {
            prefs.lead = u8::try_from(value)
                .ok()
                .filter(|&d| d <= MAX_TIMECODE_LEAD)
                .ok_or("That deck does not exist.")?;
        }
        TimecodeChange::Offset { value, .. } => {
            let stored = offset_track.is_some_and(|track| prefs.set_offset(track, value));
            if !stored {
                return Err("The offset must be within 24 hours.".into());
            }
        }
    }
    let changed = *prefs != before;
    if changed {
        app.timecode.set_prefs(&app.prefs.timecode);
    }
    Ok(changed)
}

pub fn timecode_page(app: &AppComposition, decks: usize) -> TimecodePage {
    let prefs = &app.prefs.timecode;
    let decks = (0..decks)
        .map(|deck| {
            let track = app.deck_tracks.get(deck);
            let id = track.as_ref().and_then(|t| t.id);
            TimecodeDeck {
                deck: deck + 1,
                title: track
                    .filter(|_| id.is_some())
                    .map_or_else(String::new, |t| t.title),
                offset_seconds: id.map_or(0.0, |id| prefs.offset(id)),
            }
        })
        .collect();
    TimecodePage {
        mtc_enabled: prefs.mtc_enabled,
        midi_port: prefs.midi_port.clone(),
        ports: app
            .timecode
            .midi_outputs()
            .into_iter()
            .map(|port| TimecodePort {
                id: port.id,
                name: port.name,
            })
            .collect(),
        ltc_enabled: prefs.ltc_enabled,
        ltc_channel: prefs.ltc_channel,
        max_ltc_channel: u16::try_from(app.timecode.device_channels())
            .unwrap_or(0)
            .min(MAX_LTC_CHANNEL),
        ltc_level: prefs.ltc_level,
        rate: prefs.rate,
        rates: om_timecode::FrameRate::ALL.to_vec(),
        lead: prefs.lead,
        decks,
        max_offset_seconds: MAX_TIMECODE_OFFSET_SECONDS,
        status: timecode_status_dto(app.timecode.status()),
    }
}

pub fn timecode_status_dto(status: TimecodeStatus) -> TimecodeStatusDto {
    TimecodeStatusDto {
        lead: status.lead,
        time: status.time,
        running: status.running,
        mtc_error: status.mtc_error,
        ltc_problem: status.ltc_problem,
    }
}
