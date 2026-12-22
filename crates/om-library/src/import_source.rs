//! What the user chose to import: a file or a folder. Importers look at the path, or ask for the
//! XML root, which is read and parsed at most once however many importers ask.

use crate::error::ImportError;
use crate::xml::{read_xml_file, XmlElement};
use std::cell::OnceCell;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Enough to see how a document starts without reading a large binary library.
const SNIFF_BYTES: u64 = 1024;
const XML_EXTENSIONS: [&str; 2] = ["xml", "nml"];

/// `None` = the path is not an XML document, so there is nothing to parse.
type ParsedXml = Option<Result<XmlElement, ImportError>>;

pub struct ImportSource {
    path: PathBuf,
    xml: OnceCell<ParsedXml>,
}

impl ImportSource {
    /// Touches nothing on disk yet; a missing file shows up as an unrecognised source's error.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            xml: OnceCell::new(),
        }
    }

    /// The chosen file or folder.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The document root, or `None` when this is a folder, not XML, or broken XML.
    pub fn xml(&self) -> Option<&XmlElement> {
        self.parsed().as_ref()?.as_ref().ok()
    }

    /// The root for an importer that cannot work without one.
    pub fn require_xml(&self) -> Result<&XmlElement, ImportError> {
        self.xml().ok_or(ImportError::Format {
            what: "not an XML document",
        })
    }

    /// Why no importer took this source: its read or XML error when there is one.
    pub fn into_error(self) -> ImportError {
        self.parsed();
        let file = self.path.file_name().unwrap_or_default();
        let file = file.to_string_lossy().into_owned();
        match self.xml.into_inner() {
            Some(Some(Err(error))) => error,
            _ => ImportError::Unrecognised { file },
        }
    }

    fn parsed(&self) -> &ParsedXml {
        self.xml.get_or_init(|| match looks_like_xml(&self.path) {
            Ok(true) => Some(read_xml_file(&self.path)),
            Ok(false) => None,
            Err(source) => Some(Err(ImportError::Io {
                path: self.path.clone(),
                source,
            })),
        })
    }
}

fn looks_like_xml(path: &Path) -> std::io::Result<bool> {
    // Only regular files: opening a pipe would block.
    if !std::fs::metadata(path)?.is_file() {
        return Ok(false);
    }
    let mut head = Vec::new();
    File::open(path)?.take(SNIFF_BYTES).read_to_end(&mut head)?;
    Ok(starts_like_xml(&head) || (has_xml_extension(path) && !head.contains(&0)))
}

fn starts_like_xml(head: &[u8]) -> bool {
    let body = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head);
    body.trim_ascii_start().first() == Some(&b'<')
}

/// Why: a damaged export may not start with `<`, and its XML error is worth more than a guess.
fn has_xml_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| XML_EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(name: &str, bytes: &[u8]) -> (tempfile::TempDir, ImportSource) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        (dir, ImportSource::new(path))
    }

    #[test]
    fn the_document_is_parsed_once() {
        let (_dir, source) = source("a.xml", b"\xef\xbb\xbf \n<root/>");
        assert!(source.xml().is_some_and(|r| r.has_tag_name("root")));
        std::fs::remove_file(source.path()).unwrap();
        assert!(source.xml().is_some(), "served from memory");
    }

    #[test]
    fn broken_and_missing_files_keep_their_own_error() {
        let (_dir, broken) = source("a.xml", b"<root>");
        assert!(broken.xml().is_none());
        assert!(matches!(broken.into_error(), ImportError::Format { .. }));
        let (_dir, unnamed) = source("export", b"<root>");
        assert!(matches!(unnamed.into_error(), ImportError::Format { .. }));
        let missing = ImportSource::new("/no/such/library.xml");
        assert!(matches!(missing.into_error(), ImportError::Io { .. }));
    }

    #[test]
    fn a_binary_file_is_not_read_as_xml() {
        let (_dir, source) = source("database V2", b"vrsn");
        let file = File::options().write(true).open(source.path()).unwrap();
        // Small enough to be harmless if read: that shows as an XML error instead of this one.
        file.set_len(16 << 20).unwrap();
        assert!(source.xml().is_none());
        assert!(matches!(
            source.into_error(),
            ImportError::Unrecognised { .. }
        ));
    }

    #[test]
    fn a_folder_has_no_xml_root() {
        let dir = tempfile::tempdir().unwrap();
        let source = ImportSource::new(dir.path());
        assert!(source.xml().is_none() && source.require_xml().is_err());
        assert!(matches!(
            source.into_error(),
            ImportError::Unrecognised { .. }
        ));
    }
}
