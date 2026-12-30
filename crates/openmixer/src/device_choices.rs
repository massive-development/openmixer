//! The device list as the Audio page offers it: an id to pick each entry by, and labels that tell
//! devices of one name apart.

use om_audio::{match_device, OutputDeviceInfo};
use om_ui::settings::DeviceChoice;

/// What picks `device` on the page: its id, or its name where the host gives none.
pub fn key(device: &OutputDeviceInfo) -> &str {
    if device.id.is_empty() {
        &device.name
    } else {
        &device.id
    }
}

/// The listed device an id (when there is one) and a name mean.
pub fn find<'a>(
    listing: &'a [OutputDeviceInfo],
    id: Option<&str>,
    name: &str,
) -> Option<&'a OutputDeviceInfo> {
    let listed: Vec<(&str, &str)> = listing.iter().map(|d| (&*d.id, &*d.name)).collect();
    match_device(&listed, id, name).map(|index| &listing[index])
}

pub fn choices(listing: &[OutputDeviceInfo]) -> Vec<DeviceChoice> {
    listing
        .iter()
        .enumerate()
        .map(|(index, device)| DeviceChoice {
            id: key(device).to_owned(),
            label: label(listing, index),
        })
        .collect()
}

/// The name; a repeated one gets ALSA's short address (`hw:0,0`), elsewhere its number.
fn label(listing: &[OutputDeviceInfo], index: usize) -> String {
    let device = &listing[index];
    let same = |d: &&OutputDeviceInfo| d.name == device.name;
    if listing.iter().filter(same).count() < 2 {
        return device.name.clone();
    }
    match device.id.strip_prefix("alsa:") {
        Some(pcm) => {
            let short = pcm.replace("CARD=", "").replace("DEV=", "");
            format!("{} ({short})", device.name)
        }
        None => {
            let number = listing[..index].iter().filter(same).count() + 1;
            format!("{} ({number})", device.name)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str, name: &str) -> OutputDeviceInfo {
        OutputDeviceInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            channels: 2,
            default_sample_rate: 48_000,
            sample_rates: Vec::new(),
            buffer_sizes: Vec::new(),
        }
    }

    #[test]
    fn only_repeated_names_are_marked() {
        let listing = [
            device("alsa:hw:CARD=1,DEV=0", "DJ"),
            device("alsa:front:CARD=DJ,DEV=0", "DJ"),
            device("alsa:default", "Default"),
            device("wasapi:{a}", "Speakers"),
            device("wasapi:{b}", "Speakers"),
        ];
        let labels: Vec<String> = choices(&listing).into_iter().map(|c| c.label).collect();
        assert_eq!(
            labels,
            [
                "DJ (hw:1,0)",
                "DJ (front:DJ,0)",
                "Default",
                "Speakers (1)",
                "Speakers (2)"
            ]
        );
    }
}
