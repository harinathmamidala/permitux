//! Building the bubblewrap sandbox for native applications and AppImages.
//!
//! Every sandbox, whatever it is for, closes the ways out that would make its
//! restriction meaningless: the session bus (systemd would run anything on
//! request), the runtime directory with its sockets, `/run`, and `/tmp`.

use crate::caps::Capabilities;
use crate::discovery::App;
use crate::flatpak::KEYRING_NAMES;
use crate::folders::Folder;
use crate::gpu::{Gpu, GpuKind};
use crate::paths::Paths;
use crate::policy::*;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

/// The parts of the login session a graphical application needs.
#[derive(Debug, Clone, Default)]
pub struct Session {
    pub wayland_display: Option<OsString>,
    pub display: Option<String>,
    pub xauthority: Option<PathBuf>,
    pub session_bus: Option<String>,
    pub system_bus: Option<String>,
}

impl Session {
    pub fn from_env() -> Self {
        let text = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let system = Path::new("/run/dbus/system_bus_socket");
        Self {
            wayland_display: std::env::var_os("WAYLAND_DISPLAY").filter(|v| !v.is_empty()),
            display: text("DISPLAY"),
            xauthority: std::env::var_os("XAUTHORITY").map(PathBuf::from),
            session_bus: text("DBUS_SESSION_BUS_ADDRESS"),
            system_bus: text("DBUS_SYSTEM_BUS_ADDRESS")
                .or_else(|| system.exists().then(|| format!("unix:path={}", system.display()))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mount {
    ReadOnly(PathBuf, PathBuf),
    ReadWrite(PathBuf, PathBuf),
    Device(PathBuf),
    Empty(PathBuf),
    /// An empty directory that refuses writes, in place of something hidden.
    Hidden(PathBuf),
    Symlink(PathBuf, PathBuf),
    /// The real directory with a throw-away layer in memory on top.
    Overlay(PathBuf),
}

/// The filtered D-Bus connection: arguments for `xdg-dbus-proxy` and its sockets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proxy {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct Sandbox {
    bwrap: PathBuf,
    flags: Vec<OsString>,
    mounts: Vec<Mount>,
    env: Vec<(String, Option<OsString>)>,
    chdir: PathBuf,
    pub proxy: Option<Proxy>,
    /// Directories to create before starting.
    pub create: Vec<PathBuf>,
    pub notes: Vec<String>,
}

pub struct Request<'a> {
    pub app: &'a App,
    pub policy: &'a Policy,
    pub caps: &'a Capabilities,
    pub paths: &'a Paths,
    pub session: &'a Session,
    pub gpu: Option<&'a Gpu>,
    /// Files the user opened with the application.
    pub files: &'a [String],
    /// The program, or the unpacked AppImage directory.
    pub program: &'a Path,
    /// A fresh private directory for the bus sockets.
    pub proxy_dir: PathBuf,
}

/// Checks that a stored custom folder is still the folder the user chose. An
/// application with write access to a parent could otherwise swap it for a link
/// to something else. `Ok(None)` means the folder is currently absent.
pub fn verify_custom(path: &Path, paths: &Paths) -> Result<Option<PathBuf>, String> {
    validate_folder(path).map_err(|e| e.to_string())?;
    if paths.home.starts_with(path) {
        return Err(format!("{} contains your whole home folder", path.display()));
    }
    match fs::canonicalize(path) {
        Ok(real) if real == path => Ok(Some(real)),
        Ok(real) => Err(format!(
            "the folder {} now leads to {}. Remove it from the app's settings and add it again if that is intended",
            path.display(),
            real.display()
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot check the folder {}: {e}", path.display())),
    }
}

pub fn build(r: &Request) -> Result<Sandbox, String> {
    let bwrap = r.caps.bwrap.clone()?;
    let mut b = Builder { r, mounts: Vec::new(), env: Vec::new(), create: Vec::new(), notes: Vec::new() };
    b.root();
    b.devices();
    b.runtime();
    let proxy = b.buses();
    b.home()?;
    b.folders()?;
    b.opened_files();
    b.protect_own_files()?;

    let p = r.policy;
    let mut flags: Vec<OsString> = vec!["--unshare-pid".into()];
    if p.network.access == NetworkAccess::Blocked {
        flags.push("--unshare-net".into());
    }
    if !p.privacy.x11 {
        // X11 programs share memory with the display server through this.
        flags.push("--unshare-ipc".into());
    }
    if !p.resources.background {
        flags.push("--die-with-parent".into());
    }
    let chdir = match &r.app.working_dir {
        Some(d) if p.files.home == HomeAccess::Full && d.is_dir() => d.clone(),
        _ => r.paths.home.clone(),
    };
    Ok(Sandbox { bwrap, flags, mounts: b.mounts, env: b.env, chdir, proxy, create: b.create, notes: b.notes })
}

impl Sandbox {
    /// The full command line. `sync_fd` is a pipe end that stays open exactly as
    /// long as the sandbox exists, which is how the bus proxy knows when to stop.
    pub fn command(&self, sync_fd: Option<i32>, argv: &[OsString]) -> Vec<OsString> {
        let mut out: Vec<OsString> = vec![self.bwrap.clone().into()];
        out.extend(self.flags.iter().cloned());
        if let Some(fd) = sync_fd {
            out.push("--sync-fd".into());
            out.push(fd.to_string().into());
        }
        let mut lock = Vec::new();
        for m in &self.mounts {
            let mut push = |items: &[&Path], flag: &str| {
                out.push(flag.into());
                out.extend(items.iter().map(|p| p.as_os_str().to_owned()));
            };
            match m {
                Mount::ReadOnly(s, d) => push(&[s, d], "--ro-bind"),
                Mount::ReadWrite(s, d) => push(&[s, d], "--bind"),
                Mount::Device(d) => push(&[d, d], "--dev-bind"),
                Mount::Empty(d) if d == Path::new("/dev") => push(&[d], "--dev"),
                Mount::Empty(d) if d == Path::new("/proc") => push(&[d], "--proc"),
                Mount::Empty(d) => push(&[d], "--tmpfs"),
                Mount::Hidden(d) => {
                    push(&[d], "--tmpfs");
                    lock.push(d);
                }
                Mount::Symlink(t, d) => push(&[t, d], "--symlink"),
                Mount::Overlay(d) => {
                    push(&[d], "--overlay-src");
                    push(&[d], "--tmp-overlay");
                }
            }
        }
        // Last, because allowed folders may be mounted inside hidden ones.
        for d in lock {
            out.push("--remount-ro".into());
            out.push(d.into());
        }
        for (k, v) in &self.env {
            match v {
                Some(v) => out.extend(["--setenv".into(), k.into(), v.clone()]),
                None => out.extend(["--unsetenv".into(), k.into()]),
            }
        }
        out.push("--chdir".into());
        out.push(self.chdir.clone().into());
        out.push("--".into());
        out.extend(argv.iter().cloned());
        out
    }
}

struct Builder<'a> {
    r: &'a Request<'a>,
    mounts: Vec<Mount>,
    env: Vec<(String, Option<OsString>)>,
    create: Vec<PathBuf>,
    notes: Vec<String>,
}

/// Top-level directories that hold the system rather than people's files.
const SYSTEM_DIRS: [&str; 12] =
    ["usr", "bin", "sbin", "lib", "lib32", "lib64", "libx32", "etc", "opt", "var", "nix", "gnu"];

/// Other usual top-level directories, left out without a word.
const NO_PERSONAL_FILES: [&str; 17] = [
    "home", "root", "sys", "proc", "dev", "run", "tmp", "mnt", "media", "boot", "srv", "lost+found", "efi", "cdrom",
    "snap", "sysroot", "ostree",
];

/// Places a program could change to run something later, outside the sandbox.
const STARTUP_FILES: [&str; 20] = [
    ".config/autostart", ".config/systemd", ".config/environment.d", ".config/plasma-workspace", ".config/fish",
    ".config/user-dirs.dirs", ".local/share/applications", ".local/share/dbus-1", ".local/share/kio",
    ".local/share/systemd", ".local/bin", ".bashrc", ".bash_profile", ".bash_login", ".profile", ".zshrc", ".zshenv",
    ".zprofile", ".xprofile", ".ssh",
];

/// Theme and font settings that make a fresh private home look right.
const APPEARANCE: [&str; 13] = [
    ".config/gtk-3.0", ".config/gtk-4.0", ".config/fontconfig", ".config/kdeglobals", ".config/Kvantum",
    ".config/qt5ct", ".config/qt6ct", ".config/dconf", ".local/share/icons", ".local/share/fonts",
    ".local/share/themes", ".icons", ".themes",
];

impl Builder<'_> {
    fn ro(&mut self, p: impl Into<PathBuf>) {
        let p = p.into();
        self.mounts.push(Mount::ReadOnly(p.clone(), p));
    }

    fn ro_if_exists(&mut self, p: impl Into<PathBuf>) {
        let p = p.into();
        if p.exists() {
            self.ro(p);
        }
    }

    fn root(&mut self) {
        let root = PathBuf::from("/");
        match self.r.policy.files.home {
            HomeAccess::Full => self.mounts.push(Mount::ReadWrite(root.clone(), root)),
            HomeAccess::ReadOnly => self.ro(root),
            HomeAccess::Private => {
                let mut skipped = Vec::new();
                let mut names: Vec<_> = fs::read_dir("/").into_iter().flatten().flatten().collect();
                names.sort_by_key(|e| e.file_name());
                for e in names {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let path = e.path();
                    if let Ok(target) = fs::read_link(&path) {
                        self.mounts.push(Mount::Symlink(target, path));
                    } else if SYSTEM_DIRS.contains(&name.as_str()) {
                        self.ro(path);
                    } else if path.is_dir()
                        && !NO_PERSONAL_FILES.contains(&name.as_str())
                        && !name.ends_with(".usr-is-merged")
                        && !name.starts_with('.')
                    {
                        skipped.push(path.display().to_string());
                    }
                }
                if !skipped.is_empty() {
                    self.notes.push(format!("Hidden because they may hold personal files: {}", skipped.join(", ")));
                }
                for other in ["/var/home", "/var/tmp"] {
                    if Path::new(other).is_dir() {
                        self.mounts.push(Mount::Empty(other.into()));
                    }
                }
            }
        }
        // Writable control files below /sys would let the app lift its limits.
        self.ro("/sys");
        for d in ["/dev", "/proc", "/run", "/tmp"] {
            self.mounts.push(Mount::Empty(d.into()));
        }
    }

    fn devices(&mut self) {
        let hw = &self.r.policy.hardware;
        let only = self.exclusive_gpu();
        let mut wanted: Vec<PathBuf> = Vec::new();
        let names: Vec<String> = fs::read_dir("/dev")
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        for name in names {
            let allowed = match name.as_str() {
                "dri" => only.is_none(),
                "kfd" => only.is_none_or(|g| g.vendor == 0x1002),
                n if n.starts_with("nvidia") => only.is_none_or(Gpu::is_nvidia_proprietary),
                "snd" => hw.audio,
                "bus" | "serial" => false,
                n if n.starts_with("video") || n.starts_with("media") || n == "v4l" => hw.camera,
                n if n.starts_with("hidraw") || n.starts_with("ttyUSB") || n.starts_with("ttyACM") => hw.usb,
                n if n.starts_with("rfcomm") => hw.bluetooth,
                "input" | "ntsync" | "kvm" | "udmabuf" | "dma_heap" => true,
                _ => false,
            };
            if allowed {
                wanted.push(Path::new("/dev").join(name));
            }
        }
        if let Some(gpu) = only {
            wanted.extend(gpu.render_node.iter().chain(gpu.card_node.iter()).cloned());
        }
        if hw.usb && Path::new("/dev/bus/usb").is_dir() {
            wanted.push("/dev/bus/usb".into());
        }
        wanted.sort();
        self.mounts.extend(wanted.into_iter().filter(|p| p.exists()).map(Mount::Device));
    }

    /// With the integrated card chosen, the sandbox can hide the others, which
    /// turns the preference into a rule. The reverse is not possible: the
    /// integrated card usually drives the screen, so apps need it to show windows.
    fn exclusive_gpu(&self) -> Option<&Gpu> {
        self.r.gpu.filter(|g| g.kind == GpuKind::Integrated)
    }

    fn runtime(&mut self) {
        let p = self.r.policy;
        for path in ["/run/udev", "/run/opengl-driver", "/run/opengl-driver-32", "/run/current-system", "/run/booted-system"] {
            self.ro_if_exists(path);
        }
        if p.network.access != NetworkAccess::Blocked {
            // Name lookup. Left out of an offline sandbox, because asking these
            // services to look up a name would send data out.
            for path in [
                "/run/systemd/resolve", "/run/NetworkManager/resolv.conf", "/run/resolvconf", "/run/netconfig",
                "/run/connman/resolv.conf", "/run/nscd",
            ] {
                self.ro_if_exists(path);
            }
        }
        if p.hardware.printers {
            self.ro_if_exists("/run/cups");
        }
        for var in [
            "SSH_AUTH_SOCK", "SSH_AGENT_PID", "GPG_AGENT_INFO", "SESSION_MANAGER", "NOTIFY_SOCKET", "WAYLAND_SOCKET",
            "AT_SPI_BUS_ADDRESS", "PULSE_SERVER", "DBUS_STARTER_ADDRESS", "KWALLET_LOCAL_SOCKET", "PAM_KWALLET5_LOGIN",
            "SWAYSOCK", "HYPRLAND_INSTANCE_SIGNATURE", "I3SOCK",
        ] {
            self.env.push((var.into(), None));
        }

        if let Some(rt) = &self.r.paths.runtime {
            self.mounts.push(Mount::Empty(rt.clone()));
            if let Some(w) = &self.r.session.wayland_display {
                self.ro_if_exists(rt.join(w)); // `join` keeps an absolute value as it is.
            }
            if p.hardware.audio {
                self.ro_if_exists(rt.join("pulse"));
                // PipeWire's own socket also offers cameras and screen contents.
                if p.hardware.camera && p.hardware.screen_capture {
                    self.ro_if_exists(rt.join("pipewire-0"));
                }
            }
        }
        if p.privacy.x11 {
            if let Some(display) = &self.r.session.display {
                let number: String = display
                    .rsplit(':')
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect();
                self.ro_if_exists(format!("/tmp/.X11-unix/X{number}"));
            }
            if let Some(x) = self.r.session.xauthority.clone().filter(|x| !x.starts_with(&self.r.paths.home)) {
                // Display managers may name it through a link such as /var/run,
                // which cannot be followed while the sandbox is being built.
                let real = x.parent().and_then(|d| fs::canonicalize(d).ok()).zip(x.file_name()).map(|(d, n)| d.join(n));
                self.ro_if_exists(real.unwrap_or(x));
            }
        } else {
            self.env.push(("DISPLAY".into(), None));
            self.env.push(("XAUTHORITY".into(), None));
            // Kept from falling back to a display they cannot reach.
            if self.r.session.wayland_display.is_some() {
                self.env.push(("ELECTRON_OZONE_PLATFORM_HINT".into(), Some("wayland".into())));
            }
        }
    }

    fn buses(&mut self) -> Option<Proxy> {
        let runtime = self.r.paths.runtime.clone();
        let (Some(program), Some(runtime)) = (&self.r.caps.dbus_proxy, runtime) else {
            self.env.push(("DBUS_SESSION_BUS_ADDRESS".into(), None));
            self.notes.push(
                "xdg-dbus-proxy is not installed, so the app runs without desktop services such as notifications".into(),
            );
            return None;
        };
        let dir = self.r.proxy_dir.clone();
        let mut args: Vec<OsString> = Vec::new();
        if let Some(address) = &self.r.session.session_bus {
            let socket = dir.join("session");
            args.push(address.into());
            args.push(socket.clone().into());
            args.extend(session_rules(self.r.app, self.r.policy).into_iter().map(Into::into));
            let inside = runtime.join("bus");
            self.env.push((
                "DBUS_SESSION_BUS_ADDRESS".into(),
                Some(format!("unix:path={}", inside.display()).into()),
            ));
            self.mounts.push(Mount::ReadOnly(socket, inside));
        } else {
            self.env.push(("DBUS_SESSION_BUS_ADDRESS".into(), None));
        }
        if let Some(address) = &self.r.session.system_bus {
            let socket = dir.join("system");
            args.push(address.into());
            args.push(socket.clone().into());
            args.extend(system_rules(self.r.policy).into_iter().map(Into::into));
            self.env.push(("DBUS_SYSTEM_BUS_ADDRESS".into(), None));
            self.mounts.push(Mount::ReadOnly(socket, "/run/dbus/system_bus_socket".into()));
        }
        (!args.is_empty()).then(|| Proxy { program: program.clone(), args, dir })
    }

    fn home(&mut self) -> Result<(), String> {
        let home = self.r.paths.home.clone();
        match self.r.policy.files.home {
            HomeAccess::Full => {
                // Again on top, in case home lies below a directory replaced above.
                self.mounts.push(Mount::ReadWrite(home.clone(), home.clone()));
                for f in STARTUP_FILES {
                    // The real location, since these are often links into a dotfiles folder.
                    if let Ok(real) = fs::canonicalize(home.join(f)) {
                        self.ro(real);
                    }
                }
            }
            HomeAccess::ReadOnly => {
                if self.r.caps.overlay {
                    self.mounts.push(Mount::Overlay(home.clone()));
                    self.notes.push("Changes the app makes to your files are discarded when it closes".into());
                } else {
                    self.notes.push("The app cannot save anything, including its own settings".into());
                }
            }
            HomeAccess::Private => {
                let private = self.r.paths.private_home(&self.r.app.id);
                self.create.push(private.clone());
                self.mounts.push(Mount::ReadWrite(private, home.clone()));
                for f in APPEARANCE {
                    self.ro_if_exists(home.join(f));
                }
                self.ro_if_exists(home.join(".config/pulse/cookie"));
                if self.r.policy.privacy.x11
                    && let Some(x) = self.r.session.xauthority.clone().or_else(|| Some(home.join(".Xauthority")))
                    && x.starts_with(&home)
                {
                    self.ro_if_exists(x);
                }
                if self.r.policy.files.keep_app_data {
                    for d in existing_app_data(self.r.app, self.r.paths) {
                        self.mounts.push(Mount::ReadWrite(d.clone(), d));
                    }
                }
                if let Some(d) = program_location(self.r.program, &home) {
                    self.ro(d);
                }
            }
        }
        Ok(())
    }

    fn folders(&mut self) -> Result<(), String> {
        let files = &self.r.policy.files;
        // Keyed by path, so parents always come before the folders inside them.
        let mut rules: BTreeMap<PathBuf, Access> = BTreeMap::new();
        for folder in Folder::ALL {
            let explicit = files.folders.get(&folder).copied();
            // `/run` was replaced above, so drives mounted there need adding back.
            let access = match (explicit, folder, files.home) {
                (Some(a), _, _) => a,
                (None, Folder::ExternalDrives, HomeAccess::Full) => Access::ReadWrite,
                (None, Folder::ExternalDrives, HomeAccess::ReadOnly) => Access::ReadOnly,
                _ => continue,
            };
            for path in folder.locations(self.r.paths) {
                rules.insert(path, access);
            }
        }
        for c in &files.custom {
            match verify_custom(&c.path, self.r.paths)? {
                Some(path) => {
                    rules.insert(path, c.access);
                }
                None => self.notes.push(format!("The folder {} does not exist right now", c.path.display())),
            }
        }
        for (path, access) in rules {
            match access {
                Access::ReadWrite => self.mounts.push(Mount::ReadWrite(path.clone(), path)),
                Access::ReadOnly => self.ro(path),
                // In a private home there is nothing to hide unless a parent was shared.
                Access::None if files.home == HomeAccess::Private && !self.visible(&path) => {}
                Access::None => self.mounts.push(Mount::Hidden(path)),
            }
        }
        Ok(())
    }

    /// Whether a host path is reachable through the mounts so far. The last
    /// mount that covers the path decides.
    fn visible(&self, path: &Path) -> bool {
        self.mounts.iter().rev().find_map(|m| match m {
            Mount::ReadOnly(s, d) | Mount::ReadWrite(s, d) if path.starts_with(d) => Some(s == d),
            Mount::Overlay(d) if path.starts_with(d) => Some(true),
            Mount::Empty(d) | Mount::Hidden(d) if path.starts_with(d) => Some(false),
            _ => None,
        }) == Some(true)
    }

    /// Opening a file with an application is permission to read that one file.
    fn opened_files(&mut self) {
        for arg in self.r.files {
            let Some(path) = local_path(arg) else { continue };
            let Ok(real) = fs::canonicalize(&path) else { continue };
            let own = self.r.paths.own_dirs().iter().any(|d| real.starts_with(d));
            let system = real.starts_with("/proc") || real.starts_with("/dev") || real.starts_with("/run/user");
            if own || system || self.visible(&real) {
                continue;
            }
            // Without the name, because notes end up in the system journal.
            let note = "A file you opened was shared with the app, read only";
            if !self.notes.iter().any(|n| n == note) {
                self.notes.push(note.into());
            }
            self.mounts.push(Mount::ReadOnly(real, path));
        }
    }

    /// Hides PermiTux's settings and other applications' private folders, last,
    /// so that no shared folder can bring them back.
    fn protect_own_files(&mut self) -> Result<(), String> {
        for d in self.r.paths.own_dirs() {
            let real = fs::canonicalize(d)
                .map_err(|e| format!("cannot protect PermiTux's own folder {}: {e}", d.display()))?;
            if self.visible(&real) {
                self.mounts.push(Mount::Hidden(real));
            }
        }
        // An unpacked AppImage lives in the data directory just hidden.
        if self.r.program.starts_with(&self.r.paths.data) {
            self.ro(self.r.program);
        }
        Ok(())
    }
}

/// The file behind a launch argument: a path or a `file://` address.
fn local_path(arg: &str) -> Option<PathBuf> {
    let path = match arg.strip_prefix("file://") {
        Some(rest) => percent_decode(rest.strip_prefix("localhost").unwrap_or(rest))?,
        None => arg.to_owned(),
    };
    Some(PathBuf::from(path)).filter(|p| {
        p.is_absolute() && p.components().all(|c| !matches!(c, std::path::Component::ParentDir))
    })
}

fn percent_decode(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok()
}

/// For a program inside the home directory: what to show so that it can start.
fn program_location(program: &Path, home: &Path) -> Option<PathBuf> {
    if !program.starts_with(home) {
        return None;
    }
    let parent = program.parent()?;
    let dir = if parent.file_name().is_some_and(|n| n == "bin") { parent.parent()? } else { parent };
    let shared = ["", "Downloads", "Desktop", "Documents", ".local", ".local/share", ".config", "Applications", "AppImages"];
    if shared.iter().any(|s| home.join(s) == dir) { Some(program.to_owned()) } else { Some(dir.to_owned()) }
}

/// Settings and data folders that belong to an application, found by name.
/// Shown to the user, because matching by name can only be a good guess.
pub fn existing_app_data(app: &App, paths: &Paths) -> Vec<PathBuf> {
    // Names that would hand over something much bigger than one app's settings.
    const NEVER: [&str; 22] = [
        "permitux", "autostart", "systemd", "ssh", "gnupg", "config", "local", "cache", "applications", "kde", "gtk",
        "dconf", "fish", "zsh", "bash", "sh", "env", "python", "python3", "java", "flatpak", "keyrings",
    ];
    let mut names: Vec<String> = Vec::new();
    let mut add = |n: &str| {
        let n = n.to_lowercase();
        if n.len() > 1 && !NEVER.contains(&n.as_str()) && !n.contains('/') && !names.contains(&n) {
            names.push(n);
        }
    };
    add(&app.id);
    add(app.id.rsplit('.').next().unwrap_or_default());
    add(&app.name);
    if let Some(c) = &app.wm_class {
        add(c);
    }
    if let Some(p) = app.program.as_deref().and_then(Path::file_name) {
        add(&p.to_string_lossy());
    }
    if let Some(p) = app.argv.first().and_then(|p| Path::new(p).file_name()) {
        add(p.to_string_lossy().trim_end_matches("-stable"));
    }
    // Applications that keep their data under another name.
    for (app_name, data_name) in
        [("firefox", "mozilla"), ("code", "vscode"), ("thunderbird", "thunderbird"), ("steam", "steam")]
    {
        if names.iter().any(|n| n == app_name) && !names.iter().any(|n| n == data_name) {
            names.push(data_name.into());
        }
    }
    let mut out = Vec::new();
    for (base, dotted) in [(".config", false), (".local/share", false), (".local/state", false), (".cache", false), ("", true)] {
        for e in fs::read_dir(paths.home.join(base)).into_iter().flatten().flatten() {
            // Real directories only: a link could lead anywhere.
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_lowercase();
            let name = if dotted { name.strip_prefix('.').unwrap_or_default() } else { &name };
            if names.iter().any(|n| n == name) {
                out.push(e.path());
            }
        }
    }
    out.sort();
    out
}

fn session_rules(app: &App, p: &Policy) -> Vec<String> {
    let mut r: Vec<String> = vec!["--filter".into()];
    for name in [
        "org.freedesktop.Notifications",
        "org.kde.StatusNotifierWatcher",
        "com.canonical.AppMenu.Registrar",
        "org.freedesktop.ScreenSaver",
        "org.fcitx.Fcitx5",
        "org.freedesktop.portal.Fcitx",
        "org.freedesktop.portal.IBus",
    ] {
        r.push(format!("--talk={name}"));
    }
    r.push("--own=org.mpris.MediaPlayer2.*".into());
    if crate::flatpak::valid_app_id(&app.id) {
        r.push(format!("--own={}.*", app.id));
    }
    // Some toolkits put their process number in the name. Numbers are small and
    // predictable inside the sandbox's own process list.
    for n in 2..=24 {
        r.push(format!("--own=org.kde.StatusNotifierItem-{n}-1"));
        if crate::flatpak::valid_app_id(&app.id) {
            r.push(format!("--own={}-{n}", app.id));
        }
    }
    if p.privacy.keyring {
        r.extend(KEYRING_NAMES.iter().map(|n| format!("--talk={n}")));
    }
    let mut portals = vec!["Settings", "Notification", "Inhibit", "FileChooser", "MemoryMonitor", "PowerProfileMonitor"];
    if p.network.access != NetworkAccess::Blocked {
        // Opening a web page in the browser would carry data out of an offline app.
        portals.extend(["OpenURI", "NetworkMonitor", "ProxyResolver"]);
    }
    if p.hardware.camera {
        portals.push("Camera");
    }
    if p.hardware.printers {
        portals.push("Print");
    }
    if p.hardware.screen_capture {
        portals.extend(["ScreenCast", "Screenshot", "RemoteDesktop"]);
    }
    if p.privacy.keyring {
        portals.push("Secret");
    }
    let desktop = "org.freedesktop.portal.Desktop";
    for i in portals {
        r.push(format!("--call={desktop}=org.freedesktop.portal.{i}.*@/org/freedesktop/portal/desktop"));
    }
    for i in ["org.freedesktop.DBus.Properties.*", "org.freedesktop.DBus.Introspectable.*"] {
        r.push(format!("--call={desktop}={i}@/org/freedesktop/portal/desktop"));
    }
    for i in ["Request", "Session"] {
        r.push(format!("--call={desktop}=org.freedesktop.portal.{i}.*"));
    }
    r.push(format!("--broadcast={desktop}=*"));
    r
}

fn system_rules(p: &Policy) -> Vec<String> {
    let mut r: Vec<String> = vec!["--filter".into(), "--talk=org.freedesktop.UPower".into()];
    r.push(
        "--call=org.freedesktop.login1=org.freedesktop.login1.Manager.Inhibit@/org/freedesktop/login1".into(),
    );
    if p.hardware.bluetooth {
        r.push("--talk=org.bluez".into());
    }
    if p.network.access != NetworkAccess::Blocked {
        for m in ["Get", "GetAll"] {
            r.push(format!("--call=org.freedesktop.NetworkManager=org.freedesktop.DBus.Properties.{m}"));
        }
        r.push("--broadcast=org.freedesktop.NetworkManager=*".into());
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_arguments_to_paths() {
        assert_eq!(local_path("file:///a%20b/c"), Some("/a b/c".into()));
        assert_eq!(local_path("/a/b"), Some("/a/b".into()));
        assert_eq!(local_path("https://x/y"), None);
        assert_eq!(local_path("--flag"), None);
        assert_eq!(local_path("file:///a/../etc"), None);
        assert_eq!(local_path("file:///%zz"), None);
    }

    #[test]
    fn swapped_custom_folder_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let paths = crate::discovery::tests::fixture(d.path());
        let work = paths.home.join("work");
        assert_eq!(verify_custom(&work, &paths), Ok(None));
        fs::create_dir(&work).unwrap();
        assert_eq!(verify_custom(&work, &paths), Ok(Some(work.clone())));
        fs::remove_dir(&work).unwrap();
        std::os::unix::fs::symlink(paths.home.join(".local"), &work).unwrap();
        assert!(verify_custom(&work, &paths).is_err());
        assert!(verify_custom(&paths.home, &paths).is_err());
    }

    #[test]
    fn program_in_home_shows_as_little_as_possible() {
        let h = Path::new("/home/u");
        let at = |p: &str| program_location(Path::new(p), h);
        assert_eq!(at("/usr/bin/x"), None);
        assert_eq!(at("/home/u/.local/bin/x"), Some("/home/u/.local/bin/x".into()));
        assert_eq!(at("/home/u/bin/x"), Some("/home/u/bin/x".into()));
        assert_eq!(at("/home/u/Downloads/a.AppImage"), Some("/home/u/Downloads/a.AppImage".into()));
        assert_eq!(at("/home/u/opt/tool/bin/x"), Some("/home/u/opt/tool".into()));
    }

    #[test]
    fn app_data_never_follows_links_or_takes_shared_names() {
        let d = tempfile::tempdir().unwrap();
        let paths = crate::discovery::tests::fixture(d.path());
        let mut app = crate::discovery::find(&paths, "demo").unwrap();
        for dir in [".config/Demo", ".config/autostart", ".demo", ".cache/other"] {
            fs::create_dir_all(paths.home.join(dir)).unwrap();
        }
        fs::create_dir_all(paths.home.join(".local/state")).unwrap();
        std::os::unix::fs::symlink(&paths.home, paths.home.join(".local/state/demo")).unwrap();
        assert_eq!(
            existing_app_data(&app, &paths),
            [paths.home.join(".config/Demo"), paths.home.join(".demo")]
        );
        app.id = "autostart".into();
        app.name = "autostart".into();
        assert!(existing_app_data(&app, &paths).is_empty());
    }

    #[test]
    fn offline_apps_cannot_ask_the_browser_to_go_online() {
        let d = tempfile::tempdir().unwrap();
        let paths = crate::discovery::tests::fixture(d.path());
        let app = crate::discovery::find(&paths, "demo").unwrap();
        let mut p = Policy::default();
        assert!(session_rules(&app, &p).iter().any(|r| r.contains("OpenURI")));
        p.network.access = NetworkAccess::Blocked;
        p.hardware.screen_capture = false;
        let rules = session_rules(&app, &p);
        for word in ["OpenURI", "ScreenCast", "systemd1", "org.freedesktop.Flatpak"] {
            assert!(!rules.iter().any(|r| r.contains(word)), "{word}");
        }
        assert_eq!(rules[0], "--filter");
    }
}
