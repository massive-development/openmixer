//! The app's `tracing` output: one line per event on stderr, so library warnings (a compute device
//! falling back to CPU, live stems unavailable, a tier stepping down) are seen. A small subscriber
//! of its own instead of a new dependency; spans are not tracked.
//!
//! [`LOG_ENV`] (`OPENMIXER_LOG`) sets the most detailed level shown: `error`, `warn`, `info`
//! (default), `debug` or `trace`. The audio thread never logs (`AGENTS.md`).

use std::fmt::Write as _;
use std::io::Write as _;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

/// Environment variable with the most detailed level to show.
pub const LOG_ENV: &str = "OPENMIXER_LOG";

/// Writes events at `max` and above to stderr.
pub struct StderrLog {
    max: Level,
}

impl StderrLog {
    pub fn new(max: Level) -> Self {
        Self { max }
    }
}

/// The level in `value`; `info` when unset or unknown.
pub fn level_from(value: Option<&str>) -> Level {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("error") => Level::ERROR,
        Some("warn") => Level::WARN,
        Some("debug") => Level::DEBUG,
        Some("trace") => Level::TRACE,
        _ => Level::INFO,
    }
}

/// Installs [`StderrLog`] as the global subscriber. Returns false when one was already installed
/// (the existing one stays).
pub fn install() -> bool {
    let level = level_from(std::env::var(LOG_ENV).ok().as_deref());
    tracing::subscriber::set_global_default(StderrLog::new(level)).is_ok()
}

/// One event as a line: `openmixer: WARN om_stems::device: message key=value ...`.
pub fn format_event(event: &Event<'_>) -> String {
    let mut fields = Fields::default();
    event.record(&mut fields);
    let meta = event.metadata();
    let mut line = format!(
        "openmixer: {} {}: {}",
        meta.level(),
        meta.target(),
        fields.message
    );
    line.push_str(&fields.rest);
    line
}

#[derive(Default)]
struct Fields {
    message: String,
    rest: String,
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        } else {
            let _ = write!(self.rest, " {}={value}", field.name());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.message, "{value:?}");
        } else {
            let _ = write!(self.rest, " {}={value:?}", field.name());
        }
    }
}

impl Subscriber for StderrLog {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= &self.max
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let _ = writeln!(std::io::stderr().lock(), "{}", format_event(event));
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Formats events into a list instead of stderr.
    struct Collect(Arc<Mutex<Vec<String>>>, StderrLog);

    impl Subscriber for Collect {
        fn enabled(&self, metadata: &Metadata<'_>) -> bool {
            self.1.enabled(metadata)
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, event: &Event<'_>) {
            self.0.lock().expect("lines").push(format_event(event));
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }

    #[test]
    fn levels_parse_with_info_as_the_default() {
        assert_eq!(level_from(None), Level::INFO);
        assert_eq!(level_from(Some(" WARN ")), Level::WARN);
        assert_eq!(level_from(Some("trace")), Level::TRACE);
        assert_eq!(level_from(Some("loud")), Level::INFO);
    }

    #[test]
    fn a_warning_is_one_line_with_its_fields_and_debug_is_filtered() {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sub = Collect(Arc::clone(&lines), StderrLog::new(Level::INFO));
        tracing::subscriber::with_default(sub, || {
            tracing::warn!(
                requested = "cuda",
                fallback = "cpu",
                "device unavailable, using CPU"
            );
            tracing::debug!("not shown");
        });
        let lines = lines.lock().expect("lines");
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("openmixer: WARN "), "{}", lines[0]);
        assert!(
            lines[0].contains("device unavailable, using CPU requested=cuda fallback=cpu"),
            "{}",
            lines[0]
        );
    }
}
