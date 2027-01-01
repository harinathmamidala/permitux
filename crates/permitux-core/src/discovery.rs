//! Finding installed applications through their desktop entries, plus AppImages
//! that have none.

use crate::appimage;
use crate::caps::find_in_path;
use crate::desktop_entry::{self, DesktopEntry, FieldContext, Group};
use crate::integration::{MANAGED_KEY, OWN_ID};
use crate::paths::Paths;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Native,
    AppImage { path: PathBuf },
    Flatpak { app_id: String },
    Snap { name: String },
    /// The launcher only asks some other program or service to start the real
    /// application, so nothing set here would reach it.
    Indirect { reason: String },
}

impl Kind {
    pub fn label(&self) -> &'static str {
        match self {
            Kind::Native => "Native",
            Kind::AppImage { .. } => "AppImage",
            Kind::Flatpak { .. } => "Flatpak",
            Kind::Snap { .. } => "Snap",
            Kind::Indirect { .. } => "Shortcut",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub id: String,
    pub name: String,
    pub argv: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct App {
    /// Desktop-file ID without `.desktop`; the key for all settings.
    pub id: String,
    pub name: String,
    pub description: String,
    pub icon: Option<String>,
    pub kind: Kind,
    /// The original launcher. `None` for an AppImage found without one.
    pub desktop_file: Option<PathBuf>,
    /// Launch arguments with field codes still in place.
    pub argv: Vec<String>,
    /// The file that is executed, resolved.
    pub program: Option<PathBuf>,
    pub working_dir: Option<PathBuf>,
    pub terminal: bool,
    /// Not meant for application menus (settings modules, handlers).
    pub hidden: bool,
    pub wm_class: Option<String>,
    pub actions: Vec<Action>,
}

impl App {
    pub fn command(
        &self,
        action: Option<&str>,
        files: &[String],
    ) -> Result<Vec<String>, String> {
        let argv = match action {
            None => &self.argv,
            Some(id) => {
                &self
                    .actions
                    .iter()
                    .find(|a| a.id == id)
                    .ok_or_else(|| format!("{} has no action called \"{id}\"", self.name))?
                    .argv
            }
        };
        let desktop_file = self.desktop_file.as_deref().map(Path::to_string_lossy);
        let ctx = FieldContext {
            name: &self.name,
            icon: self.icon.as_deref(),
            desktop_file: desktop_file.as_deref(),
        };
        desktop_entry::expand_exec(argv, files, &ctx).map_err(|e| e.to_string())
    }

    /// Where the application came from, in words.
    pub fn source(&self, paths: &Paths) -> &'static str {
        match &self.kind {
            Kind::Flatpak { .. } => "Flatpak",
            Kind::Snap { .. } => "Snap Store",
            Kind::AppImage { .. } => "AppImage file",
            _ => match &self.program {
                Some(p) if p.starts_with(&paths.home) => "Installed in your home folder",
                Some(p) if p.starts_with("/opt") || p.starts_with("/usr/local") => "Installed by hand or vendor package",
                _ => "System package",
            },
        }
    }

    /// Whether the original launcher sits where PermiTux would put its own.
    pub fn launcher_is_user_owned(&self, paths: &Paths) -> bool {
        self.desktop_file.as_ref().is_some_and(|f| f.starts_with(paths.user_applications()))
    }
}

/// All applications, sorted by name.
pub fn discover(paths: &Paths) -> Vec<App> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .unwrap_or_default();
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let mut apps: HashMap<String, App> = HashMap::new();
    let mut masked: HashSet<String> = HashSet::new();

    for dir in &paths.data_dirs {
        let root = dir.join("applications");
        let mut files = Vec::new();
        collect_desktop_files(&root, &root, 0, &mut files);
        for (id, file) in files {
            if id == OWN_ID || apps.contains_key(&id) || masked.contains(&id) {
                continue;
            }
            // Dangling links and unreadable files are common; they are not apps.
            let Ok(text) = fs::read_to_string(&file) else { continue };
            let entry = DesktopEntry::parse(&text);
            let Some(main) = entry.main() else { continue };
            if main.get(MANAGED_KEY).is_some() {
                continue; // Our own launcher: keep looking for the original.
            }
            if main.bool("Hidden") {
                masked.insert(id);
                continue;
            }
            match from_entry(&id, &file, &entry, main, &locale, &desktop) {
                Some(app) => {
                    apps.insert(id, app);
                }
                None => {
                    masked.insert(id);
                }
            }
        }
    }

    let known: HashSet<PathBuf> = apps
        .values()
        .filter_map(|a| match &a.kind {
            Kind::AppImage { path } => Some(path.clone()),
            _ => None,
        })
        .collect();
    for path in appimage::find_loose(paths) {
        if !known.contains(&path) {
            let app = from_loose_appimage(path);
            apps.insert(app.id.clone(), app);
        }
    }

    let mut list: Vec<App> = apps.into_values().collect();
    list.sort_by_key(|a| (a.name.to_lowercase(), a.id.clone()));
    list
}

pub fn find(paths: &Paths, id: &str) -> Option<App> {
    discover(paths).into_iter().find(|a| a.id == id)
}

fn collect_desktop_files(root: &Path, dir: &Path, depth: u8, out: &mut Vec<(String, PathBuf)>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() && depth < 4 {
            collect_desktop_files(root, &path, depth + 1, out);
        } else if path.extension().is_some_and(|e| e == "desktop")
            && let Ok(relative) = path.strip_prefix(root)
            && let Some(relative) = relative.to_str()
        {
            // The specification turns sub-directories into dashes.
            let id = relative.trim_end_matches(".desktop").replace('/', "-");
            if !id.is_empty() {
                out.push((id, path));
            }
        }
    }
}

fn from_entry(
    id: &str,
    file: &Path,
    entry: &DesktopEntry,
    main: &Group,
    locale: &str,
    desktop: &str,
) -> Option<App> {
    if main.get("Type") != Some("Application") {
        return None;
    }
    if let Some(try_exec) = main.get("TryExec").map(desktop_entry::unescape).filter(|t| !t.is_empty()) {
        find_in_path(&try_exec)?;
    }
    let argv = desktop_entry::split_exec(main.get("Exec")?).ok()?;
    let program = program_of(&argv).and_then(find_in_path).and_then(|p| fs::canonicalize(p).ok());
    let kind = classify(&argv, main, program.as_deref());
    if program.is_none() && !matches!(kind, Kind::Flatpak { .. } | Kind::Snap { .. }) {
        return None; // The launcher points to something that is not installed.
    }
    let current: Vec<&str> = desktop.split(':').collect();
    let only = main.list("OnlyShowIn");
    let wrong_desktop = (!only.is_empty() && !only.iter().any(|d| current.contains(&d.as_str())))
        || main.list("NotShowIn").iter().any(|d| current.contains(&d.as_str()));
    let actions = main
        .list("Actions")
        .into_iter()
        .filter_map(|aid| {
            let g = entry.action(&aid)?;
            Some(Action {
                name: g.localized("Name", locale)?,
                argv: desktop_entry::split_exec(g.get("Exec")?).ok()?,
                id: aid,
            })
        })
        .collect();
    Some(App {
        id: id.to_owned(),
        name: main.localized("Name", locale).unwrap_or_else(|| id.to_owned()),
        description: main
            .localized("Comment", locale)
            .or_else(|| main.localized("GenericName", locale))
            .unwrap_or_default(),
        icon: main.localized("Icon", locale),
        kind,
        desktop_file: Some(file.to_owned()),
        argv,
        program,
        working_dir: main.get("Path").map(desktop_entry::unescape).filter(|p| p.starts_with('/')).map(PathBuf::from),
        terminal: main.bool("Terminal"),
        hidden: main.bool("NoDisplay") || wrong_desktop,
        wm_class: main.get("StartupWMClass").map(str::to_owned),
        actions,
    })
}

/// The program in an argument list, looking through an `env VAR=value` prefix.
fn program_of(argv: &[String]) -> Option<&str> {
    let first = argv.first()?;
    if Path::new(first).file_name()? != "env" {
        return Some(first);
    }
    argv[1..].iter().find(|a| !a.contains('=') && !a.starts_with('-')).map(String::as_str)
}

fn classify(argv: &[String], main: &Group, program: Option<&Path>) -> Kind {
    let Some(name) = program_of(argv) else { return Kind::Native };
    let base = Path::new(name).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let rest: Vec<&str> =
        argv.iter().skip_while(|a| a.as_str() != name).skip(1).map(String::as_str).collect();
    let indirect = |reason: &str| Kind::Indirect { reason: reason.to_owned() };

    if base == "flatpak" && rest.first() == Some(&"run") {
        let app = rest[1..].iter().find(|a| !a.starts_with('-'));
        return match app.filter(|a| crate::flatpak::valid_app_id(a)) {
            Some(app) => Kind::Flatpak { app_id: app.to_string() },
            None => indirect("PermiTux does not understand this Flatpak launcher"),
        };
    }
    if let Some(snap) = main.get("X-SnapInstanceName") {
        return Kind::Snap { name: snap.to_owned() };
    }
    if name.starts_with("/snap/bin/") || (base == "snap" && rest.first() == Some(&"run")) {
        let snap = if base == "snap" { rest.get(1).copied().unwrap_or_default() } else { &base };
        return Kind::Snap { name: snap.split('.').next().unwrap_or_default().to_owned() };
    }
    match base.as_str() {
        "waydroid" => return indirect("This Android app runs inside Waydroid, which is managed by a system service"),
        "steam" if rest.iter().any(|a| a.starts_with("steam://")) => {
            return indirect("This shortcut asks Steam to start a game. Set permissions for Steam instead");
        }
        "distrobox" | "distrobox-enter" | "toolbox" | "podman" | "docker" => {
            return indirect("This application runs inside a container with its own rules");
        }
        "pkexec" | "sudo" | "gksu" | "gksudo" | "kdesu" | "run0" => {
            return indirect("This application starts as administrator, which a user sandbox cannot do");
        }
        "xdg-open" | "gio" | "gtk-launch" | "kioclient" | "dbus-send" | "gdbus" | "busctl" => {
            return indirect("This shortcut asks another program to open something");
        }
        _ => {}
    }
    match program {
        Some(p) if appimage::is_appimage(p) => Kind::AppImage { path: p.to_owned() },
        _ => Kind::Native,
    }
}

fn from_loose_appimage(path: PathBuf) -> App {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    // "Krita-5.2-x86_64" -> "Krita"
    let name: String = stem
        .split(['-', '_'])
        .take_while(|part| !part.starts_with(|c: char| c.is_ascii_digit()) && *part != "x86")
        .collect::<Vec<_>>()
        .join(" ");
    let name = if name.is_empty() { stem } else { name };
    App {
        id: format!("appimage-{:016x}", appimage::fnv1a(path.as_os_str().as_encoded_bytes())),
        name,
        description: format!("AppImage without a launcher: {}", path.display()),
        icon: None,
        argv: vec![path.to_string_lossy().into_owned(), "%F".into()],
        program: Some(path.clone()),
        kind: Kind::AppImage { path },
        desktop_file: None,
        working_dir: None,
        terminal: false,
        hidden: false,
        wm_class: None,
        actions: Vec::new(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn kind_of(exec: &str) -> Kind {
        let argv = desktop_entry::split_exec(exec).unwrap();
        classify(&argv, &Group::default(), None)
    }

    #[test]
    fn classification() {
        assert_eq!(
            kind_of("/usr/bin/flatpak run --branch=stable --command=firefox --file-forwarding org.mozilla.firefox @@u %u @@"),
            Kind::Flatpak { app_id: "org.mozilla.firefox".into() }
        );
        assert_eq!(
            kind_of("env BAMF_DESKTOP_FILE_HINT=/x /snap/bin/spotify.client %U"),
            Kind::Snap { name: "spotify".into() }
        );
        assert!(matches!(kind_of("waydroid app launch x"), Kind::Indirect { .. }));
        assert!(matches!(kind_of("steam steam://rungameid/1"), Kind::Indirect { .. }));
        assert_eq!(kind_of("steam %U"), Kind::Native);
        assert_eq!(kind_of("blender %f"), Kind::Native);
    }

    /// A private set of directories with one system application.
    pub fn fixture(dir: &Path) -> Paths {
        let sys = dir.join("sys");
        fs::create_dir_all(sys.join("applications/kde")).unwrap();
        fs::create_dir_all(dir.join("home/.local/share/applications")).unwrap();
        fs::write(
            sys.join("applications/demo.desktop"),
            "[Desktop Entry]\nType=Application\nName=Demo\nExec=/bin/sh -c true %U\nDBusActivatable=true\nActions=new;\n\n\
             [Desktop Action new]\nName=New Window\nExec=/bin/sh --new\n",
        )
        .unwrap();
        fs::write(
            sys.join("applications/kde/tool.desktop"),
            "[Desktop Entry]\nType=Application\nName=Tool\nExec=/bin/sh\n",
        )
        .unwrap();
        std::os::unix::fs::symlink("/nonexistent", sys.join("applications/dead.desktop")).unwrap();
        let home = dir.join("home");
        let mut paths = Paths::from_lookup(|k| match k {
            "HOME" => Some(home.clone().into()),
            "XDG_RUNTIME_DIR" => Some(dir.join("run").into()),
            _ => None,
        })
        .unwrap();
        paths.data_dirs = vec![paths.xdg_data.clone(), sys];
        paths
    }

    #[test]
    fn discovers_and_ignores_broken_entries() {
        let dir = tempfile::tempdir().unwrap();
        let paths = fixture(dir.path());
        // A packaged PermiTux has an ordinary system-wide entry of its own.
        fs::write(
            paths.data_dirs[1].join(format!("applications/{OWN_ID}.desktop")),
            "[Desktop Entry]\nType=Application\nName=PermiTux\nExec=/bin/sh\n",
        )
        .unwrap();
        let ids: Vec<_> = discover(&paths).into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["demo", "kde-tool"]);
    }

    #[test]
    fn user_entry_wins_and_hidden_masks() {
        let dir = tempfile::tempdir().unwrap();
        let paths = fixture(dir.path());
        let user = paths.user_applications();
        fs::write(user.join("demo.desktop"), "[Desktop Entry]\nType=Application\nName=Mine\nExec=/bin/sh\n").unwrap();
        fs::write(user.join("kde-tool.desktop"), "[Desktop Entry]\nHidden=true\n").unwrap();
        let apps = discover(&paths);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "Mine");
        assert!(apps[0].launcher_is_user_owned(&paths));
    }
}
