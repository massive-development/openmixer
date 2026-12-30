//! System desktop notifications: a mix recording that stops, a stem preparation queue that empties
//! and a live broadcast that drops or fails. The control thread watches them,
//! turns each transition into one concise notice, and hands it over a bounded channel to the
//! worker thread ([`NOTIFY_THREAD`]); the OS call (`notify-rust` on Linux, Windows and macOS) runs
//! there so a slow or missing desktop notification service never blocks the control loop. Starting
//! the worker and delivery are fail-soft: without a notification service the warning is logged and
//! the app keeps running. `--smoke`, `--ui-bench`, `--ui-drive-out` and demo runs disable
//! notifications from the binary, and tests inject a fake backend.

use notify_rust::Notification as DesktopNotification;
use om_core::jobs::JobStatus;
use om_core::{BroadcastSnapshot, RecordSnapshot};
use om_engine::{RecordState, RecordStatus};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread;

/// Name of the worker thread that owns the OS notification backend.
pub(crate) const NOTIFY_THREAD: &str = "om-ui-notify";
/// Notices waiting for the worker; two jobs finishing at once never overflow it.
const NOTICE_QUEUE: usize = 16;

/// One OS notification: the bold summary line and its detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Notice {
    pub(crate) title: String,
    pub(crate) body: String,
}

impl Notice {
    fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
        }
    }
}

/// The OS call behind a notification; a fake captures notices in tests.
pub(crate) trait NotificationBackend: Send + Sync {
    fn show(&self, notice: &Notice) -> Result<(), String>;
}

/// The real desktop backend: notify-rust uses the session bus on Linux, WinRT toasts on Windows
/// and Notification Center on macOS.
struct SystemBackend;

impl NotificationBackend for SystemBackend {
    fn show(&self, notice: &Notice) -> Result<(), String> {
        let mut notification = DesktopNotification::new();
        notification
            .appname("OpenMixer")
            .summary(&notice.title)
            .body(&notice.body);
        #[cfg(target_os = "windows")]
        notification.app_id("dev.openmixer.app");
        notification
            .show()
            .map(drop)
            .map_err(|error| error.to_string())
    }
}

/// Tells the user why a second copy of the app did not start.
pub fn notify_already_running() {
    let mut notification = DesktopNotification::new();
    notification
        .appname("OpenMixer")
        .summary("OpenMixer is already running")
        .body("Close the open window before starting another copy.");
    #[cfg(target_os = "windows")]
    notification.app_id("dev.openmixer.app");
    let _ = notification.show();
}

/// The handle the control thread keeps: a bounded queue to the notification worker, or none when
/// notifications are disabled or the worker could not start.
pub(crate) struct Notifier {
    tx: Option<SyncSender<Notice>>,
}

impl Notifier {
    /// Does nothing; used for smoke, bench and drive runs and tests that do not test notices.
    pub(crate) fn disabled() -> Self {
        Self { tx: None }
    }

    /// Sends to the desktop notification service on [`NOTIFY_THREAD`].
    pub(crate) fn system() -> Self {
        Self::with_backend(Box::new(SystemBackend))
    }

    /// Sends to an injected backend on [`NOTIFY_THREAD`]; the worker is detached and exits when
    /// the notifier is dropped.
    pub(crate) fn with_backend(backend: Box<dyn NotificationBackend>) -> Self {
        let (tx, rx) = mpsc::sync_channel(NOTICE_QUEUE);
        let spawned = thread::Builder::new()
            .name(NOTIFY_THREAD.into())
            .spawn(move || deliver(backend, rx));
        match spawned {
            Ok(_) => Self { tx: Some(tx) },
            Err(error) => {
                tracing::warn!(%error, "notification worker not started");
                Self::disabled()
            }
        }
    }

    /// Queues `notice` without blocking; a full queue drops it and logs at debug.
    pub(crate) fn notify(&self, notice: Notice) {
        let Some(tx) = &self.tx else {
            return;
        };
        if let Err(error) = tx.try_send(notice) {
            match error {
                TrySendError::Full(_) => {
                    tracing::debug!("desktop notification queue full; notice dropped")
                }
                TrySendError::Disconnected(_) => {
                    tracing::debug!("notification worker is gone; notice dropped")
                }
            }
        }
    }
}

fn deliver(backend: Box<dyn NotificationBackend>, rx: Receiver<Notice>) {
    let mut warned = false;
    while let Ok(notice) = rx.recv() {
        if let Err(error) = backend.show(&notice) {
            if warned {
                tracing::debug!(%error, "desktop notification not delivered");
            } else {
                warned = true;
                tracing::warn!(%error, "desktop notification not delivered");
            }
        }
    }
}

/// What the control thread remembers between ticks so one transition sends one notice.
#[derive(Debug, Default)]
pub(crate) struct FinishedWatcher {
    recording: bool,
    failure_announced: bool,
    stemming: bool,
    finished_stems: Vec<JobStatus>,
    dropped_announced: bool,
    failed_announced: bool,
    silence_announced: bool,
}

impl FinishedWatcher {
    /// True once when a recording that was running stops or when the recorder is in its error
    /// state, even if the writer failed before a tick saw `recording == true`. Startup idle and
    /// stopping idle do not count. A normal start-and-stop entirely between two ticks leaves the
    /// recorder idle, which is indistinguishable from idle here.
    pub(crate) fn recording_finished(&mut self, snapshot: &RecordSnapshot) -> bool {
        if snapshot.recording {
            self.recording = true;
            self.failure_announced = false;
            return false;
        }
        if snapshot.failed {
            self.recording = false;
            if self.failure_announced {
                return false;
            }
            self.failure_announced = true;
            return true;
        }
        self.failure_announced = false;
        let stopped = self.recording;
        self.recording = false;
        stopped
    }

    /// Some notice once when the broadcast loses its connection and once when it gives up.
    /// `error` is asked only when there is something to say.
    pub(crate) fn broadcast_trouble(
        &mut self,
        snapshot: &BroadcastSnapshot,
        error: impl FnOnce() -> Option<String>,
    ) -> Option<Notice> {
        let dropped = snapshot.reconnecting && !self.dropped_announced;
        let silent = snapshot.no_audio && !self.silence_announced;
        self.silence_announced = snapshot.no_audio;
        let failed = snapshot.failed && !self.failed_announced;
        // Back on air or stopped: the next trouble is news again.
        self.dropped_announced = snapshot.reconnecting;
        self.failed_announced = snapshot.failed;
        if failed {
            let body = error().unwrap_or_else(|| "The stream to the server ended.".to_owned());
            return Some(Notice::new("Broadcast failed", body));
        }
        if dropped {
            return Some(Notice::new(
                "Broadcast connection lost",
                "Reconnecting to the server. The audience hears nothing until it is back.",
            ));
        }
        silent.then(|| {
            Notice::new(
                "Broadcast has no audio",
                "The mixer is sending nothing, so the audience hears silence. Check the audio device.",
            )
        })
    }

    /// Some notice once when a stem batch has no jobs in flight left, from the final statuses
    /// collected while it ran. A batch whose jobs finished between ticks is also reported. An
    /// empty queue at startup and a batch whose jobs were all cancelled send nothing.
    pub(crate) fn stems_finished(
        &mut self,
        in_flight: usize,
        finished: impl IntoIterator<Item = JobStatus>,
    ) -> Option<Notice> {
        self.finished_stems.extend(finished);
        let emptied = self.stemming && in_flight == 0;
        let between_ticks = !self.stemming && in_flight == 0 && !self.finished_stems.is_empty();
        self.stemming = in_flight > 0;
        if emptied || between_ticks {
            return stem_notice(&std::mem::take(&mut self.finished_stems));
        }
        None
    }
}

/// The notice for a recording that just stopped: the saved file, or why the writer stopped.
pub(crate) fn recording_notice(status: &RecordStatus) -> Notice {
    if let Some(error) = status.error.as_deref() {
        return Notice::new("Recording stopped", error);
    }
    if status.state == RecordState::Error {
        return Notice::new("Recording stopped", "The recording could not be saved.");
    }
    Notice::new("Recording saved", saved_body(status))
}

/// A split recording's `file` is only its newest part, so name the part count and folder instead.
fn saved_body(status: &RecordStatus) -> String {
    let Some(path) = &status.file else {
        return "The recording is finished.".to_owned();
    };
    if status.parts <= 1 {
        return format!("Saved to {}", path.display());
    }
    match path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
    {
        Some(folder) => format!("Saved {} parts in {}", status.parts, folder.display()),
        None => format!("Saved {} parts (latest {}).", status.parts, path.display()),
    }
}

fn stem_notice(statuses: &[JobStatus]) -> Option<Notice> {
    let done = statuses
        .iter()
        .filter(|status| **status == JobStatus::Done)
        .count();
    let failed = statuses
        .iter()
        .filter(|status| **status == JobStatus::Failed)
        .count();
    if done == 0 && failed == 0 {
        return None;
    }
    if failed == 0 {
        let body = if done == 1 {
            "Stem separation finished.".to_owned()
        } else {
            format!("Stem separation finished for {done} tracks.")
        };
        return Some(Notice::new("Stems ready", body));
    }
    if done == 0 {
        let body = if failed == 1 {
            "Stem separation failed for 1 track.".to_owned()
        } else {
            format!("Stem separation failed for {failed} tracks.")
        };
        return Some(Notice::new("Stem preparation failed", body));
    }
    Some(Notice::new(
        "Stem preparation finished",
        format!("{done} ready, {failed} failed."),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_testing::wait::wait_until;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn recording() -> RecordSnapshot {
        RecordSnapshot {
            recording: true,
            ..Default::default()
        }
    }

    fn saved(path: &str) -> RecordStatus {
        RecordStatus {
            file: Some(PathBuf::from(path)),
            parts: 1,
            elapsed_s: 4.2,
            ..Default::default()
        }
    }

    #[test]
    fn a_recording_stop_notifies_once_and_idle_stops_do_not() {
        let mut watcher = FinishedWatcher::default();
        assert!(!watcher.recording_finished(&RecordSnapshot::default()));
        assert!(!watcher.recording_finished(&recording()));
        assert!(watcher.recording_finished(&RecordSnapshot::default()));
        assert!(!watcher.recording_finished(&RecordSnapshot::default()));
    }

    #[test]
    fn a_fast_failure_between_ticks_is_announced_once_and_resets() {
        let mut watcher = FinishedWatcher::default();
        let failed = RecordSnapshot {
            failed: true,
            ..Default::default()
        };
        assert!(watcher.recording_finished(&failed), "never saw recording");
        assert!(!watcher.recording_finished(&failed), "error state persists");
        assert!(!watcher.recording_finished(&RecordSnapshot::default()));
        assert!(!watcher.recording_finished(&recording()));
        assert!(watcher.recording_finished(&failed));
        assert!(!watcher.recording_finished(&failed));
    }

    #[test]
    fn a_saved_recording_names_the_file_and_a_failure_names_the_reason() {
        let notice = recording_notice(&saved("/tmp/OpenMixer-2026-12-23.wav"));
        assert_eq!(notice.title, "Recording saved");
        assert!(notice.body.contains("/tmp/OpenMixer-2026-12-23.wav"));

        let failed = RecordStatus {
            state: RecordState::Error,
            error: Some("disk full".into()),
            ..saved("/tmp/part.wav")
        };
        let notice = recording_notice(&failed);
        assert_eq!(notice.title, "Recording stopped");
        assert_eq!(notice.body, "disk full");
    }

    #[test]
    fn a_split_recording_names_the_part_count_and_folder() {
        let folder = std::env::temp_dir().join("om-rec");
        let file = folder.join("OpenMixer-2026-12-23-part2.wav");
        let mut status = saved("");
        status.file = Some(file);
        status.parts = 2;
        let notice = recording_notice(&status);
        assert_eq!(notice.title, "Recording saved");
        assert_eq!(
            notice.body,
            format!("Saved 2 parts in {}", folder.display())
        );
    }

    #[test]
    fn a_broadcast_says_when_it_drops_and_when_it_gives_up_once_each() {
        let mut watcher = FinishedWatcher::default();
        let state = |reconnecting, failed| BroadcastSnapshot {
            reconnecting,
            failed,
            ..Default::default()
        };
        let why = || Some("cannot connect".to_owned());
        assert_eq!(watcher.broadcast_trouble(&state(false, false), why), None);
        let silent = BroadcastSnapshot {
            live: true,
            no_audio: true,
            ..BroadcastSnapshot::default()
        };
        let notice = watcher.broadcast_trouble(&silent, why).unwrap();
        assert_eq!(notice.title, "Broadcast has no audio");
        assert_eq!(watcher.broadcast_trouble(&silent, why), None);
        assert_eq!(watcher.broadcast_trouble(&state(false, false), why), None);
        let dropped = watcher.broadcast_trouble(&state(true, false), why);
        assert_eq!(dropped.unwrap().title, "Broadcast connection lost");
        assert_eq!(watcher.broadcast_trouble(&state(true, false), why), None);
        let failed = watcher
            .broadcast_trouble(&state(false, true), why)
            .expect("gave up");
        assert_eq!(
            (failed.title.as_str(), failed.body.as_str()),
            ("Broadcast failed", "cannot connect")
        );
        assert_eq!(watcher.broadcast_trouble(&state(false, true), why), None);
        assert_eq!(watcher.broadcast_trouble(&state(false, false), why), None);
        assert!(watcher
            .broadcast_trouble(&state(false, true), why)
            .is_some());
    }

    #[test]
    fn an_empty_or_cancelled_stem_queue_sends_nothing() {
        let mut watcher = FinishedWatcher::default();
        assert_eq!(watcher.stems_finished(0, []), None);
        assert_eq!(watcher.stems_finished(0, []), None);
        assert_eq!(watcher.stems_finished(1, []), None);
        assert_eq!(
            watcher.stems_finished(0, [JobStatus::Cancelled, JobStatus::Cancelled]),
            None
        );
    }

    #[test]
    fn a_stem_queue_empties_once_with_done_and_failed_counts() {
        let mut watcher = FinishedWatcher::default();
        assert_eq!(watcher.stems_finished(2, [JobStatus::Done]), None);
        let notice = watcher
            .stems_finished(0, [JobStatus::Failed, JobStatus::Cancelled])
            .expect("emptied");
        assert_eq!(notice.title, "Stem preparation finished");
        assert_eq!(notice.body, "1 ready, 1 failed.");
        assert_eq!(watcher.stems_finished(0, []), None, "no repeat");

        let mut fast = FinishedWatcher::default();
        let notice = fast
            .stems_finished(0, [JobStatus::Done])
            .expect("a batch that finished between ticks is still announced");
        assert_eq!(notice.title, "Stems ready");
        assert_eq!(notice.body, "Stem separation finished.");
    }

    #[test]
    fn all_failed_and_all_ready_batches_have_their_own_wording() {
        let mut failed = FinishedWatcher::default();
        assert_eq!(failed.stems_finished(1, []), None);
        let notice = failed
            .stems_finished(0, [JobStatus::Failed, JobStatus::Failed])
            .expect("failure notice");
        assert_eq!(notice.title, "Stem preparation failed");
        assert_eq!(notice.body, "Stem separation failed for 2 tracks.");

        let mut ready = FinishedWatcher::default();
        assert_eq!(ready.stems_finished(1, []), None);
        let notice = ready
            .stems_finished(0, [JobStatus::Done, JobStatus::Done])
            .expect("ready notice");
        assert_eq!(notice.title, "Stems ready");
        assert_eq!(notice.body, "Stem separation finished for 2 tracks.");
    }

    struct Delivery {
        notice: Notice,
        thread: Option<String>,
    }

    struct Capture {
        seen: Arc<Mutex<Vec<Delivery>>>,
        fail: bool,
    }

    impl NotificationBackend for Capture {
        fn show(&self, notice: &Notice) -> Result<(), String> {
            self.seen.lock().unwrap().push(Delivery {
                notice: notice.clone(),
                thread: thread::current().name().map(str::to_owned),
            });
            if self.fail {
                Err("no notification service".into())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn the_worker_delivers_off_the_calling_thread_and_survives_a_failure() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let backend = Capture {
            seen: Arc::clone(&seen),
            fail: true,
        };
        let notifier = Notifier::with_backend(Box::new(backend));
        notifier.notify(Notice::new("One", "first"));
        notifier.notify(Notice::new("Two", "second"));
        assert!(wait_until(
            Duration::from_secs(5),
            Duration::from_millis(2),
            || { seen.lock().unwrap().len() == 2 }
        ));
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].notice.title, "One");
        assert_eq!(seen[1].notice.title, "Two");
        assert!(
            seen.iter()
                .all(|delivery| delivery.thread.as_deref() == Some(NOTIFY_THREAD)),
            "OS calls stay on the worker thread"
        );
    }

    #[test]
    fn a_disabled_notifier_drops_notices_quietly() {
        Notifier::disabled().notify(Notice::new("Ignored", "nothing is sent"));
    }
}
