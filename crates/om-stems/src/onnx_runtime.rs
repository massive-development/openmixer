//! Finds and loads the ONNX Runtime shared library at run time (`ort` `load-dynamic`).
//!
//! Release installers ship Microsoft's CPU build beside the app: next to `openmixer.exe` on
//! Windows, in `OpenMixer.app/Contents/Frameworks` on macOS, and in the Tauri resource directory
//! (`/usr/lib/OpenMixer`) on Linux. Source builds can point `OPENMIXER_ORT_DYLIB` or
//! `ORT_DYLIB_PATH` at a downloaded library instead. A missing or too-old library is an error
//! reported as stems unavailable, never a reason for the app not to start.

use std::path::{Path, PathBuf};
use thiserror::Error;

/// Environment variable naming an ONNX Runtime library to load instead of searching the
/// installed locations. `ORT_DYLIB_PATH` (ort's own variable) is honoured as a fallback.
pub const ORT_DYLIB_ENV: &str = "OPENMIXER_ORT_DYLIB";

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum RuntimeError {
    #[error("ONNX Runtime library not found: {0}")]
    NotFound(String),
    #[error("cannot load ONNX Runtime from {path}: {reason}")]
    Load { path: String, reason: String },
}

/// Relative locations tried for `target_os` in order, starting from the directory holding the
/// executable. Kept pure and separate from the filesystem so every platform's layout is tested.
pub fn candidates_for(exe_dir: &Path, target_os: &str) -> Vec<PathBuf> {
    match target_os {
        "linux" => vec![
            // Tauri deb/rpm/AppImage resources: /usr/bin/openmixer -> /usr/lib/OpenMixer.
            exe_dir.join("../lib/OpenMixer/libonnxruntime.so.1"),
            exe_dir.join("../lib/OpenMixer/libonnxruntime.so"),
            exe_dir.join("../lib/openmixer/libonnxruntime.so.1"),
            exe_dir.join("libonnxruntime.so.1"),
            exe_dir.join("libonnxruntime.so"),
        ],
        "macos" => vec![
            // Tauri macOS frameworks: OpenMixer.app/Contents/MacOS -> Contents/Frameworks.
            exe_dir.join("../Frameworks/libonnxruntime.dylib"),
            exe_dir.join("../Resources/libonnxruntime.dylib"),
            exe_dir.join("libonnxruntime.dylib"),
        ],
        "windows" => vec![
            // Tauri puts resources beside openmixer.exe.
            exe_dir.join("onnxruntime.dll"),
            exe_dir.join("ort").join("onnxruntime.dll"),
        ],
        _ => Vec::new(),
    }
}

/// The search order for the running platform.
pub fn candidate_runtime_paths(exe_dir: &Path) -> Vec<PathBuf> {
    candidates_for(exe_dir, std::env::consts::OS)
}

#[cfg(any(feature = "onnx", test))]
fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Where the library is, or why none was found.
#[cfg(any(feature = "onnx", test))]
pub fn locate() -> Result<PathBuf, RuntimeError> {
    for name in [ORT_DYLIB_ENV, "ORT_DYLIB_PATH"] {
        if let Some(path) = env_path(name) {
            if path.is_file() {
                return Ok(path);
            }
            return Err(RuntimeError::NotFound(format!(
                "{name} names {} which is not a file",
                path.display()
            )));
        }
    }
    let exe = std::env::current_exe().map_err(|error| {
        RuntimeError::NotFound(format!("cannot find the running executable: {error}"))
    })?;
    let dir = exe
        .parent()
        .ok_or_else(|| RuntimeError::NotFound("the executable has no directory".into()))?;
    let candidates = candidate_runtime_paths(dir);
    if let Some(path) = candidates.iter().find(|path| path.is_file()) {
        return Ok(path.clone());
    }
    let looked = candidates
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(RuntimeError::NotFound(format!("looked in: {looked}")))
}

#[cfg(feature = "onnx")]
fn load_located() -> Result<PathBuf, RuntimeError> {
    let path = locate()?;
    let builder = ort::init_from(&path).map_err(|error| RuntimeError::Load {
        path: path.display().to_string(),
        reason: error.to_string(),
    })?;
    builder.commit();
    Ok(path)
}

/// Loads the runtime once, from the override variable or beside the executable. Called at app
/// start and again before the first session; a failure is remembered so every later attempt
/// reports the same reason without touching `ort` (which would panic without a loaded library).
#[cfg(feature = "onnx")]
pub fn ensure_loaded() -> Result<PathBuf, RuntimeError> {
    use std::sync::OnceLock;
    static LOADED: OnceLock<Result<PathBuf, RuntimeError>> = OnceLock::new();
    match LOADED.get_or_init(load_located) {
        Ok(path) => Ok(path.clone()),
        Err(error) => Err(error.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_finds_the_tauri_resource_directory_first() {
        let dir = Path::new("/usr/bin");
        let found = candidates_for(dir, "linux");
        assert_eq!(
            found[0],
            Path::new("/usr/bin/../lib/OpenMixer/libonnxruntime.so.1")
        );
        assert!(found.contains(&Path::new("/usr/bin/libonnxruntime.so.1").to_path_buf()));
    }

    #[test]
    fn macos_finds_the_app_frameworks_directory() {
        let dir = Path::new("/Applications/OpenMixer.app/Contents/MacOS");
        let found = candidates_for(dir, "macos");
        assert_eq!(
            found[0],
            Path::new(
                "/Applications/OpenMixer.app/Contents/MacOS/../Frameworks/libonnxruntime.dylib"
            )
        );
    }

    #[test]
    fn windows_finds_the_dll_beside_the_executable() {
        let dir = Path::new("/opt/OpenMixer");
        assert_eq!(
            candidates_for(dir, "windows")[0],
            Path::new("/opt/OpenMixer/onnxruntime.dll")
        );
    }

    #[test]
    fn a_missing_override_file_is_reported_not_ignored() {
        let error = locate_with_override("/definitely/not/here/libonnxruntime.so");
        assert!(
            matches!(error, Err(RuntimeError::NotFound(message)) if message.contains("not a file"))
        );
    }

    fn locate_with_override(path: &str) -> Result<PathBuf, RuntimeError> {
        let saved = std::env::var_os(ORT_DYLIB_ENV);
        std::env::set_var(ORT_DYLIB_ENV, path);
        let result = locate();
        match saved {
            Some(value) => std::env::set_var(ORT_DYLIB_ENV, value),
            None => std::env::remove_var(ORT_DYLIB_ENV),
        }
        result
    }
}
