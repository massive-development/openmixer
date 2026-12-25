//! Turns successive states into change events, per subscriber.

use crate::state::MixerView;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Least time between two events about the same thing; changes in between are merged.
const MIN_GAP: Duration = Duration::from_millis(200);

/// One thing that can change: its event type, the data sent and the part that counts as a change.
struct Topic {
    kind: &'static str,
    id: char,
    identity: Value,
    data: Value,
}

pub(crate) struct Event {
    pub kind: &'static str,
    pub data: Value,
}

struct Seen {
    identity: Value,
    sent: Option<Instant>,
}

/// What one subscriber has been told so far.
pub(crate) struct Tracker {
    seen: HashMap<(&'static str, char), Seen>,
}

impl Tracker {
    /// `view` is what the subscriber's `hello` carried.
    pub fn new(view: &MixerView) -> Self {
        let seen = topics(view).into_iter().map(|t| {
            let seen = Seen {
                identity: t.identity,
                sent: None,
            };
            ((t.kind, t.id), seen)
        });
        Self {
            seen: seen.collect(),
        }
    }

    pub fn changes(&mut self, view: &MixerView, now: Instant) -> Vec<Event> {
        topics(view)
            .into_iter()
            .filter_map(|t| self.accept(t, now))
            .collect()
    }

    fn accept(&mut self, topic: Topic, now: Instant) -> Option<Event> {
        let key = (topic.kind, topic.id);
        if let Some(seen) = self.seen.get(&key) {
            let too_soon = seen.sent.is_some_and(|at| now - at < MIN_GAP);
            if seen.identity == topic.identity || too_soon {
                return None;
            }
        }
        let seen = Seen {
            identity: topic.identity,
            sent: Some(now),
        };
        self.seen.insert(key, seen);
        Some(Event {
            kind: topic.kind,
            data: topic.data,
        })
    }
}

fn topics(view: &MixerView) -> Vec<Topic> {
    let mut topics: Vec<Topic> = view
        .decks
        .iter()
        .map(|d| {
            let data = json!(d);
            // Moving on their own, or (rate) already covered by the rounded tempo.
            let identity = without(
                &data,
                &["positionSec", "effectiveRate", "beat", "bar", "beatInBar"],
            );
            topic("deck", d.deck, identity, data)
        })
        .collect();
    let mix = json!(view.mix);
    topics.push(topic("mix", ' ', mix.clone(), mix));
    let broadcast = json!(view.broadcast);
    topics.push(topic("broadcast", ' ', broadcast.clone(), broadcast));
    let recording = json!(view.recording);
    let identity = without(&recording, &["elapsedSec"]);
    topics.push(topic("recording", ' ', identity, recording));
    topics
}

fn topic(kind: &'static str, id: char, identity: Value, data: Value) -> Topic {
    Topic {
        kind,
        id,
        identity,
        data,
    }
}

fn without(value: &Value, keys: &[&str]) -> Value {
    let mut value = value.clone();
    if let Some(object) = value.as_object_mut() {
        for key in keys {
            object.remove(*key);
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests::source;

    fn kinds(events: &[Event]) -> Vec<&str> {
        events.iter().map(|e| e.kind).collect()
    }

    #[test]
    fn position_and_elapsed_ticks_are_not_events() {
        let mut source = source();
        let mut tracker = Tracker::new(&MixerView::from(&source));
        source.engine.decks[0].position_frames += 4_800;
        if let Some(beat) = source.tracks[0].as_mut().and_then(|t| t.beat.as_mut()) {
            beat.beat += 1.0;
        }
        source.engine.record.elapsed_s += 0.5;
        let view = MixerView::from(&source);
        assert!(tracker.changes(&view, Instant::now()).is_empty());
    }

    #[test]
    fn each_kind_of_change_is_reported_once() {
        let mut source = source();
        let mut tracker = Tracker::new(&MixerView::from(&source));
        source.engine.decks[0].playing = false;
        source.engine.mixer.crossfader = 0.5;
        source.engine.broadcast.live = true;
        source.engine.record.recording = true;
        let view = MixerView::from(&source);
        let now = Instant::now();
        let events = tracker.changes(&view, now);
        assert_eq!(kinds(&events), ["deck", "mix", "broadcast", "recording"]);
        assert_eq!(events[0].data["deck"], "A");
        assert!(tracker.changes(&view, now + MIN_GAP).is_empty());
    }

    #[test]
    fn quick_changes_are_merged_into_the_latest_value() {
        let mut source = source();
        let mut tracker = Tracker::new(&MixerView::from(&source));
        let start = Instant::now();
        let mut at = |fader: f32, ms: u64| {
            source.engine.mixer.crossfader = fader;
            let view = MixerView::from(&source);
            tracker.changes(&view, start + Duration::from_millis(ms))
        };
        assert_eq!(at(0.1, 0).len(), 1);
        assert!(at(0.2, 50).is_empty());
        assert!(at(0.3, 100).is_empty());
        assert_eq!(at(0.3, 200)[0].data["crossfader"], 0.3);
    }
}
