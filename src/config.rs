use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};

/// Subdirectory name within the Claude config directory that contains project data.
const CLAUDE_PROJECTS_DIR_NAME: &str = "projects";

/// Environment variable for specifying custom Claude data directories (comma-separated).
const CLAUDE_CONFIG_DIR_ENV: &str = "CLAUDE_CONFIG_DIR";

/// Legacy Claude data directory name relative to home.
const LEGACY_CLAUDE_DIR_NAME: &str = ".claude";

/// XDG-compliant Claude config directory name.
const XDG_CLAUDE_DIR_NAME: &str = "claude";

/// Discover all Claude data directories that contain a `projects` subdirectory.
///
/// When `CLAUDE_CONFIG_DIR` is set, only those paths are checked.
/// Otherwise, the default paths (`~/.config/claude` and `~/.claude`) are checked.
pub fn find_claude_data_dirs() -> anyhow::Result<Vec<PathBuf>> {
    let env_value = std::env::var(CLAUDE_CONFIG_DIR_ENV).unwrap_or_default();
    let env_value = env_value.trim();

    if !env_value.is_empty() {
        let paths: Vec<PathBuf> = env_value
            .split(',')
            .map(|segment| segment.trim())
            .filter(|segment| !segment.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.join(CLAUDE_PROJECTS_DIR_NAME).is_dir())
            .collect();

        if paths.is_empty() {
            bail!(
                "No valid Claude data directories found in {CLAUDE_CONFIG_DIR_ENV}. \
                 Ensure the paths contain a '{CLAUDE_PROJECTS_DIR_NAME}' subdirectory."
            );
        }

        return Ok(paths);
    }

    let home = dirs::home_dir().context("Could not determine home directory")?;

    let candidates = [
        dirs::config_dir()
            .unwrap_or_else(|| home.join(".config"))
            .join(XDG_CLAUDE_DIR_NAME),
        home.join(LEGACY_CLAUDE_DIR_NAME),
    ];

    let paths: Vec<PathBuf> = candidates
        .into_iter()
        .filter(|path| path.join(CLAUDE_PROJECTS_DIR_NAME).is_dir())
        .collect();

    if paths.is_empty() {
        bail!(
            "No valid Claude data directories found. Ensure at least one of the following exists:\n\
             - {config_path}/{CLAUDE_PROJECTS_DIR_NAME}\n\
             - {legacy_path}/{CLAUDE_PROJECTS_DIR_NAME}\n\
             Or set {CLAUDE_CONFIG_DIR_ENV} to valid directory path(s).",
            config_path = dirs::config_dir()
                .unwrap_or_else(|| home.join(".config"))
                .join(XDG_CLAUDE_DIR_NAME)
                .display(),
            legacy_path = home.join(LEGACY_CLAUDE_DIR_NAME).display(),
        );
    }

    Ok(paths)
}

/// Return the projects subdirectory for a given Claude data directory.
pub fn projects_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(CLAUDE_PROJECTS_DIR_NAME)
}
