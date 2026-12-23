//! A library import beside the owner thread. Reading another program's library can take long (a
//! slow disk, thousands of audio headers), so it runs on its own thread. Merging then holds the
//! library's write lock for its one transaction, so the thread asks first and the owner keeps its
//! own writes back until the merge is over (see `LibraryServices::writes_held`).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;

use om_library::{
    core_migrations, read_library_file, write_library, ImportReport, Library, LibraryError,
    LibraryImporterRegistry, OpenMode,
};

/// Name of the import thread.
const IMPORT_THREAD: &str = "om-import";

/// Where the last import stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ImportStatus {
    /// None since the app started.
    #[default]
    Idle,
    /// Reading the other program's library; nothing is written yet.
    Reading,
    /// Waiting for an active folder scan to finish before the merge.
    WaitingForScan,
    /// Merging it into the library.
    Writing,
    Done(ImportReport),
    /// The library is unchanged; the reason, in words.
    Failed(String),
}

enum Message {
    /// The library is read; the thread waits for leave to write.
    Ready,
    Finished(Result<ImportReport, LibraryError>),
}

/// What the owner must do next for a running import.
pub(super) enum ImportStep {
    /// Hold the owner's own writes, then call [`ImportJob::allow_writing`].
    AskToWrite,
    Finished(Result<ImportReport, LibraryError>),
}

/// One running import. Owner thread only.
pub(super) struct ImportJob {
    messages: Receiver<Message>,
    /// Leave to write; closing it ends a job that has not started to.
    leave: Option<Sender<()>>,
    waiting_for_write: bool,
    writing: bool,
    worker: Option<JoinHandle<()>>,
}

impl ImportJob {
    /// Starts reading the library file or folder at `path`, to be merged into the one at `db_path`.
    pub fn start(
        db_path: String,
        importers: Arc<LibraryImporterRegistry>,
        path: PathBuf,
    ) -> std::io::Result<Self> {
        let (to_owner, messages) = channel();
        let (leave, may_write) = channel();
        let worker = std::thread::Builder::new()
            .name(IMPORT_THREAD.to_owned())
            .spawn(move || {
                if let Some(result) = run(&db_path, &importers, &path, &to_owner, &may_write) {
                    let _ = to_owner.send(Message::Finished(result));
                }
            })?;
        Ok(Self {
            messages,
            leave: Some(leave),
            waiting_for_write: false,
            writing: false,
            worker: Some(worker),
        })
    }

    /// The next step, when there is one.
    pub fn poll(&mut self) -> Option<ImportStep> {
        if self.waiting_for_write {
            return Some(ImportStep::AskToWrite);
        }
        match self.messages.try_recv() {
            Ok(Message::Ready) => {
                self.waiting_for_write = true;
                Some(ImportStep::AskToWrite)
            }
            Ok(Message::Finished(result)) => Some(ImportStep::Finished(result)),
            Err(TryRecvError::Empty) => None,
            // The thread is gone without an answer: it panicked, and its transaction rolled back.
            Err(TryRecvError::Disconnected) => Some(ImportStep::Finished(Err(
                LibraryError::Ingest("the import stopped unexpectedly".to_owned()),
            ))),
        }
    }

    /// Lets the thread take the write lock.
    pub fn allow_writing(&mut self) {
        self.writing = true;
        self.waiting_for_write = false;
        if let Some(leave) = &self.leave {
            // A thread that is gone shows up in the next poll.
            let _ = leave.send(());
        }
    }

    /// Whether the thread may hold the write lock now.
    pub fn is_writing(&self) -> bool {
        self.writing
    }
}

impl Drop for ImportJob {
    /// A merge is finished, not lost. A job that still reads is left to end by itself, since a slow
    /// disk could hold up the exit: it finds the channel closed and writes nothing.
    fn drop(&mut self) {
        self.leave = None;
        if let (true, Some(worker)) = (self.writing, self.worker.take()) {
            // A panicked thread rolled back; there is nothing left to clean up.
            let _ = worker.join();
        }
    }
}

/// The import thread. `None` when the owner went away before the merge.
fn run(
    db_path: &str,
    importers: &LibraryImporterRegistry,
    path: &Path,
    to_owner: &Sender<Message>,
    may_write: &Receiver<()>,
) -> Option<Result<ImportReport, LibraryError>> {
    let mut report = ImportReport::default();
    let data = match read_library_file(importers, path, &mut report) {
        Ok(data) => data,
        Err(error) => return Some(Err(error)),
    };
    to_owner.send(Message::Ready).ok()?;
    may_write.recv().ok()?;
    let written = Library::open(db_path, OpenMode::ReadWrite, core_migrations())
        .and_then(|library| write_library(&library, &data, &mut report));
    Some(written.map(|()| report))
}
