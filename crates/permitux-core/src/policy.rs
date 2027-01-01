//! What the user can decide about an application.

use crate::folders::Folder;
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Component, PathBuf};
use thiserror::Error;

/// A complete set of decisions. `Policy::default()` restricts nothing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub network: Network,
    pub gpu: GpuChoice,
    pub files: Files,
    pub hardware: Hardware,
    pub privacy: Privacy,
    pub resources: Resources,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(from = "StoredNetwork")]
pub struct Network {
    pub access: NetworkAccess,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum NetworkAccess {
    #[default]
    Allowed,
    Blocked,
}

/// What settings files may contain. Up to version 0.2 the network could also be
/// limited in part. Such a limit becomes a full one: an update must never give
/// an application more than it had.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct StoredNetwork {
    access: StoredAccess,
    incoming: bool,
    #[serde(rename = "ports")]
    _ports: IgnoredAny,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum StoredAccess {
    Allowed,
    Ports,
    Blocked,
}

impl Default for StoredNetwork {
    fn default() -> Self {
        Self { access: StoredAccess::Allowed, incoming: true, _ports: IgnoredAny }
    }
}

impl From<StoredNetwork> for Network {
    fn from(s: StoredNetwork) -> Self {
        let open = s.access == StoredAccess::Allowed && s.incoming;
        Self { access: if open { NetworkAccess::Allowed } else { NetworkAccess::Blocked } }
    }
}

/// Which graphics cards an application gets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case", from = "StoredGpu")]
pub enum GpuChoice {
    /// Nothing chosen here: the setting for all applications counts, and
    /// without one every card.
    #[default]
    Default,
    /// Every card, whatever is set for all applications.
    Both,
    Integrated,
    Dedicated,
    /// Only this card, by PCI address such as `0000:01:00.0`.
    Specific(String),
}

/// Version 0.3.0 could also store an order of cards, which offered all of them.
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum StoredGpu {
    Default,
    Both,
    Integrated,
    Dedicated,
    Specific(String),
    Order(#[allow(dead_code)] Vec<String>),
}

impl From<StoredGpu> for GpuChoice {
    fn from(s: StoredGpu) -> Self {
        match s {
            StoredGpu::Default => GpuChoice::Default,
            StoredGpu::Both | StoredGpu::Order(_) => GpuChoice::Both,
            StoredGpu::Integrated => GpuChoice::Integrated,
            StoredGpu::Dedicated => GpuChoice::Dedicated,
            StoredGpu::Specific(pci) => GpuChoice::Specific(pci),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Files {
    pub home: HomeAccess,
    /// With a private home: keep using the settings folders the app already has.
    pub keep_app_data: bool,
    /// Exceptions for well-known folders. Folders not listed follow `home`.
    pub folders: BTreeMap<Folder, Access>,
    pub custom: Vec<CustomFolder>,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            home: HomeAccess::Full,
            keep_app_data: true,
            folders: BTreeMap::new(),
            custom: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum HomeAccess {
    #[default]
    Full,
    ReadOnly,
    Private,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Access {
    None,
    ReadOnly,
    ReadWrite,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomFolder {
    /// Stored fully resolved. If it later resolves elsewhere the launch is refused.
    pub path: PathBuf,
    pub access: Access,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Hardware {
    pub camera: bool,
    /// Speakers and microphone. Linux audio servers do not separate them.
    pub audio: bool,
    pub bluetooth: bool,
    pub usb: bool,
    pub printers: bool,
    pub screen_capture: bool,
}

impl Default for Hardware {
    fn default() -> Self {
        Self { camera: true, audio: true, bluetooth: true, usb: true, printers: true, screen_capture: true }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Privacy {
    /// Access to saved passwords in the desktop keyring.
    pub keyring: bool,
    /// Access to the X11 display, where programs can watch each other.
    pub x11: bool,
}

impl Default for Privacy {
    fn default() -> Self {
        Self { keyring: true, x11: true }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Resources {
    /// Share of the whole processor, 1-100.
    pub cpu_percent: Option<u32>,
    pub memory_mb: Option<u64>,
    pub max_processes: Option<u64>,
    pub priority: Priority,
    /// Whether helpers may keep running after the main process has ended.
    pub background: bool,
}

impl Default for Resources {
    fn default() -> Self {
        Self {
            cpu_percent: None,
            memory_mb: None,
            max_processes: None,
            priority: Priority::Normal,
            background: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
}

#[derive(Debug, Error, PartialEq)]
pub enum PolicyError {
    #[error("CPU limit must be between 1 and 100 percent")]
    Cpu,
    #[error("memory limit must be at least 64 MB and below 16 TB")]
    Memory,
    #[error("process limit must be between 8 and 1000000")]
    Processes,
    #[error("\"{0}\" is not a valid graphics card address")]
    Gpu(String),
    #[error("folder {0} must be a full path without \"..\"")]
    Folder(PathBuf),
    #[error("folder {0} is part of the system or too broad to share with an application")]
    ForbiddenFolder(PathBuf),
}

impl GpuChoice {
    pub fn validate(&self) -> Result<(), PolicyError> {
        match self {
            GpuChoice::Specific(pci)
                if !(1..=32).contains(&pci.len())
                    || !pci.bytes().all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.') =>
            {
                Err(PolicyError::Gpu(pci.clone()))
            }
            _ => Ok(()),
        }
    }
}

impl Policy {
    /// Checks values that did not necessarily come from PermiTux's own window.
    pub fn validate(&self) -> Result<(), PolicyError> {
        let r = &self.resources;
        if r.cpu_percent.is_some_and(|p| !(1..=100).contains(&p)) {
            return Err(PolicyError::Cpu);
        }
        if r.memory_mb.is_some_and(|m| !(64..16 * 1024 * 1024).contains(&m)) {
            return Err(PolicyError::Memory);
        }
        if r.max_processes.is_some_and(|n| !(8..=1_000_000).contains(&n)) {
            return Err(PolicyError::Processes);
        }
        self.gpu.validate()?;
        for folder in &self.files.custom {
            validate_folder(&folder.path)?;
        }
        Ok(())
    }

    /// Whether anything about files differs from an unrestricted launch.
    pub fn restricts_files(&self) -> bool {
        self.files.home != HomeAccess::Full
            || self.files.folders.values().any(|a| *a != Access::ReadWrite)
            || self.files.custom.iter().any(|c| c.access != Access::ReadWrite)
    }

    pub fn restricts_network(&self) -> bool {
        self.network.access != NetworkAccess::Allowed
    }

    pub fn restricts_hardware(&self) -> bool {
        self.hardware != Hardware::default()
    }

    /// Whether the application must run inside a sandbox.
    pub fn needs_sandbox(&self) -> bool {
        self.restricts_files()
            || self.restricts_network()
            || self.restricts_hardware()
            || self.privacy != Privacy::default()
            || !self.resources.background
    }

    /// Limits an application would have a reason to get rid of.
    pub fn has_hard_limits(&self) -> bool {
        let r = &self.resources;
        r.cpu_percent.is_some() || r.memory_mb.is_some() || r.max_processes.is_some()
    }

    pub fn needs_limits(&self) -> bool {
        self.has_hard_limits() || self.resources.priority != Priority::Normal
    }
}

/// Rejects folders that would hand over the system or hide essential parts of it.
pub fn validate_folder(path: &std::path::Path) -> Result<(), PolicyError> {
    let clean = path.is_absolute()
        && path.components().all(|c| matches!(c, Component::RootDir | Component::Normal(_)));
    if !clean {
        return Err(PolicyError::Folder(path.into()));
    }
    const SYSTEM: [&str; 15] = [
        "usr", "bin", "sbin", "lib", "lib32", "lib64", "libx32", "etc", "proc", "sys", "dev", "run",
        "boot", "var", "root",
    ];
    // Removable drives live under /run/media, and home is under /var on some systems.
    let allowed_inside = ["/run/media", "/var/home"];
    let inside_allowed = allowed_inside
        .iter()
        .any(|base| path.starts_with(base) && path.components().count() > 3);
    let top = path.components().nth(1).map(|c| c.as_os_str().to_string_lossy().into_owned());
    match top {
        None => Err(PolicyError::ForbiddenFolder(path.into())),
        Some(top) if SYSTEM.contains(&top.as_str()) && !inside_allowed => {
            Err(PolicyError::ForbiddenFolder(path.into()))
        }
        Some(top) if top == "home" && path.components().count() == 2 => {
            Err(PolicyError::ForbiddenFolder(path.into()))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn default_policy_restricts_nothing() {
        let p = Policy::default();
        assert!(p.validate().is_ok());
        assert!(!p.needs_sandbox());
        assert!(!p.needs_limits());
    }

    #[test]
    fn folder_validation() {
        for bad in ["/", "/etc", "/etc/ssh", "/home", "/proc/1", "/run/user/1000", "rel", "/home/u/../x"] {
            assert!(validate_folder(Path::new(bad)).is_err(), "{bad} should be refused");
        }
        for good in ["/home/u/Projects", "/mnt/data", "/run/media/u/stick", "/var/home/u/x", "/data"] {
            assert!(validate_folder(Path::new(good)).is_ok(), "{good} should be accepted");
        }
    }

    #[test]
    fn out_of_range_values_are_refused() {
        let mut p = Policy::default();
        p.resources.cpu_percent = Some(0);
        assert_eq!(p.validate(), Err(PolicyError::Cpu));
        let p = Policy { gpu: GpuChoice::Specific("$(x)".into()), ..Policy::default() };
        assert!(p.validate().is_err());
    }

    #[test]
    fn settings_from_older_versions_never_open_up() {
        let access = |text: &str| toml::from_str::<Policy>(&format!("[network]\n{text}")).unwrap().network.access;
        assert_eq!(access("access='allowed'\nports=[80, 443]\nincoming=true\n"), NetworkAccess::Allowed);
        assert_eq!(access("access='ports'\nports=[80]\nincoming=true\n"), NetworkAccess::Blocked);
        assert_eq!(access("access='allowed'\nincoming=false\n"), NetworkAccess::Blocked);
        assert_eq!(access("access='blocked'\nports=[80]\nincoming=true\n"), NetworkAccess::Blocked);
        let text = toml::to_string(&Policy::default()).unwrap();
        assert!(!text.contains("ports") && !text.contains("incoming"), "{text}");
    }

    #[test]
    fn unknown_fields_are_an_error() {
        assert!(toml::from_str::<Policy>("[network]\naccess='blocked'\n").is_ok());
        assert!(toml::from_str::<Policy>("[network]\nacess='blocked'\n").is_err());
        assert!(toml::from_str::<Policy>("[netwrk]\n").is_err());
    }
}
