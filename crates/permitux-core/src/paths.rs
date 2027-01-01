//! Locations PermiTux reads and writes, and safe file writing.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Every directory PermiTux uses. Passed explicitly so tests never touch the real home.
#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
    /// PermiTux's own settings.
    pub config: PathBuf,
    /// PermiTux's own data: private home folders, unpacked AppImages.
    pub data: PathBuf,
    /// Stands in for a missing runtime directory.
    pub state: PathBuf,
    /// The user's XDG config directory (read only, for `user-dirs.dirs`).
    pub xdg_config: PathBuf,
    /// The user's XDG data directory, where generated launchers go.
    pub xdg_data: PathBuf,
    /// XDG data directories searched for applications, highest priority first.
    pub data_dirs: Vec<PathBuf>,
    /// `$XDG_RUNTIME_DIR`, if the session has one.
    pub runtime: Option<PathBuf>,
}

fn absolute(value: Option<OsString>) -> Option<PathBuf> {
    // The XDG specification says relative values must be ignored.
    value.map(PathBuf::from).filter(|p| p.is_absolute())
}

impl Paths {
    pub fn from_env() -> io::Result<Self> {
        Self::from_lookup(|key| std::env::var_os(key))
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<OsString>) -> io::Result<Self> {
        let home = absolute(get("HOME"))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
        let home = fs::canonicalize(&home)?;
        let xdg = |key: &str, fallback: &str| absolute(get(key)).unwrap_or_else(|| home.join(fallback));
        let xdg_config = xdg("XDG_CONFIG_HOME", ".config");
        let xdg_data = xdg("XDG_DATA_HOME", ".local/share");
        let xdg_state = xdg("XDG_STATE_HOME", ".local/state");

        let mut data_dirs = vec![xdg_data.clone()];
        let listed = get("XDG_DATA_DIRS").unwrap_or_default();
        data_dirs.extend(std::env::split_paths(&listed).filter(|p| p.is_absolute()));
        for extra in [
            xdg_data.join("flatpak/exports/share"),
            PathBuf::from("/var/lib/flatpak/exports/share"),
            PathBuf::from("/var/lib/snapd/desktop"),
        ] {
            data_dirs.push(extra);
        }
        if listed.is_empty() {
            data_dirs.push("/usr/local/share".into());
            data_dirs.push("/usr/share".into());
        }
        let mut seen = std::collections::HashSet::new();
        data_dirs.retain(|p| seen.insert(p.components().collect::<PathBuf>()));

        Ok(Self {
            config: xdg_config.join("permitux"),
            data: xdg_data.join("permitux"),
            state: xdg_state.join("permitux"),
            runtime: absolute(get("XDG_RUNTIME_DIR")),
            home,
            xdg_config,
            xdg_data,
            data_dirs,
        })
    }

    pub fn user_applications(&self) -> PathBuf {
        self.xdg_data.join("applications")
    }

    pub fn service_menus(&self) -> PathBuf {
        self.xdg_data.join("kio/servicemenus")
    }

    pub fn private_home(&self, app_id: &str) -> PathBuf {
        self.data.join("homes").join(file_stem(app_id))
    }

    /// Directories no sandboxed application may ever write to: an application
    /// that could edit its own policy would not be restricted at all.
    pub fn own_dirs(&self) -> [&Path; 3] {
        [&self.config, &self.data, &self.state]
    }

    /// Makes sure PermiTux's directories exist. This must happen before a sandbox
    /// is planned: a directory that appears later could not be hidden.
    pub fn create_own_dirs(&self) -> io::Result<()> {
        self.own_dirs().into_iter().try_for_each(create_private_dir)
    }

    /// Deletes the list of launches that versions up to 0.2 kept.
    pub fn remove_old_history(&self) {
        let _ = fs::remove_file(self.state.join("history.jsonl"));
    }
}

/// Turns an application ID into a safe, reversible file name component.
pub fn file_stem(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for (i, b) in id.bytes().enumerate() {
        let plain = b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || (b == b'.' && i > 0);
        if plain {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Creates a directory (and parents) readable only by the user.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Writes a file so that readers see either the old or the new content, never
/// half of it. The temporary file is created exclusively in the same directory.
pub fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    let mut tmp = tempfile::Builder::new().prefix(".permitux-").tempfile_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().set_permissions(fs::Permissions::from_mode(mode))?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Finds a helper program in directories only root can write to. `$PATH` is not
/// used: it often contains `~/.local/bin`, where any program could plant a fake.
pub fn trusted_program(name: &str) -> Option<PathBuf> {
    ["/usr/bin", "/bin", "/usr/local/bin", "/run/current-system/sw/bin", "/run/current-system/profile/bin"]
        .iter()
        .map(|dir| Path::new(dir).join(name))
        .find(|p| is_executable(p))
}

pub fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_stem_cannot_escape_the_directory() {
        assert_eq!(file_stem("org.kde.kate"), "org.kde.kate");
        assert_eq!(file_stem("../../etc/passwd"), "%2E.%2F..%2Fetc%2Fpasswd");
        assert_eq!(file_stem(".."), "%2E.");
        assert!(!file_stem("a/b c").contains('/'));
    }

    #[test]
    fn relative_xdg_values_are_ignored() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path().to_owned();
        let p = Paths::from_lookup(|k| match k {
            "HOME" => Some(h.clone().into()),
            "XDG_CONFIG_HOME" => Some("relative".into()),
            _ => None,
        })
        .unwrap();
        assert!(p.config.starts_with(fs::canonicalize(home.path()).unwrap()));
        assert!(p.data_dirs.contains(&PathBuf::from("/usr/share")));
    }

    #[test]
    fn atomic_write_replaces_a_symlink_instead_of_following_it() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim");
        fs::write(&victim, "original").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        write_atomic(&link, b"new", 0o600).unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "original");
        assert_eq!(fs::read_to_string(&link).unwrap(), "new");
    }
}
