//! Controller feedback: evaluates the map's output rules against engine state and sends a note or
//! CC only when its value changes. Blinking rules change on a half-period clock. Control thread only; reads state through a [`StateReader`],
//! never touches the audio thread.

use crate::mapping::Lamps;
use crate::midi::mapper::MidiMapper;
use crate::midi::output_router::MidiOutputSink;
use crate::midi::output_rule::OutputRule;
use om_core::StateReader;
use std::sync::Arc;
use std::time::Instant;

/// Milliseconds on a monotonic clock.
pub type Clock = Box<dyn Fn() -> f64 + Send>;

pub struct MidiFeedback {
    state: Arc<dyn StateReader>,
    mapper: Arc<MidiMapper>,
    clock: Clock,
    sink: Option<Arc<dyn MidiOutputSink>>,
    seen_generation: Option<u64>,
    rules: Vec<OutputRule>,
    lamps: Lamps,
}

/// The system clock, in milliseconds from when it was created.
pub fn system_clock() -> Clock {
    let start = Instant::now();
    Box::new(move || start.elapsed().as_secs_f64() * 1000.0)
}

impl MidiFeedback {
    /// `clock` defaults to [`system_clock`]; tests inject their own.
    pub fn new(state: Arc<dyn StateReader>, mapper: Arc<MidiMapper>, clock: Option<Clock>) -> Self {
        Self {
            state,
            mapper,
            clock: clock.unwrap_or_else(system_clock),
            sink: None,
            seen_generation: None,
            rules: Vec::new(),
            lamps: Lamps::default(),
        }
    }

    /// `None` stops sending. A new sink gets every LED re-sent on the next update.
    pub fn set_sink(&mut self, sink: Option<Arc<dyn MidiOutputSink>>) {
        self.sink = sink;
        self.resend();
    }

    /// Forgets what was sent: the next update re-sends every LED (controller reconnected).
    pub fn resend(&mut self) {
        self.lamps.resend();
    }

    /// One evaluation pass at the clock's current time. Returns how many messages were sent.
    pub fn update(&mut self) -> usize {
        let Some(sink) = self.sink.clone() else {
            return 0;
        };
        if self.seen_generation != Some(self.mapper.generation()) {
            self.reload_rules();
        }
        let now = (self.clock)();
        let rules = &self.rules;
        self.lamps.update(self.state.as_ref(), now, |i, value| {
            sink.send(&rules[i].to_message(value));
        })
    }

    /// A map load or edit changes the rules: take the new set and light everything again.
    fn reload_rules(&mut self) {
        self.seen_generation = Some(self.mapper.generation());
        self.rules = self.mapper.outputs();
        self.lamps = Lamps::new(self.rules.iter().map(|r| (r.source.as_str(), r.light())));
    }
}
