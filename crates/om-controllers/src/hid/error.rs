use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum HidError {
    #[error("{0}")]
    Invalid(String),
    #[error("file not found: {}", .0.display())]
    NotFound(PathBuf),
    #[error("HID device: {0}")]
    Device(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
