//! Which plugin sits in which insert slot. Kept beside, not inside, [`super::PluginPrefs`]: a change
//! here moves one stage and must not reload the plugin folder.

use serde_json::{Map, Value};

/// Strips a stored slot may name; the mixer has far fewer.
const MAX_CHANNEL: u64 = 15;

/// One plugin in the slot of a channel strip, or of the master bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSlot {
    /// The strip, `None` for the master bus.
    pub channel: Option<usize>,
    /// The plugin's id.
    pub plugin: String,
    pub bypass: bool,
}

/// The stored slots; an entry that makes no sense is dropped, and the first one wins a slot.
pub(super) fn read(value: Option<&Value>) -> Vec<PluginSlot> {
    let mut slots: Vec<PluginSlot> = Vec::new();
    for entry in value.and_then(Value::as_array).into_iter().flatten() {
        let channel = match entry.get("channel") {
            None | Some(Value::Null) => None,
            Some(v) => match v.as_u64().filter(|n| *n <= MAX_CHANNEL) {
                Some(n) => Some(n as usize),
                None => continue,
            },
        };
        let plugin = entry.get("plugin").and_then(Value::as_str).unwrap_or("");
        if plugin.is_empty() || slots.iter().any(|s| s.channel == channel) {
            continue;
        }
        slots.push(PluginSlot {
            channel,
            plugin: plugin.to_owned(),
            bypass: entry.get("bypass").and_then(Value::as_bool) == Some(true),
        });
    }
    slots
}

pub(super) fn write(slots: &[PluginSlot]) -> Value {
    let entry = |s: &PluginSlot| {
        let mut map = Map::new();
        if let Some(channel) = s.channel {
            map.insert("channel".into(), channel.into());
        }
        map.insert("plugin".into(), s.plugin.clone().into());
        map.insert("bypass".into(), s.bypass.into());
        Value::Object(map)
    };
    Value::Array(slots.iter().map(entry).collect())
}

#[cfg(test)]
mod tests {
    use super::super::{Preferences, PREFERENCES_VERSION};
    use super::*;

    fn slot(channel: Option<usize>, plugin: &str, bypass: bool) -> PluginSlot {
        PluginSlot {
            channel,
            plugin: plugin.into(),
            bypass,
        }
    }

    #[test]
    fn slots_survive_a_save_and_bad_entries_are_dropped() {
        let prefs = Preferences {
            plugin_slots: vec![slot(None, "a.gain", false), slot(Some(1), "b.verb", true)],
            ..Preferences::default()
        };
        let back = Preferences::from_json(&prefs.to_json()).expect("reads");
        assert_eq!(back.plugin_slots, prefs.plugin_slots);

        let odd = format!(
            r#"{{"version":{PREFERENCES_VERSION},"plugins":{{"slots":[
                {{"plugin":""}}, {{"channel":-1,"plugin":"x"}}, {{"channel":99,"plugin":"x"}},
                7, {{"channel":0,"plugin":"first","bypass":"yes"}},
                {{"channel":0,"plugin":"second"}}]}}}}"#
        );
        let read = Preferences::from_json(&odd).expect("reads");
        assert_eq!(read.plugin_slots, [slot(Some(0), "first", false)]);
    }

    #[test]
    fn a_file_from_before_slots_has_none() {
        let old = Preferences::from_json(r#"{"version":15,"plugins":{"folder":"/p"}}"#);
        assert!(old.expect("reads").plugin_slots.is_empty());
    }
}
