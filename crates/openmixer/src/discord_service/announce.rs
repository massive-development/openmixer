//! "Now playing" text from the connector's `/state` JSON. Pure: no I/O.

use serde_json::Value;
use std::collections::HashMap;

/// Discord's message limit, in characters.
const MAX_CHARS: usize = 2000;
/// Room for one title or artist; long tags must not push the rest out.
const MAX_FIELD_CHARS: usize = 300;

/// The last track announced for each deck.
#[derive(Debug, Default)]
pub struct Announced(HashMap<String, String>);

/// The message for the first playing deck whose track was not announced yet; it counts as
/// announced from now on. Another deck that changed at the same moment comes on the next call.
pub fn announcement(announced: &mut Announced, state: &Value) -> Option<String> {
    let decks = state.get("decks")?.as_array()?;
    decks.iter().find_map(|deck| announce_deck(announced, deck))
}

fn announce_deck(announced: &mut Announced, deck: &Value) -> Option<String> {
    if deck.get("state")?.as_str()? != "playing" {
        return None;
    }
    let name = deck.get("deck")?.as_str()?;
    let track = deck.get("track")?;
    let title = field(track, "title");
    let artist = field(track, "artist");
    if title.is_empty() && artist.is_empty() {
        return None;
    }
    let key = match track.get("id").and_then(Value::as_i64) {
        Some(id) => id.to_string(),
        None => format!("{title}\u{1f}{artist}"),
    };
    if announced.0.get(name) == Some(&key) {
        return None;
    }
    announced.0.insert(name.to_owned(), key);
    Some(message(name, &title, &artist, tempo(deck)))
}

fn message(deck: &str, title: &str, artist: &str, bpm: Option<f64>) -> String {
    let title = if title.is_empty() {
        "Unknown title".to_owned()
    } else {
        escape(title)
    };
    let mut text = format!("Now playing on deck {}: {title}", escape(deck));
    if !artist.is_empty() {
        text.push_str(" — ");
        text.push_str(&escape(artist));
    }
    if let Some(bpm) = bpm {
        text.push_str(&format!(" ({bpm:.0} BPM)"));
    }
    text.chars().take(MAX_CHARS).collect()
}

/// The heard tempo, else the track's own.
fn tempo(deck: &Value) -> Option<f64> {
    ["effectiveBpm", "bpm"]
        .iter()
        .find_map(|key| deck.get(key).and_then(Value::as_f64))
        .filter(|bpm| *bpm > 0.0)
}

/// A tag as one trimmed line of limited length.
fn field(track: &Value, key: &str) -> String {
    let text = track.get(key).and_then(Value::as_str).unwrap_or_default();
    let line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    line.trim().chars().take(MAX_FIELD_CHARS).collect()
}

/// Tags are untrusted: stop them from becoming markdown, masked links or mentions.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '*' | '_' | '~' | '`' | '|' | '>' | '<' | '[' | ']' | '(' | ')' | '#'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn deck(name: &str, state: &str, id: i64, title: &str) -> Value {
        json!({
            "deck": name, "state": state, "bpm": 120.0, "effectiveBpm": 123.6,
            "track": { "id": id, "title": title, "artist": "Artist" },
        })
    }

    #[test]
    fn a_new_playing_track_is_announced_once() {
        let mut seen = Announced::default();
        let paused = json!({ "decks": [deck("A", "paused", 1, "One")] });
        assert_eq!(announcement(&mut seen, &paused), None);
        let playing = json!({ "decks": [deck("A", "playing", 1, "One")] });
        assert_eq!(
            announcement(&mut seen, &playing).as_deref(),
            Some("Now playing on deck A: One — Artist (124 BPM)")
        );
        assert_eq!(announcement(&mut seen, &playing), None);
        assert_eq!(announcement(&mut seen, &paused), None);
        assert_eq!(announcement(&mut seen, &playing), None);
        let next = json!({ "decks": [deck("A", "playing", 2, "Two")] });
        assert!(announcement(&mut seen, &next).unwrap().contains("Two"));
    }

    #[test]
    fn two_decks_changing_at_once_are_announced_in_turn() {
        let mut seen = Announced::default();
        let both = json!({ "decks": [
            deck("A", "playing", 1, "One"),
            deck("B", "playing", 2, "Two"),
        ] });
        assert!(announcement(&mut seen, &both).unwrap().contains("deck A"));
        assert!(announcement(&mut seen, &both).unwrap().contains("deck B"));
        assert_eq!(announcement(&mut seen, &both), None);
    }

    #[test]
    fn tags_are_escaped_and_cut_to_the_limit() {
        let mut seen = Announced::default();
        let title = format!("[x](http://evil) **<@1>**\n{}", "é".repeat(5_000));
        let state = json!({ "decks": [deck("A", "playing", 1, &title)] });
        let text = announcement(&mut seen, &state).unwrap();
        assert!(
            text.contains(r"\[x\]\(http://evil\) \*\*\<@1\>\*\* é"),
            "{text}"
        );
        assert!(!text.contains('\n'));
        assert!(text.chars().count() <= MAX_CHARS);
    }

    #[test]
    fn missing_or_odd_data_says_nothing() {
        let mut seen = Announced::default();
        for state in [
            json!({}),
            json!({ "decks": 3 }),
            json!({ "decks": [{ "deck": "A", "state": "playing", "track": null }] }),
            json!({ "decks": [{ "deck": "A", "state": "playing",
                "track": { "title": " ", "artist": "" } }] }),
        ] {
            assert_eq!(announcement(&mut seen, &state), None, "{state}");
        }
        let untagged = json!({ "decks": [{ "deck": "A", "state": "playing",
            "track": { "title": "", "artist": "Solo" } }] });
        assert_eq!(
            announcement(&mut seen, &untagged).as_deref(),
            Some("Now playing on deck A: Unknown title — Solo")
        );
    }
}
