//! Translating a policy into options for `flatpak run`.
//!
//! Options given at launch apply to that launch only. PermiTux never writes
//! Flatpak override files, because those belong to Flatpak.

use crate::paths::Paths;
use crate::policy::{Access, HomeAccess, NetworkAccess, Policy};
use std::path::Path;
use std::process::{Command, Stdio};

/// What the application's own manifest (plus any overrides the user made with
/// other tools) grants.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Permissions {
    pub shared: Vec<String>,
    pub sockets: Vec<String>,
    pub devices: Vec<String>,
    pub filesystems: Vec<String>,
}

impl Permissions {
    pub fn parse(text: &str) -> Self {
        let entry = crate::desktop_entry::DesktopEntry::parse(text);
        let Some(ctx) = entry.group("Context") else { return Self::default() };
        Self {
            shared: ctx.list("shared"),
            sockets: ctx.list("sockets"),
            devices: ctx.list("devices"),
            filesystems: ctx.list("filesystems"),
        }
    }

    pub fn query(flatpak: &Path, app_id: &str) -> Result<Self, String> {
        let out = Command::new(flatpak)
            .args(["info", "--show-permissions", app_id])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
        }
        Ok(Self::parse(&String::from_utf8_lossy(&out.stdout)))
    }

    /// The manifest in plain words, for display.
    pub fn describe(&self) -> Vec<String> {
        let has = |list: &[String], item: &str| list.iter().any(|i| i == item);
        let mut out = Vec::new();
        out.push(if has(&self.shared, "network") { "Internet and network" } else { "No network" }.to_owned());
        if has(&self.sockets, "pulseaudio") {
            out.push("Sound and microphone".into());
        }
        if has(&self.devices, "all") {
            out.push("All devices, including cameras".into());
        } else if has(&self.devices, "dri") {
            out.push("Graphics acceleration".into());
        }
        if has(&self.sockets, "x11") {
            out.push("X11 display".into());
        }
        if self.filesystems.is_empty() {
            out.push("Only its own files".into());
        } else {
            out.push(format!("Files: {}", self.filesystems.join(", ")));
        }
        out
    }
}

pub fn valid_app_id(id: &str) -> bool {
    id.len() <= 255
        && id.split('.').count() >= 2
        && !id.starts_with('-')
        && id.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
}

/// Options that go between `flatpak run` and the application ID. They come after
/// the launcher's own options, so they win.
pub fn run_options(policy: &Policy, perms: &Permissions, paths: &Paths) -> Result<Vec<String>, String> {
    let mut o: Vec<String> = Vec::new();
    if policy.network.access == NetworkAccess::Blocked {
        o.push("--unshare=network".into());
    }
    filesystem_options(policy, perms, paths, &mut o)?;

    let hw = &policy.hardware;
    if !hw.audio {
        o.push("--nosocket=pulseaudio".into());
    }
    let all_devices = perms.devices.iter().any(|d| d == "all");
    if all_devices && !(hw.camera && hw.usb && hw.audio) {
        // "all" cannot be narrowed, so it is replaced by what remains allowed.
        o.push("--nodevice=all".into());
        o.push("--device=dri".into());
        o.push("--device=input".into());
        if hw.usb {
            o.push("--device=usb".into());
        }
    } else if !hw.usb {
        o.push("--nodevice=usb".into());
    }
    if !hw.bluetooth {
        o.push("--disallow=bluetooth".into());
        o.push("--system-no-talk-name=org.bluez".into());
    }
    if !hw.printers {
        o.push("--nosocket=cups".into());
    }
    if !policy.privacy.x11 {
        o.push("--nosocket=x11".into());
        o.push("--nosocket=fallback-x11".into());
    }
    if !policy.privacy.keyring {
        for name in KEYRING_NAMES {
            o.push(format!("--no-talk-name={name}"));
        }
    }
    Ok(o)
}

pub const KEYRING_NAMES: [&str; 4] =
    ["org.freedesktop.secrets", "org.kde.kwalletd5", "org.kde.kwalletd6", "org.gnome.keyring"];

fn filesystem_options(
    policy: &Policy,
    perms: &Permissions,
    paths: &Paths,
    o: &mut Vec<String>,
) -> Result<(), String> {
    let files = &policy.files;
    match files.home {
        HomeAccess::Full => {}
        // Everything the manifest grants, but never writable. Granting "home:ro"
        // instead would *add* access for applications that had less.
        HomeAccess::ReadOnly => {
            o.push("--nofilesystem=host:reset".into());
            for fs in &perms.filesystems {
                if let Some(path) = granted_path(fs) {
                    o.push(format!("--filesystem={path}:ro"));
                }
            }
        }
        HomeAccess::Private => {
            o.push("--nofilesystem=host:reset".into());
            for fs in perms.filesystems.iter().filter_map(|f| granted_path(f)) {
                // Sockets and desktop theming are not the user's documents.
                if fs.starts_with("/run/") || fs.starts_with("xdg-run/") || fs.starts_with("xdg-config/gtk-") || fs == "xdg-config/kdeglobals" {
                    o.push(format!("--filesystem={fs}:ro"));
                }
            }
        }
    }
    let mut add = |target: &str, access: Access| {
        o.push(match access {
            Access::None => format!("--nofilesystem={target}"),
            Access::ReadOnly => format!("--filesystem={target}:ro"),
            Access::ReadWrite => format!("--filesystem={target}"),
        });
    };
    for (folder, access) in &files.folders {
        match folder.flatpak_name() {
            Some(name) => add(name, *access),
            None => {
                for root in folder.locations(paths) {
                    add(&root.to_string_lossy(), *access);
                }
            }
        }
    }
    for custom in &files.custom {
        let path = crate::sandbox::verify_custom(&custom.path, paths)?;
        let Some(path) = path else { continue };
        let text = path.to_str().ok_or("a folder name is not valid text")?;
        // Flatpak gives ':' and '\' a meaning inside this option.
        if text.contains([':', '\\']) {
            return Err(format!("Flatpak cannot handle the folder name {text}"));
        }
        add(text, custom.access);
    }
    Ok(())
}

/// The location part of a manifest entry; `None` for entries that remove access.
fn granted_path(entry: &str) -> Option<&str> {
    if entry.starts_with('!') {
        return None;
    }
    let (path, mode) = entry.rsplit_once(':').unwrap_or((entry, ""));
    Some(if matches!(mode, "ro" | "rw" | "create") { path } else { entry })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folders::Folder;
    use std::collections::BTreeMap;

    fn perms() -> Permissions {
        Permissions::parse(
            "[Context]\nshared=ipc;network;\nsockets=x11;pulseaudio;\ndevices=all;\nfilesystems=xdg-download;xdg-config/gtk-3.0:ro;/run/x:ro;\n",
        )
    }

    fn paths() -> (tempfile::TempDir, Paths) {
        let d = tempfile::tempdir().unwrap();
        let p = crate::discovery::tests::fixture(d.path());
        (d, p)
    }

    #[test]
    fn read_only_never_grants_more_than_the_manifest() {
        let (_d, paths) = paths();
        let mut p = Policy::default();
        p.files.home = HomeAccess::ReadOnly;
        let o = run_options(&p, &perms(), &paths).unwrap();
        assert!(o.contains(&"--filesystem=xdg-download:ro".to_string()));
        assert!(!o.iter().any(|x| x.contains("=home") || x.contains("=host:ro")));
    }

    #[test]
    fn camera_off_narrows_all_devices() {
        let (_d, paths) = paths();
        let mut p = Policy::default();
        p.hardware.camera = false;
        let o = run_options(&p, &perms(), &paths).unwrap();
        assert!(o.contains(&"--nodevice=all".to_string()));
        assert!(o.contains(&"--device=usb".to_string()));
    }

    #[test]
    fn private_keeps_only_harmless_entries() {
        let (_d, paths) = paths();
        let mut p = Policy::default();
        p.files.home = HomeAccess::Private;
        p.files.folders = BTreeMap::from([(Folder::Documents, Access::ReadOnly)]);
        let o = run_options(&p, &perms(), &paths).unwrap();
        assert!(!o.iter().any(|x| x.contains("xdg-download")));
        assert!(o.contains(&"--filesystem=xdg-documents:ro".to_string()));
        assert!(o.contains(&"--filesystem=xdg-config/gtk-3.0:ro".to_string()));
    }

    #[test]
    fn app_ids() {
        assert!(valid_app_id("org.mozilla.firefox"));
        assert!(!valid_app_id("--command=sh"));
        assert!(!valid_app_id("a b.c"));
        assert!(!valid_app_id("firefox"));
    }
}
