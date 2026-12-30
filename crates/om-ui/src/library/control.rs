//! The settings page's view of the library: [`LibraryControl`] implemented over the services, so
//! the page's watch-folder edits reach the library and its subscribers.

use std::path::PathBuf;

use super::import_job::ImportStatus;
use super::services::LibraryServices;
use crate::settings::{LibraryControl, SettingsError, SettingsResult};
use om_library::{ImportReport, IngestSummary, LibraryError};

/// The one-line outcome of an import, as the library page shows it.
pub fn import_summary(report: &ImportReport) -> String {
    let mut text = format!(
        "Imported {} new, {} merged, {} cues, {} playlists",
        report.tracks_added, report.tracks_merged, report.cues_imported, report.playlists_created
    );
    push_counts(
        &mut text,
        &[
            (report.tracks_skipped, "skipped"),
            (report.errors, "problems"),
        ],
    );
    text
}

/// The one-line outcome of a watch-folder scan, as the library page shows it.
pub fn scan_summary(scan: &IngestSummary) -> String {
    let mut text = format!("Last scan: {} files, {} new", scan.scanned, scan.added);
    push_counts(
        &mut text,
        &[
            (scan.updated, "changed"),
            (scan.moved, "moved"),
            (scan.missing, "missing"),
            (scan.failed, "could not be read"),
        ],
    );
    if let Some(first) = scan.problems.first() {
        text.push_str(&format!(" ({first}"));
        if scan.failed > 1 {
            text.push_str(&format!("; {} more", scan.failed - 1));
        }
        text.push(')');
    }
    text
}

/// Appends the counts that are not zero.
fn push_counts(text: &mut String, counts: &[(usize, &str)]) {
    for (count, what) in counts.iter().filter(|(count, _)| *count > 0) {
        text.push_str(&format!(", {count} {what}"));
    }
}

impl LibraryControl for LibraryServices {
    fn available(&self) -> bool {
        self.watch_folders().is_some()
    }

    fn folders(&self) -> SettingsResult<Vec<PathBuf>> {
        let Some(watch) = self.watch_folders() else {
            return Ok(Vec::new());
        };
        Ok(watch.list()?.into_iter().map(PathBuf::from).collect())
    }

    fn add_watch_folder(&mut self, folder: PathBuf) -> SettingsResult<()> {
        self.refuse_while_held()?;
        let result = match self.watch_folders() {
            Some(watch) => watch.add(&folder).map_err(SettingsError::from),
            None => Err(SettingsError::NoWatchFolders),
        };
        self.notify_library_changed();
        result
    }

    fn remove_watch_folder(&mut self, folder: PathBuf) -> SettingsResult<()> {
        self.refuse_while_held()?;
        let result = match self.watch_folders() {
            Some(watch) => watch.remove(&folder).map_err(SettingsError::from),
            None => Err(SettingsError::NoWatchFolders),
        };
        self.notify_library_changed();
        result
    }

    fn set_scan_interval_minutes(&mut self, minutes: i32) {
        if let Some(watch) = self.watch_folders() {
            watch.set_interval_ms(i64::from(minutes) * 60_000);
        }
    }

    fn rescan(&mut self) -> SettingsResult<()> {
        match self.watch_folders() {
            Some(watch) => {
                watch.trigger_scan();
                Ok(())
            }
            None => Err(SettingsError::NoWatchFolders),
        }
    }

    fn start_import(&mut self, path: PathBuf) -> SettingsResult<()> {
        // Only a true in-memory library is refused: it has no second connection for a
        // background merge, so importing here would run the whole merge on the caller's
        // (control) thread. A file library whose watch setup failed (no watcher) still
        // imports on its background thread; watcher availability is not the test.
        if self.is_in_memory() {
            return Err(LibraryError::Rejected(
                "importing needs a library stored in a file; this library is in memory only",
            )
            .into());
        }
        Ok(LibraryServices::start_import(self, path)?)
    }

    fn import_status(&self) -> ImportStatus {
        LibraryServices::import_status(self).clone()
    }
}

impl LibraryServices {
    /// Why: the folder list has a connection of its own, which would wait for the import's merge.
    fn refuse_while_held(&self) -> SettingsResult<()> {
        if self.writes_held() {
            return Err(LibraryError::Busy.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_name_only_the_counts_that_matter() {
        let mut report = ImportReport {
            tracks_added: 3,
            cues_imported: 12,
            ..ImportReport::default()
        };
        assert_eq!(
            import_summary(&report),
            "Imported 3 new, 0 merged, 12 cues, 0 playlists"
        );
        (report.tracks_skipped, report.errors) = (2, 1);
        assert!(import_summary(&report).ends_with("0 playlists, 2 skipped, 1 problems"));

        let scan = IngestSummary {
            scanned: 9,
            added: 1,
            missing: 2,
            ..IngestSummary::default()
        };
        assert_eq!(scan_summary(&scan), "Last scan: 9 files, 1 new, 2 missing");

        let unread = IngestSummary {
            scanned: 3,
            failed: 2,
            problems: vec!["/m/a.wav: not audio".into(), "/m/b.wav: not audio".into()],
            ..IngestSummary::default()
        };
        assert_eq!(
            scan_summary(&unread),
            "Last scan: 3 files, 0 new, 2 could not be read (/m/a.wav: not audio; 1 more)"
        );
    }
}
