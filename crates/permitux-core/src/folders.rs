//! The well-known user folders and where they really are.

use crate::paths::Paths;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Folder {
    Desktop,
    Documents,
    Downloads,
    Music,
    Pictures,
    Videos,
    /// Places where removable drives are mounted.
    ExternalDrives,
}

impl Folder {
    pub const ALL: [Folder; 7] = [
        Folder::Desktop,
        Folder::Documents,
        Folder::Downloads,
        Folder::Music,
        Folder::Pictures,
        Folder::Videos,
        Folder::ExternalDrives,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Folder::Desktop => "Desktop",
            Folder::Documents => "Documents",
            Folder::Downloads => "Downloads",
            Folder::Music => "Music",
            Folder::Pictures => "Pictures",
            Folder::Videos => "Videos",
            Folder::ExternalDrives => "External drives",
        }
    }

    fn user_dirs_key(self) -> Option<(&'static str, &'static str)> {
        Some(match self {
            Folder::Desktop => ("XDG_DESKTOP_DIR", "Desktop"),
            Folder::Documents => ("XDG_DOCUMENTS_DIR", "Documents"),
            Folder::Downloads => ("XDG_DOWNLOAD_DIR", "Downloads"),
            Folder::Music => ("XDG_MUSIC_DIR", "Music"),
            Folder::Pictures => ("XDG_PICTURES_DIR", "Pictures"),
            Folder::Videos => ("XDG_VIDEOS_DIR", "Videos"),
            Folder::ExternalDrives => return None,
        })
    }

    /// Flatpak's name for the folder.
    pub fn flatpak_name(self) -> Option<&'static str> {
        Some(match self {
            Folder::Desktop => "xdg-desktop",
            Folder::Documents => "xdg-documents",
            Folder::Downloads => "xdg-download",
            Folder::Music => "xdg-music",
            Folder::Pictures => "xdg-pictures",
            Folder::Videos => "xdg-videos",
            Folder::ExternalDrives => return None,
        })
    }

    /// Existing directories for this folder, fully resolved. A folder that is
    /// configured to be the home directory itself (meaning "unset") is skipped.
    pub fn locations(self, paths: &Paths) -> Vec<PathBuf> {
        let candidates = match self.user_dirs_key() {
            Some((key, fallback)) => vec![
                read_user_dirs(paths)
                    .into_iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, p)| p)
                    .unwrap_or_else(|| paths.home.join(fallback)),
            ],
            None => external_roots(),
        };
        candidates
            .into_iter()
            .filter_map(|p| std::fs::canonicalize(p).ok())
            .filter(|p| p.is_dir() && !paths.home.starts_with(p))
            .collect()
    }
}

/// Mount points used for removable drives by udisks and by hand.
pub fn external_roots() -> Vec<PathBuf> {
    ["/run/media", "/media", "/mnt"].map(PathBuf::from).into_iter().filter(|p| p.is_dir()).collect()
}

fn read_user_dirs(paths: &Paths) -> Vec<(String, PathBuf)> {
    let text = std::fs::read_to_string(paths.xdg_config.join("user-dirs.dirs")).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let (key, value) = line.trim().split_once('=')?;
            let value = value.trim().strip_prefix('"')?.strip_suffix('"')?;
            let path = match value.strip_prefix("$HOME") {
                Some(rest) => paths.home.join(rest.trim_start_matches('/')),
                None if value.starts_with('/') => PathBuf::from(value),
                None => return None,
            };
            Some((key.to_owned(), path))
        })
        .collect()
}
