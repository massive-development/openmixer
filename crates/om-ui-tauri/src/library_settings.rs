//! The Library settings page. Its scan preferences come from the settings host (the main thread);
//! the watch folders, the scan and the import from the library on the control thread. They are
//! separate commands because the page polls the second part, and a poll must not hold the main
//! thread, which draws the window.

use crate::commands::ShellState;
use crate::devices::{Notice, View};
use crate::library::LibraryQueue;
use crate::settings::{with_host, LibraryPrefsChange, LibraryPrefsPage};
use om_ui::library::hub::LibraryPanel;
use om_ui::library::{import_summary, scan_summary, GridReanalysis, ImportStatus, LibraryServices};
use om_ui::settings::{LibraryControl, SettingsResult};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tauri::State;

/// Where the last import stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportDto {
    /// `idle`, `reading`, `waitingForScan`, `writing`, `done` or `failed`.
    pub state: &'static str,
    /// The state in words; empty when idle.
    pub line: String,
    /// The first few entries that did not come over, and why.
    pub problems: Vec<String>,
}

/// Where the library's tracks come from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySourcesPage {
    /// False when there is no watch service (an in-memory library, or its setup failed);
    /// gates the folder and scan controls only, never the import.
    pub available: bool,
    /// True only for a library running from `:memory:`; the sole case that blocks importing.
    pub in_memory: bool,
    pub folders: Vec<String>,
    pub scanning: bool,
    /// What the last scan found, in words; empty before the first one ends.
    pub scan: String,
    /// The programs whose libraries can be imported.
    pub importers: Vec<String>,
    pub import: ImportDto,
}

/// One action of the page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "camelCase")]
pub enum LibrarySourcesChange {
    AddFolder(PathBuf),
    RemoveFolder(PathBuf),
    Rescan,
    Import(PathBuf),
    /// Re-analyses the tracks with old version 1 beat grids and moves their cues.
    ReanalyseGrids,
}

fn import_dto(status: &ImportStatus) -> ImportDto {
    let (state, line, problems) = match status {
        ImportStatus::Idle => ("idle", String::new(), Vec::new()),
        ImportStatus::Reading => (
            "reading",
            "Reading the library\u{2026}".to_owned(),
            Vec::new(),
        ),
        ImportStatus::WaitingForScan => (
            "waitingForScan",
            "Waiting for the current folder scan to finish\u{2026}".to_owned(),
            Vec::new(),
        ),
        ImportStatus::Writing => (
            "writing",
            "Adding the tracks\u{2026} Cues you set now are saved when it is done.".to_owned(),
            Vec::new(),
        ),
        ImportStatus::Done(report) => ("done", import_summary(report), report.messages.clone()),
        ImportStatus::Failed(why) => ("failed", format!("Import failed: {why}"), Vec::new()),
    };
    ImportDto {
        state,
        line,
        problems,
    }
}

fn sources(services: &LibraryServices) -> SettingsResult<LibrarySourcesPage> {
    let folders = LibraryControl::folders(services)?;
    Ok(LibrarySourcesPage {
        available: services.available(),
        in_memory: services.is_in_memory(),
        folders: folders
            .iter()
            .map(|f| f.to_string_lossy().into_owned())
            .collect(),
        scanning: services.watch_folders().is_some_and(|w| w.is_scanning()),
        scan: services
            .last_scan()
            .map_or_else(String::new, |scan| scan_summary(&scan)),
        importers: services.importers().names(),
        import: import_dto(services.import_status()),
    })
}

fn grids_notice(done: GridReanalysis) -> String {
    let plural = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    match (done.queued, done.moved) {
        (0, 0) => "No tracks have old beat grids.".to_owned(),
        (0, moved) => format!("Moved {}.", plural(moved, "saved position")),
        (queued, 0) => format!("Queued {} for re-analysis.", plural(queued, "track")),
        (queued, moved) => format!(
            "Queued {} for re-analysis and moved {}.",
            plural(queued, "track"),
            plural(moved, "saved position")
        ),
    }
}

/// Makes `change`; the text is what to tell the user when it has a result of its own.
fn apply(
    services: &mut LibraryServices,
    change: LibrarySourcesChange,
) -> SettingsResult<Option<String>> {
    match change {
        LibrarySourcesChange::AddFolder(folder) => services.add_watch_folder(folder),
        LibrarySourcesChange::RemoveFolder(folder) => services.remove_watch_folder(folder),
        LibrarySourcesChange::Rescan => services.rescan(),
        LibrarySourcesChange::Import(path) => LibraryControl::start_import(services, path),
        LibrarySourcesChange::ReanalyseGrids => {
            return Ok(Some(grids_notice(services.reanalyse_old_grids()?)));
        }
    }
    .map(|()| None)
}

/// Makes `change`, then answers with the page; a refused change is its notice.
fn view(
    panel: &LibraryPanel,
    change: Option<LibrarySourcesChange>,
) -> Result<View<LibrarySourcesPage>, String> {
    let mut hub = panel.hub().borrow_mut();
    let notice = match change.map(|change| apply(&mut hub.services, change)) {
        Some(Err(error)) => Some(Notice {
            text: error.to_string(),
            error: true,
        }),
        Some(Ok(Some(text))) => Some(Notice { text, error: false }),
        _ => None,
    };
    Ok(View {
        page: sources(&hub.services).map_err(|e| e.to_string())?,
        notice,
    })
}

/// The stored scan preferences.
#[tauri::command]
pub fn library_prefs() -> Result<LibraryPrefsPage, String> {
    with_host(|host| host.library_prefs())
}

/// Pushes a saved scan interval to the running library, on the control thread (through the
/// queue). Fails when the library never got it, so the page cannot report it as applied.
fn push_interval(library: &LibraryQueue, minutes: i32) -> Result<(), String> {
    library.call(move |panel| {
        panel
            .hub()
            .borrow_mut()
            .services
            .set_scan_interval_minutes(minutes);
    })?;
    Ok(())
}

/// Pushes the just-saved interval to the running library when the edit changed it (`Some`).
/// A scan-on-start-only edit passes `None` and never touches the control queue, so a busy
/// library cannot make that preference look like a failed update. When the push fails the
/// preference stays saved; the error says so.
fn push_saved_interval(library: &LibraryQueue, saved_minutes: Option<i32>) -> Result<(), String> {
    let Some(minutes) = saved_minutes else {
        return Ok(());
    };
    push_interval(library, minutes).map_err(|error| {
        format!("saved, but the running library did not get the new scan interval: {error}")
    })
}

/// One edit of the scan preferences: saved, and a new interval pushed to the running library.
/// Async like the source commands beside it, so the wait for the control thread never holds
/// the main thread.
#[tauri::command(async)]
pub fn library_prefs_change(
    change: LibraryPrefsChange,
    state: State<'_, ShellState>,
) -> Result<LibraryPrefsPage, String> {
    let interval_edited = matches!(change, LibraryPrefsChange::ScanIntervalMinutes(_));
    let prefs = with_host(|host| host.change_library_prefs(change))?;
    // The stored (clamped) value is the one the running library must get.
    let saved = interval_edited.then_some(prefs.scan_interval_minutes);
    push_saved_interval(&state.library, saved)?;
    Ok(prefs)
}

/// The watch folders, the scan and the import as they stand.
#[tauri::command(async)]
pub fn library_sources(state: State<'_, ShellState>) -> Result<View<LibrarySourcesPage>, String> {
    state.library.call(|panel| view(panel, None))?
}

/// Adds or removes a watch folder, rescans, or starts an import; the page afterwards.
#[tauri::command(async)]
pub fn library_sources_change(
    change: LibrarySourcesChange,
    state: State<'_, ShellState>,
) -> Result<View<LibrarySourcesPage>, String> {
    state.library.call(|panel| view(panel, Some(change)))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grid_reanalysis_says_what_it_did() {
        let said = |queued, moved| grids_notice(GridReanalysis { queued, moved });
        assert_eq!(said(0, 0), "No tracks have old beat grids.");
        assert_eq!(said(1, 0), "Queued 1 track for re-analysis.");
        assert_eq!(
            said(2, 3),
            "Queued 2 tracks for re-analysis and moved 3 saved positions."
        );
    }

    #[test]
    fn import_statuses_are_words_for_the_library_page() {
        assert_eq!(import_dto(&ImportStatus::Idle).state, "idle");
        assert_eq!(
            import_dto(&ImportStatus::Reading).line,
            "Reading the library…"
        );
        assert_eq!(
            import_dto(&ImportStatus::WaitingForScan).state,
            "waitingForScan"
        );
        assert!(import_dto(&ImportStatus::Writing)
            .line
            .contains("saved when it is done"));
        assert_eq!(
            import_dto(&ImportStatus::Failed("bad XML".into())).line,
            "Import failed: bad XML"
        );
    }

    #[test]
    fn a_scan_interval_that_never_reaches_the_library_is_a_failure_not_a_success() {
        // No control thread services the queue, so the pushed job is dropped unapplied and
        // the caller must hear that it failed instead of reporting the interval applied.
        let queue = std::sync::Arc::new(LibraryQueue::default());
        let waiting = std::sync::Arc::clone(&queue);
        let call = std::thread::spawn(move || push_saved_interval(&waiting, Some(7)));
        while !call.is_finished() {
            queue.discard();
            std::thread::yield_now();
        }
        assert_eq!(
            call.join().unwrap(),
            Err(
                "saved, but the running library did not get the new scan interval: \
                 no library is open"
                    .to_owned()
            )
        );
    }

    #[test]
    fn a_scan_on_start_edit_needs_no_control_queue() {
        // The queue is never serviced, so any push would fail (after a wait); a
        // scan-on-start-only edit must succeed without touching it.
        let queue = LibraryQueue::default();
        assert_eq!(push_saved_interval(&queue, None), Ok(()));
    }

    #[test]
    fn imported_problems_are_capped_and_forwarded_to_the_details_list() {
        let mut report = om_library::ImportReport::default();
        for n in 0..30 {
            report.note(format!("problem {n}"));
        }
        let dto = import_dto(&ImportStatus::Done(report));
        assert_eq!(dto.problems.len(), 20);
        assert_eq!(dto.problems.first().map(String::as_str), Some("problem 0"));
        assert_eq!(dto.problems.last().map(String::as_str), Some("problem 19"));
    }
}
