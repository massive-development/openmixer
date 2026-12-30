//! What the About page shows: the app version, the source URL and the generated third-party
//! notices. The notices are compiled in so the page works from a source build too; installers
//! also ship the same files under `licenses/` (see `tauri.bundle.json`).

use serde::Serialize;

pub const SOURCE_URL: &str = "https://github.com/massive-development/openmixer";
pub const LICENSE: &str = "AGPL-3.0-only";
pub const NOTICES: &str = include_str!("../../../THIRD-PARTY-NOTICES.txt");

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AboutInfo {
    pub version: String,
    pub source_url: String,
    pub license: String,
    /// The generated THIRD-PARTY-NOTICES.txt (Rust crates and npm packages with licence texts).
    pub notices: String,
}

/// The About page's data; version comes from the workspace (`openmixer --version` agrees).
pub fn info() -> AboutInfo {
    AboutInfo {
        version: om_core::VERSION.to_owned(),
        source_url: SOURCE_URL.to_owned(),
        license: LICENSE.to_owned(),
        notices: NOTICES.to_owned(),
    }
}

#[tauri::command]
pub fn about_info() -> AboutInfo {
    info()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_names_the_version_source_and_licence() {
        let about = info();
        assert_eq!(about.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(about.version, om_core::VERSION);
        assert_eq!(about.source_url, SOURCE_URL);
        assert!(about
            .source_url
            .starts_with("https://github.com/massive-development/"));
        assert_eq!(about.license, "AGPL-3.0-only");
    }

    #[test]
    fn notices_carry_both_sections_and_known_components() {
        let text = info().notices;
        assert!(text.contains("Rust crates (Cargo.lock"));
        assert!(text.contains("JavaScript/npm packages"));
        assert!(text.contains("rubberband"));
        assert!(text.contains("@tauri-apps/api"));
    }

    #[test]
    fn about_serialises_camel_case_for_the_front_end() {
        let json = serde_json::to_string(&info()).unwrap();
        assert!(json.contains("\"sourceUrl\""), "sourceUrl missing");
        assert!(json.contains("\"version\""), "version missing");
        assert!(json.contains("\"notices\""), "notices missing");
    }
}
