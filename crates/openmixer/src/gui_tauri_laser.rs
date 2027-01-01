//! The Laser settings page: edits of the `laser` preferences, arming and what the page shows.

use om_ui_tauri::{LaserChange, LaserPage, LaserPhaseDto, LaserStatusDto};
use openmixer::composition::AppComposition;
use openmixer::laser_service::{LaserPhase, LaserStatus};

/// Applies one edit or action; true when the preferences changed.
pub fn edit_laser(app: &mut AppComposition, change: LaserChange) -> Result<bool, String> {
    let prefs = &mut app.prefs.laser;
    let before = prefs.clone();
    match change {
        LaserChange::Enable { value } => prefs.enabled = value,
        LaserChange::Protocol { value } => prefs.protocol = value,
        LaserChange::Host { value } => prefs.host = value.trim().to_owned(),
        LaserChange::Pattern { value } => prefs.pattern = value,
        LaserChange::Color { value } => {
            prefs.color = parse_color(&value).ok_or("The colour must be #rrggbb.")?;
        }
        LaserChange::Brightness { value } => prefs.brightness = value.min(100) as u8,
        LaserChange::Size { value } => prefs.size = value.min(100) as u8,
        LaserChange::MinHeight { value } => prefs.min_height = value.clamp(-100, 100) as i8,
        LaserChange::Arm { confirmed } => app.laser.arm(confirmed)?,
        LaserChange::Disarm => {
            app.laser.disarm();
        }
    }
    let changed = app.prefs.laser != before;
    if changed {
        app.laser.set_prefs(&app.prefs.laser);
    }
    Ok(changed)
}

fn parse_color(text: &str) -> Option<[u8; 3]> {
    let hex = text.strip_prefix('#').filter(|h| h.len() == 6)?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let n = u32::from_str_radix(hex, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

pub fn laser_page(app: &AppComposition) -> LaserPage {
    let prefs = &app.prefs.laser;
    let [r, g, b] = prefs.color;
    LaserPage {
        enabled: prefs.enabled,
        protocol: prefs.protocol,
        host: prefs.host.clone(),
        pattern: prefs.pattern,
        patterns: om_laser::Pattern::ALL.to_vec(),
        color: format!("#{r:02x}{g:02x}{b:02x}"),
        brightness: prefs.brightness,
        size: prefs.size,
        min_visible_size: (om_laser::MIN_VISIBLE_SIZE * 100.0).round() as u8,
        min_height: prefs.min_height,
        status: laser_status_dto(app.laser.status()),
    }
}

pub fn laser_status_dto(status: LaserStatus) -> LaserStatusDto {
    LaserStatusDto {
        phase: match status.phase {
            LaserPhase::Disarmed => LaserPhaseDto::Disarmed,
            LaserPhase::Connecting => LaserPhaseDto::Connecting,
            LaserPhase::Armed => LaserPhaseDto::Armed,
            LaserPhase::Fault => LaserPhaseDto::Fault,
        },
        error: status.error,
    }
}
