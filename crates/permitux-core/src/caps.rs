//! What this computer can enforce, found by trying instead of by guessing from
//! the distribution's name.

use crate::apparmor;
use crate::gpu::{self, Gpu};
use crate::kernel;
use crate::paths::{is_executable, trusted_program};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Something that may be missing, with a reason a user can act on.
pub type Probe<T> = Result<T, String>;

#[derive(Debug, Clone)]
pub struct Capabilities {
    /// Path of a working bubblewrap.
    pub bwrap: Probe<PathBuf>,
    /// bubblewrap can lay a throw-away layer over the home directory.
    pub overlay: bool,
    pub dbus_proxy: Option<PathBuf>,
    pub landlock_abi: i32,
    pub seccomp: bool,
    /// `systemd-run`, if the user's service manager can apply limits.
    pub systemd_run: Probe<PathBuf>,
    /// Resource types that are delegated to the user: `cpu`, `memory`, `pids`...
    pub controllers: BTreeSet<String>,
    pub flatpak: Option<PathBuf>,
    pub snap: Option<PathBuf>,
    pub gpus: Vec<Gpu>,
    pub wayland: bool,
    pub desktop: String,
}

fn quiet(command: &mut Command, args: &[&str]) -> Result<String, String> {
    let out = command
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

fn probe_bwrap() -> Probe<PathBuf> {
    let path = trusted_program("bwrap")
        .ok_or("The program \"bubblewrap\" is not installed. Install the package bubblewrap")?;
    let args = [
        "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--unshare-pid", "--unshare-net", "--", "/bin/sh",
        "-c", "exit 0",
    ];
    quiet(&mut apparmor::bwrap(&path), &args).map_err(|e| {
        let restricted = std::fs::read_to_string("/proc/sys/kernel/apparmor_restrict_unprivileged_userns")
            .is_ok_and(|v| v.trim() == "1");
        let hint = if restricted {
            ". This system only allows it with an AppArmor profile, which comes with PermiTux's .deb package"
        } else {
            ""
        };
        format!("Bubblewrap is installed but cannot create a sandbox{hint} ({e})")
    })?;
    Ok(path)
}

fn probe_overlay(bwrap: &std::path::Path) -> bool {
    let args = [
        "--ro-bind", "/", "/", "--dev", "/dev", "--overlay-src", "/usr", "--tmp-overlay", "/usr", "--", "/bin/sh",
        "-c", "exit 0",
    ];
    quiet(&mut apparmor::bwrap(bwrap), &args).is_ok()
}

fn probe_systemd() -> Probe<(PathBuf, BTreeSet<String>)> {
    let run = trusted_program("systemd-run").ok_or("This system does not use systemd")?;
    // The owner of our own process entry is our user ID.
    let uid = std::os::unix::fs::MetadataExt::uid(&std::fs::metadata("/proc/self").map_err(|e| e.to_string())?);
    quiet(&mut Command::new(&run), &["--user", "--scope", "--quiet", "--collect", "--", "/bin/sh", "-c", "exit 0"])
        .map_err(|e| format!("The systemd user session is not available ({e})"))?;
    let file = format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/cgroup.controllers");
    let controllers = std::fs::read_to_string(file)
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    Ok((run, controllers))
}

impl Capabilities {
    pub fn detect() -> Self {
        let bwrap = probe_bwrap();
        let (systemd_run, controllers) = match probe_systemd() {
            Ok((p, c)) => (Ok(p), c),
            Err(e) => (Err(e), BTreeSet::new()),
        };
        Self {
            overlay: bwrap.as_deref().is_ok_and(probe_overlay),
            bwrap,
            dbus_proxy: trusted_program("xdg-dbus-proxy"),
            landlock_abi: kernel::landlock_abi(),
            seccomp: kernel::seccomp_supported(),
            systemd_run,
            controllers,
            flatpak: trusted_program("flatpak"),
            snap: trusted_program("snap"),
            gpus: gpu::detect(),
            wayland: std::env::var_os("WAYLAND_DISPLAY").is_some(),
            desktop: std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
        }
    }

    pub fn is_kde(&self) -> bool {
        self.desktop.split(':').any(|d| d.eq_ignore_ascii_case("KDE"))
    }
}

/// Resolves a program name the way the desktop would.
pub fn find_in_path(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        let p = PathBuf::from(name);
        return (p.is_absolute() && is_executable(&p)).then_some(p);
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name))
        .find(|p| is_executable(p))
}
