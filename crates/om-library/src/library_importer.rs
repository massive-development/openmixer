//! Import extension point: an importer recognises one foreign library format (by its XML root,
//! or by the chosen file or folder) and parses it into the neutral [`ImportedLibrary`] model. Later registrations win, so a better
//! importer can override a default.

use crate::engine_importer::EngineImporter;
use crate::error::ImportError;
use crate::import_model::{ImportReport, ImportedLibrary};
use crate::import_source::ImportSource;
use crate::itunes_importer::ItunesImporter;
use crate::rekordbox_importer::RekordboxImporter;
use crate::serato_importer::SeratoImporter;
use crate::traktor_importer::TraktorImporter;
use crate::virtualdj_importer::VirtualDjImporter;
use std::sync::Arc;

pub trait LibraryImporter: Send + Sync {
    fn name(&self) -> &str;

    /// Cheap check of the document root or the path; several formats share the `.xml` extension.
    fn recognises(&self, source: &ImportSource) -> bool;

    /// No database access and no writes; files the source refers to may be read. Unusable entries are counted in `report`, not thrown.
    /// An `Err` means the source cannot be parsed at all.
    fn parse(
        &self,
        source: &ImportSource,
        out: &mut ImportedLibrary,
        report: &mut ImportReport,
    ) -> Result<(), ImportError>;
}

#[derive(Default)]
pub struct LibraryImporterRegistry {
    importers: Vec<Arc<dyn LibraryImporter>>,
}

impl LibraryImporterRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registry preloaded with the iTunes/Music, Rekordbox, Traktor, VirtualDJ, Serato and Engine DJ importers.
    pub fn with_defaults() -> Self {
        let mut registry = Self::new();
        registry.add(Arc::new(ItunesImporter));
        registry.add(Arc::new(RekordboxImporter));
        registry.add(Arc::new(TraktorImporter));
        registry.add(Arc::new(VirtualDjImporter));
        registry.add(Arc::new(SeratoImporter));
        registry.add(Arc::new(EngineImporter));
        registry
    }

    pub fn add(&mut self, importer: Arc<dyn LibraryImporter>) {
        self.importers.push(importer);
    }

    /// The newest importer that recognises `source`.
    pub fn find(&self, source: &ImportSource) -> Option<&dyn LibraryImporter> {
        self.importers
            .iter()
            .rev()
            .find(|i| i.recognises(source))
            .map(|i| i.as_ref())
    }

    pub fn names(&self) -> Vec<String> {
        self.importers.iter().map(|i| i.name().to_owned()).collect()
    }
}
