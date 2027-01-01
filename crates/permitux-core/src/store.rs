//! Saved settings. Damaged files are reported, never treated as "no settings":
//! that would silently start an application without its restrictions.

use crate::paths::{Paths, create_private_dir, file_stem, write_atomic};
use crate::policy::*;
use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use thiserror::Error;

const SCHEMA: u32 = 1;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("cannot access {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("{path} is damaged or was written by a newer PermiTux: {reason}")]
    Damaged { path: PathBuf, reason: String },
    #[error("these settings are not valid: {0}")]
    Invalid(#[from] PolicyError),
    #[error("the profile \"{0}\" no longer exists")]
    MissingProfile(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppConfig {
    schema: u32,
    pub app_id: String,
    /// Follow this profile, including later changes to it.
    pub profile: Option<String>,
    /// Used when no profile is assigned.
    #[serde(default)]
    pub policy: Policy,
}

impl AppConfig {
    pub fn custom(app_id: &str, policy: Policy) -> Self {
        Self { schema: SCHEMA, app_id: app_id.into(), profile: None, policy }
    }

    pub fn with_profile(app_id: &str, profile: &str) -> Self {
        Self { schema: SCHEMA, app_id: app_id.into(), profile: Some(profile.into()), policy: Policy::default() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    schema: u32,
    pub id: String,
    pub name: String,
    pub description: String,
    pub policy: Policy,
    #[serde(skip)]
    pub builtin: bool,
}

impl Profile {
    pub fn new(name: &str, policy: Policy) -> Self {
        let slug: String = name
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let unique = crate::appimage::fnv1a(name.as_bytes()) as u16;
        Self {
            schema: SCHEMA,
            id: format!("user-{}-{unique:04x}", slug.trim_matches('-')),
            name: name.into(),
            description: String::new(),
            policy,
            builtin: false,
        }
    }
}

pub const STRICT: &str = "strict-privacy";
pub const PERFORMANCE: &str = "performance";
pub const BATTERY: &str = "battery-saver";

pub fn builtin_profiles() -> Vec<Profile> {
    let make = |id: &str, name: &str, description: &str, policy| Profile {
        schema: SCHEMA,
        id: id.into(),
        name: name.into(),
        description: description.into(),
        policy,
        builtin: true,
    };
    let strict = Policy {
        network: Network { access: NetworkAccess::Blocked },
        files: Files { home: HomeAccess::Private, keep_app_data: false, ..Files::default() },
        hardware: Hardware {
            camera: false,
            audio: false,
            bluetooth: false,
            usb: false,
            printers: false,
            screen_capture: false,
        },
        privacy: Privacy { keyring: false, x11: false },
        ..Policy::default()
    };
    let performance = Policy {
        gpu: GpuChoice::Dedicated,
        resources: Resources { priority: Priority::High, ..Resources::default() },
        ..Policy::default()
    };
    let battery = Policy {
        gpu: GpuChoice::Integrated,
        resources: Resources { cpu_percent: Some(50), priority: Priority::Low, ..Resources::default() },
        ..Policy::default()
    };
    vec![
        make(STRICT, "Strict Privacy", "No network, no personal files, no camera, sound or other hardware. The app starts with a fresh, private home folder. Apps without Wayland support will not open.", strict),
        make(PERFORMANCE, "Performance", "Prefers the faster graphics card and gives the app priority when the processor is busy.", performance),
        make(BATTERY, "Battery Saver", "Prefers the power-saving graphics card and limits the app to half of the processor.", battery),
    ]
}

/// Which PermiTux entries appear in right-click menus, and what holds for every
/// application.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Add right-click entries to every application, not only configured ones.
    pub menu_for_all: bool,
    pub menu_gpu: bool,
    pub menu_network: bool,
    pub menu_files: bool,
    pub menu_profiles: bool,
    /// The PermiTux submenu in KDE's file manager and desktop.
    pub kde_submenu: bool,
    /// The card, or order of cards, for applications without a choice of their own.
    pub gpu: GpuChoice,
    /// Written by version 0.2 and no longer used.
    #[doc(hidden)]
    #[serde(rename = "history", skip_serializing)]
    pub _history: IgnoredAny,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            menu_for_all: false,
            menu_gpu: true,
            menu_network: true,
            menu_files: true,
            menu_profiles: true,
            kde_submenu: false,
            gpu: GpuChoice::Default,
            _history: IgnoredAny,
        }
    }
}

impl Settings {
    /// Fills in what the policy leaves to the general settings.
    pub fn complete(&self, policy: &mut Policy) {
        if policy.gpu == GpuChoice::Default {
            policy.gpu = self.gpu.clone();
        }
    }
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(paths: &Paths) -> Self {
        Self { dir: paths.config.clone() }
    }

    fn app_file(&self, id: &str) -> PathBuf {
        self.dir.join("apps").join(format!("{}.toml", file_stem(id)))
    }

    fn profile_file(&self, id: &str) -> PathBuf {
        self.dir.join("profiles").join(format!("{}.toml", file_stem(id)))
    }

    pub fn app(&self, id: &str) -> Result<Option<AppConfig>, StoreError> {
        let path = self.app_file(id);
        let Some(config) = read::<AppConfig>(&path)? else { return Ok(None) };
        if config.schema != SCHEMA || config.app_id != id {
            return Err(StoreError::Damaged { path, reason: "it belongs to another application or version".into() });
        }
        config.policy.validate()?;
        Ok(Some(config))
    }

    pub fn save_app(&self, config: &AppConfig) -> Result<(), StoreError> {
        config.policy.validate()?;
        write(&self.app_file(&config.app_id), config)
    }

    pub fn remove_app(&self, id: &str) -> Result<(), StoreError> {
        remove(&self.app_file(id))
    }

    /// Configured applications. Damaged files are returned as errors beside the good ones.
    pub fn apps(&self) -> (Vec<AppConfig>, Vec<StoreError>) {
        let mut good = Vec::new();
        let mut bad = Vec::new();
        for path in toml_files(&self.dir.join("apps")) {
            match read::<AppConfig>(&path) {
                Ok(Some(c)) => match self.app(&c.app_id) {
                    Ok(Some(c)) => good.push(c),
                    Ok(None) => bad.push(StoreError::Damaged { path, reason: "unexpected file name".into() }),
                    Err(e) => bad.push(e),
                },
                Ok(None) => {}
                Err(e) => bad.push(e),
            }
        }
        (good, bad)
    }

    /// Built-in profiles (or the user's edited versions), then the user's own.
    pub fn profiles(&self) -> Result<Vec<Profile>, StoreError> {
        let mut list = builtin_profiles();
        for path in toml_files(&self.dir.join("profiles")) {
            let Some(mut p) = read::<Profile>(&path)? else { continue };
            if p.schema != SCHEMA {
                return Err(StoreError::Damaged { path, reason: "unknown version".into() });
            }
            p.policy.validate()?;
            match list.iter_mut().find(|b| b.id == p.id) {
                Some(slot) => {
                    p.builtin = slot.builtin;
                    *slot = p;
                }
                None => list.push(p),
            }
        }
        Ok(list)
    }

    pub fn profile(&self, id: &str) -> Result<Profile, StoreError> {
        self.profiles()?
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| StoreError::MissingProfile(id.to_owned()))
    }

    pub fn save_profile(&self, profile: &Profile) -> Result<(), StoreError> {
        profile.policy.validate()?;
        write(&self.profile_file(&profile.id), profile)
    }

    /// Deletes a user profile, or returns a built-in one to its original state.
    pub fn remove_profile(&self, id: &str) -> Result<(), StoreError> {
        remove(&self.profile_file(id))
    }

    /// The policy a normal launch uses.
    pub fn effective_policy(&self, id: &str) -> Result<Policy, StoreError> {
        match self.app(id)? {
            None => Ok(Policy::default()),
            Some(c) => match c.profile {
                Some(p) => Ok(self.profile(&p)?.policy),
                None => Ok(c.policy),
            },
        }
    }

    pub fn settings(&self) -> Result<Settings, StoreError> {
        let settings: Settings = read(&self.dir.join("settings.toml"))?.unwrap_or_default();
        settings.gpu.validate()?;
        Ok(settings)
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<(), StoreError> {
        settings.gpu.validate()?;
        write(&self.dir.join("settings.toml"), settings)
    }
}

fn toml_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    files.sort();
    files
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, StoreError> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(StoreError::Io { path: path.into(), source }),
    };
    toml::from_str(&text)
        .map(Some)
        .map_err(|e| StoreError::Damaged { path: path.into(), reason: e.message().to_owned() })
}

fn write<T: Serialize>(path: &Path, value: &T) -> Result<(), StoreError> {
    let io_err = |source| StoreError::Io { path: path.to_owned(), source };
    let text = toml::to_string_pretty(value).map_err(|e| io_err(io::Error::other(e)))?;
    if let Some(dir) = path.parent() {
        create_private_dir(dir).map_err(io_err)?;
    }
    write_atomic(path, text.as_bytes(), 0o600).map_err(io_err)
}

fn remove(path: &Path) -> Result<(), StoreError> {
    match fs::remove_file(path) {
        Err(source) if source.kind() != io::ErrorKind::NotFound => {
            Err(StoreError::Io { path: path.into(), source })
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let paths = crate::discovery::tests::fixture(d.path());
        (d, Store::new(&paths))
    }

    #[test]
    fn round_trip() {
        let (_d, s) = store();
        for p in builtin_profiles() {
            p.policy.validate().unwrap();
            let c = AppConfig::custom("org.example/odd name", p.policy);
            s.save_app(&c).unwrap();
            assert_eq!(s.app(&c.app_id).unwrap().unwrap(), c);
        }
        assert_eq!(s.apps().0.len(), 1);
    }

    #[test]
    fn settings_of_version_0_2_are_still_read() {
        let (_d, s) = store();
        fs::create_dir_all(&s.dir).unwrap();
        fs::write(s.dir.join("settings.toml"), "menu_for_all = true\nhistory = false\n").unwrap();
        let mut settings = s.settings().unwrap();
        assert!(settings.menu_for_all && settings.gpu == GpuChoice::Default);
        settings.gpu = GpuChoice::Specific("0000:01:00.0".into());
        s.save_settings(&settings).unwrap();
        assert_eq!(s.settings().unwrap(), settings);
        assert!(!fs::read_to_string(s.dir.join("settings.toml")).unwrap().contains("history"));
    }

    #[test]
    fn an_order_of_cards_from_version_0_3_0_becomes_both_cards() {
        let (_d, s) = store();
        fs::create_dir_all(s.dir.join("apps")).unwrap();
        fs::write(s.dir.join("settings.toml"), "[gpu]\norder = [\"0000:00:02.0\", \"0000:01:00.0\"]\n").unwrap();
        assert_eq!(s.settings().unwrap().gpu, GpuChoice::Both);
        let mut app = AppConfig::custom("a", Policy { gpu: GpuChoice::Both, ..Policy::default() });
        s.save_app(&app).unwrap();
        let file = s.dir.join("apps/a.toml");
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("gpu = \"both\""), "{text}");
        let old = text.replace("gpu = \"both\"\n", "") + "\n[policy.gpu]\norder = [\"0000:01:00.0\"]\n";
        fs::write(&file, old).unwrap();
        app.policy.gpu = GpuChoice::Both;
        assert_eq!(s.app("a").unwrap().unwrap(), app);
    }

    #[test]
    fn damaged_settings_are_an_error_not_a_default() {
        let (_d, s) = store();
        s.save_app(&AppConfig::custom("x", Policy::default())).unwrap();
        fs::write(s.app_file("x"), "schema = 1\napp_id = 'x'\n[policy.network]\naccess = 'bloked'\n").unwrap();
        assert!(s.effective_policy("x").is_err());
        fs::write(s.app_file("y"), fs::read(s.app_file("x")).unwrap()).unwrap();
        assert!(s.effective_policy("y").is_err());
    }

    #[test]
    fn deleting_a_profile_in_use_does_not_unlock_the_app() {
        let (_d, s) = store();
        let p = Profile::new("My Profile!", builtin_profiles()[0].policy.clone());
        s.save_profile(&p).unwrap();
        s.save_app(&AppConfig::with_profile("x", &p.id)).unwrap();
        assert!(s.effective_policy("x").unwrap().needs_sandbox());
        s.remove_profile(&p.id).unwrap();
        assert!(matches!(s.effective_policy("x"), Err(StoreError::MissingProfile(_))));
    }

    #[test]
    fn editing_a_builtin_profile_can_be_undone() {
        let (_d, s) = store();
        let mut p = s.profile(BATTERY).unwrap();
        p.policy.resources.cpu_percent = Some(25);
        s.save_profile(&p).unwrap();
        let edited = s.profile(BATTERY).unwrap();
        assert!(edited.builtin);
        assert_eq!(edited.policy.resources.cpu_percent, Some(25));
        s.remove_profile(BATTERY).unwrap();
        assert_eq!(s.profile(BATTERY).unwrap().policy.resources.cpu_percent, Some(50));
    }
}
