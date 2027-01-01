//! Right-click entries and launchers in the user's own data directory.
//!
//! A launcher with the same ID in `~/.local/share/applications` takes the place
//! of the system one. That is the standard per-user override: removing the file
//! brings the original back. PermiTux writes, replaces and removes only files
//! that carry its marker and that nobody has changed since.

use crate::appimage::fnv1a;
use crate::caps::Capabilities;
use crate::desktop_entry::{DesktopEntry, Group, MAIN, escape, file_field_code, quote_exec_arg};
use crate::discovery::{App, Kind};
use crate::gpu::{self, Gpu};
use crate::paths::{Paths, file_stem, write_atomic};
use crate::policy::*;
use crate::store::{BATTERY, PERFORMANCE, STRICT, Settings, Store};
use crate::support::{Feature, required, support};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const MANAGED_KEY: &str = "X-PermiTux-Digest";
pub const APP_KEY: &str = "X-PermiTux-App";
const SERVICE_MENU: &str = "permitux.desktop";
/// PermiTux's own application ID, which is never offered as an app to restrict.
pub const OWN_ID: &str = "io.github.harinathmamidala.PermiTux";
/// PermiTux's own entry in the application menu.
const OWN_LAUNCHER: &str = "io.github.harinathmamidala.PermiTux.desktop";

/// One right-click entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuAction {
    pub id: String,
    pub label: String,
    /// Arguments for the launcher's `run` command, or `None` for "configure".
    pub args: Option<Vec<String>>,
}

fn act(id: &str, label: &str, args: [&str; 2]) -> MenuAction {
    MenuAction { id: format!("permitux-{id}"), label: label.into(), args: Some(args.map(str::to_owned).into()) }
}

fn net_off() -> MenuAction {
    act("net-off", "Open without Internet", ["--network", "off"])
}

fn net_on() -> MenuAction {
    act("net-on", "Open with Internet", ["--network", "on"])
}

fn files_restricted() -> MenuAction {
    act("files-restricted", "Open with Restricted Filesystem", ["--files", "restricted"])
}

fn files_ro() -> MenuAction {
    act("files-ro", "Open with Read-only Filesystem", ["--files", "read-only"])
}

fn configure() -> MenuAction {
    MenuAction { id: "permitux-configure".into(), label: "Configure Permissions".into(), args: None }
}

fn gpu_action(gpu: &Gpu, name: &str) -> MenuAction {
    let id = format!("gpu-{}", gpu.pci.replace([':', '.'], "-"));
    act(&id, &format!("Open with {name}"), ["--gpu", &gpu.pci])
}

/// The entries that do something for this application and differ from what a
/// normal launch already does.
pub fn menu_actions(app: &App, caps: &Capabilities, saved: &Policy, settings: &Settings) -> Vec<MenuAction> {
    let ok = |f| support(app, caps, f).available();
    let mut out = Vec::new();
    if settings.menu_gpu && ok(Feature::Gpu) {
        let usual = if saved.gpu == GpuChoice::Default { &settings.gpu } else { &saved.gpu };
        let current = gpu::resolve(usual, &caps.gpus).ok().flatten();
        for (g, name) in gpu::choices(&caps.gpus) {
            if current != Some(g) {
                out.push(gpu_action(g, &name));
            }
        }
        if !matches!(usual, GpuChoice::Default | GpuChoice::Both) {
            out.push(act("gpu-both", &format!("Open with {}", gpu::all_label(&caps.gpus)), ["--gpu", "both"]));
        }
    }
    if settings.menu_network && ok(Feature::NetworkBlock) {
        out.push(if saved.network.access == NetworkAccess::Allowed {
            net_off()
        } else {
            net_on()
        });
    }
    if settings.menu_files && ok(Feature::Files) {
        if saved.files.home != HomeAccess::Private {
            out.push(files_restricted());
        }
        if saved.files.home != HomeAccess::ReadOnly {
            out.push(files_ro());
        }
        if saved.restricts_files() {
            out.push(act("files-full", "Open with Full Filesystem", ["--files", "full"]));
        }
    }
    if settings.menu_profiles {
        let builtin = crate::store::builtin_profiles();
        for (id, action, label) in [
            (STRICT, "strict", "Open in Strict Isolation"),
            (PERFORMANCE, "performance", "Open in Performance Mode"),
            (BATTERY, "battery", "Open in Battery Saver Mode"),
        ] {
            let Some(p) = builtin.iter().find(|p| p.id == id) else { continue };
            let needs = required(&p.policy);
            let blocked =
                needs.iter().any(|f| !ok(*f) && !f.is_preference() && !f.covered_by_platform(app));
            let useful = needs.iter().any(|f| ok(*f));
            if !blocked && useful && p.policy != *saved {
                out.push(act(action, label, ["--profile", id]));
            }
        }
    }
    out.push(configure());
    out
}

#[derive(Debug, Default)]
pub struct Report {
    pub written: Vec<PathBuf>,
    pub removed: Vec<PathBuf>,
    /// Files that are not PermiTux's (any more) and were left alone.
    pub skipped: Vec<PathBuf>,
    pub errors: Vec<String>,
}

pub struct Programs {
    pub launcher: PathBuf,
    pub gui: PathBuf,
}

impl Programs {
    /// The two programs are always installed side by side.
    pub fn locate() -> io::Result<Self> {
        let exe = fs::canonicalize(std::env::current_exe()?)?;
        let dir = exe.parent().ok_or_else(|| io::Error::other("program has no directory"))?;
        Ok(Self { launcher: dir.join("permitux-launch"), gui: dir.join("permitux") })
    }
}

fn exec_line(program: &Path, args: &[&str]) -> String {
    let mut line = quote_exec_arg(&program.to_string_lossy());
    for a in args {
        line.push(' ');
        line.push_str(&quote_exec_arg(a));
    }
    line
}

/// A line that starts an application. Everything after the `--` is for the
/// application, including what other programs add to the line themselves.
fn start_line(program: &Path, args: &[&str], field_code: Option<&str>) -> String {
    let line = exec_line(program, args);
    match field_code {
        Some(code) => format!("{line} -- {code}"),
        None => format!("{line} --"),
    }
}

/// Whether the application's normal launcher is replaced, or a second one added.
pub fn is_companion(app: &App, paths: &Paths) -> bool {
    app.desktop_file.is_none() || app.launcher_is_user_owned(paths)
}

fn launcher_path(app: &App, paths: &Paths) -> PathBuf {
    let prefix = if is_companion(app, paths) { "permitux-" } else { "" };
    paths.user_applications().join(format!("{prefix}{}.desktop", file_stem(&app.id)))
}

fn launcher(app: &App, paths: &Paths, actions: &[MenuAction], programs: &Programs) -> io::Result<DesktopEntry> {
    let mut entry = match &app.desktop_file {
        Some(f) => DesktopEntry::parse(&fs::read_to_string(f)?),
        None => DesktopEntry {
            groups: vec![Group {
                name: MAIN.into(),
                entries: [("Type", "Application"), ("Name", &escape(&app.name)), ("Icon", "application-x-executable")]
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .into(),
            }],
        },
    };
    let code = file_field_code(&app.argv);
    for a in &app.actions {
        if let Some(g) = entry.group_mut(&format!("Desktop Action {}", a.id)) {
            let code = file_field_code(&a.argv);
            g.set("Exec", start_line(&programs.launcher, &["run", "--app", &app.id, "--action", &a.id], code));
        }
    }
    let companion = is_companion(app, paths);
    let main = entry.group_mut(MAIN).ok_or_else(|| io::Error::other("the launcher has no main section"))?;
    main.set("Exec", start_line(&programs.launcher, &["run", "--app", &app.id], code));
    // D-Bus activation would start the app directly and skip its restrictions.
    main.remove("DBusActivatable");
    main.set(APP_KEY, escape(&app.id));
    if companion {
        for (k, v) in &mut main.entries {
            if k == "Name" || k.starts_with("Name[") {
                v.push_str(" (PermiTux)");
            }
        }
        // Two launchers for the same file types would only confuse "Open with".
        main.remove("MimeType");
    }
    let mut ids = main.list("Actions");
    ids.extend(actions.iter().map(|a| a.id.clone()));
    if !ids.is_empty() {
        main.set("Actions", ids.join(";") + ";");
    }
    for a in actions {
        let exec = match &a.args {
            Some(extra) => {
                let args: Vec<&str> =
                    ["run", "--app", &app.id].into_iter().chain(extra.iter().map(String::as_str)).collect();
                start_line(&programs.launcher, &args, code)
            }
            None => exec_line(&programs.gui, &["--app", &app.id]),
        };
        entry.groups.push(Group {
            name: format!("Desktop Action {}", a.id),
            entries: vec![("Name".into(), format!("PermiTux: {}", a.label)), ("Exec".into(), exec)],
        });
    }
    Ok(entry)
}

/// The text with the marker added. The digest covers everything else.
fn seal(mut entry: DesktopEntry) -> String {
    if let Some(main) = entry.group_mut(MAIN) {
        main.remove(MANAGED_KEY);
    }
    let digest = format!("{:016x}", fnv1a(entry.to_string().as_bytes()));
    if let Some(main) = entry.group_mut(MAIN) {
        main.set(MANAGED_KEY, digest);
    }
    entry.to_string()
}

#[derive(Debug, PartialEq, Eq)]
enum Ownership {
    Absent,
    Ours,
    /// Somebody else's, a link, or ours but edited since.
    Foreign,
}

fn ownership(path: &Path) -> Ownership {
    let Ok(meta) = fs::symlink_metadata(path) else { return Ownership::Absent };
    if !meta.is_file() {
        return Ownership::Foreign;
    }
    let Ok(text) = fs::read_to_string(path) else { return Ownership::Foreign };
    let entry = DesktopEntry::parse(&text);
    match entry.main().and_then(|m| m.get(MANAGED_KEY)) {
        Some(_) if seal(entry.clone()) == text => Ownership::Ours,
        _ => Ownership::Foreign,
    }
}

/// Every file in PermiTux's target directories that carries its marker.
fn marked_files(paths: &Paths) -> Vec<PathBuf> {
    [paths.user_applications(), paths.service_menus()]
        .iter()
        .flat_map(|d| fs::read_dir(d).into_iter().flatten().flatten())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "desktop"))
        .filter(|p| p.file_name().is_some_and(|n| n != OWN_LAUNCHER))
        .filter(|p| {
            fs::read_to_string(p).is_ok_and(|t| DesktopEntry::parse(&t).main().is_some_and(|m| m.get(MANAGED_KEY).is_some()))
        })
        .collect()
}

/// Brings generated files in line with the saved settings. Safe to repeat.
pub fn sync(paths: &Paths, apps: &[App], caps: &Capabilities, store: &Store, programs: &Programs) -> Report {
    let mut report = Report::default();
    let settings = match store.settings() {
        Ok(s) => s,
        Err(e) => {
            report.errors.push(e.to_string());
            return report;
        }
    };
    let mut wanted: BTreeMap<PathBuf, (String, u32)> = BTreeMap::new();
    let one_card = gpu::resolve(&settings.gpu, &caps.gpus).is_ok_and(|g| g.is_some());
    for app in apps {
        // A damaged file still counts as configured: the launcher then refuses
        // to start the app, which is better than quietly dropping its limits.
        let configured = !matches!(store.app(&app.id), Ok(None));
        let listed = !app.hidden && app.desktop_file.is_some();
        let menu = configured || (settings.menu_for_all && listed);
        // One card for all apps only reaches those that start through PermiTux. It
        // is no reason to show a second entry beside a launcher of the user's.
        let needed = menu || (one_card && listed && !is_companion(app, paths));
        if matches!(app.kind, Kind::Indirect { .. }) || !needed {
            continue;
        }
        let saved = store.effective_policy(&app.id).unwrap_or_default();
        let actions = if menu { menu_actions(app, caps, &saved, &settings) } else { Vec::new() };
        match launcher(app, paths, &actions, programs) {
            Ok(entry) => {
                wanted.insert(launcher_path(app, paths), (seal(entry), 0o644));
            }
            Err(e) => report.errors.push(format!("{}: {e}", app.name)),
        }
    }
    if settings.kde_submenu {
        // KDE only runs service menus from the home folder that are executable.
        wanted.insert(paths.service_menus().join(SERVICE_MENU), (seal(service_menu(caps, &settings, programs)), 0o755));
    }

    for path in marked_files(paths) {
        // A configured app that is missing for now (an unmounted drive, an
        // update in progress) keeps its launcher.
        if !wanted.contains_key(&path) && !still_configured(&path, store) {
            remove_own(&path, &mut report);
        }
    }
    for (path, (text, mode)) in wanted {
        match ownership(&path) {
            Ownership::Foreign => report.skipped.push(path),
            Ownership::Ours if fs::read_to_string(&path).is_ok_and(|t| t == text) => {}
            _ => {
                let result = path
                    .parent()
                    .map_or(Ok(()), fs::create_dir_all)
                    .and_then(|()| write_atomic(&path, text.as_bytes(), mode));
                match result {
                    Ok(()) => report.written.push(path),
                    Err(e) => report.errors.push(format!("{}: {e}", path.display())),
                }
            }
        }
    }
    report
}

fn still_configured(path: &Path, store: &Store) -> bool {
    let Ok(text) = fs::read_to_string(path) else { return false };
    DesktopEntry::parse(&text)
        .main()
        .and_then(|m| m.get(APP_KEY))
        .is_some_and(|id| !matches!(store.app(&crate::desktop_entry::unescape(id)), Ok(None)))
}

fn remove_own(path: &Path, report: &mut Report) {
    match ownership(path) {
        Ownership::Ours => match fs::remove_file(path) {
            Ok(()) => report.removed.push(path.into()),
            Err(e) => report.errors.push(format!("{}: {e}", path.display())),
        },
        Ownership::Foreign => report.skipped.push(path.into()),
        Ownership::Absent => {}
    }
}

fn bin_dir(paths: &Paths) -> PathBuf {
    paths.home.join(".local/bin")
}

/// Copies both programs to `~/.local/bin` and adds PermiTux to the application
/// menu. Generated launchers need a location that does not move.
pub fn install(paths: &Paths, from: &Programs) -> io::Result<Programs> {
    let bin = bin_dir(paths);
    fs::create_dir_all(&bin)?;
    fs::create_dir_all(paths.user_applications())?;
    let to = Programs { launcher: bin.join("permitux-launch"), gui: bin.join("permitux") };
    let entry_path = paths.user_applications().join(OWN_LAUNCHER);
    // Our entry vouches for the two programs beside it.
    let owned = match ownership(&entry_path) {
        Ownership::Foreign => return Err(taken(&entry_path)),
        Ownership::Ours => true,
        Ownership::Absent => false,
    };
    for (src, dst) in [(&from.launcher, &to.launcher), (&from.gui, &to.gui)] {
        if src == dst {
            continue;
        }
        if fs::symlink_metadata(dst).is_ok() && !owned {
            return Err(taken(dst));
        }
        write_atomic(dst, &fs::read(src)?, 0o755)?;
    }
    let entry = DesktopEntry {
        groups: vec![Group {
            name: MAIN.into(),
            entries: [
                ("Type", "Application"),
                ("Name", "PermiTux"),
                ("Comment", "Control what your applications may access"),
                ("Icon", "security-high"),
                ("Exec", &exec_line(&to.gui, &[])),
                ("Categories", "System;Security;"),
                ("Keywords", "permissions;privacy;sandbox;gpu;"),
                ("StartupWMClass", "io.github.harinathmamidala.PermiTux"),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into(),
        }],
    };
    write_atomic(&entry_path, seal(entry).as_bytes(), 0o644)?;
    Ok(to)
}

fn taken(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("{} exists and does not belong to PermiTux, so nothing was installed", path.display()),
    )
}

/// Undoes `install` and removes all launchers. Settings are kept.
pub fn uninstall(paths: &Paths) -> Report {
    let mut report = remove_all(paths);
    let entry = paths.user_applications().join(OWN_LAUNCHER);
    if ownership(&entry) == Ownership::Ours {
        for file in ["permitux-launch", "permitux"] {
            let file = bin_dir(paths).join(file);
            match fs::remove_file(&file) {
                Ok(()) => report.removed.push(file),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => report.errors.push(format!("{}: {e}", file.display())),
            }
        }
    }
    remove_own(&entry, &mut report);
    report
}

/// Removes everything `sync` ever created.
pub fn remove_all(paths: &Paths) -> Report {
    let mut report = Report::default();
    for path in marked_files(paths) {
        remove_own(&path, &mut report);
    }
    report
}

fn service_menu(caps: &Capabilities, settings: &Settings, programs: &Programs) -> DesktopEntry {
    // This menu is the same for every file, so it lists what this computer can
    // do in general. The launcher explains when one app cannot use an entry.
    let sandbox = caps.bwrap.is_ok();
    let mut actions = Vec::new();
    if settings.menu_gpu && caps.gpus.len() > 1 {
        actions.extend(gpu::choices(&caps.gpus).iter().map(|(g, name)| gpu_action(g, name)));
    }
    if settings.menu_network && sandbox {
        actions.extend([net_off(), net_on()]);
    }
    if settings.menu_files && sandbox {
        actions.extend([files_restricted(), files_ro()]);
    }
    if settings.menu_profiles && sandbox {
        actions.push(act("strict", "Open in Strict Isolation", ["--profile", STRICT]));
    }
    actions.push(configure());
    let ids: Vec<&str> = actions.iter().map(|a| a.id.as_str()).collect();
    let mut groups = vec![Group {
        name: MAIN.into(),
        entries: [
            ("Type", "Service"),
            ("MimeType", "application/x-desktop;application/vnd.appimage;application/x-iso9660-appimage;"),
            ("X-KDE-Submenu", "PermiTux"),
            ("X-KDE-MaxNumberOfUrls", "1"),
            ("Icon", "security-high"),
            ("Actions", &(ids.join(";") + ";")),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into(),
    }];
    for a in &actions {
        let exec = match &a.args {
            Some(extra) => {
                let args: Vec<&str> =
                    ["run"].into_iter().chain(extra.iter().map(String::as_str)).chain(["--launcher-file"]).collect();
                exec_line(&programs.launcher, &args) + " %f"
            }
            None => exec_line(&programs.launcher, &["configure", "--launcher-file"]) + " %f",
        };
        groups.push(Group {
            name: format!("Desktop Action {}", a.id),
            entries: vec![("Name".into(), a.label.clone()), ("Exec".into(), exec)],
        });
    }
    DesktopEntry { groups }
}

/// The application a `.desktop` or AppImage file on disk stands for.
pub fn app_for_file<'a>(apps: &'a [App], file: &Path) -> Option<&'a App> {
    if let Ok(text) = fs::read_to_string(file)
        && let Some(id) = DesktopEntry::parse(&text).main().and_then(|m| m.get(APP_KEY).map(crate::desktop_entry::unescape))
    {
        return apps.iter().find(|a| a.id == id);
    }
    let real = fs::canonicalize(file).ok()?;
    apps.iter()
        .find(|a| a.desktop_file.as_ref().and_then(|f| fs::canonicalize(f).ok()).as_ref() == Some(&real))
        .or_else(|| apps.iter().find(|a| matches!(&a.kind, Kind::AppImage { path } if *path == real)))
        .or_else(|| {
            // Icons on the desktop are often copies of the system launcher.
            let stem = file.file_name()?.to_str()?.strip_suffix(".desktop")?;
            let copy = fs::read_to_string(file).ok()?;
            let copy = DesktopEntry::parse(&copy);
            let app = apps.iter().find(|a| a.id == stem)?;
            let argv = crate::desktop_entry::split_exec(copy.main()?.get("Exec")?).ok()?;
            (argv == app.argv).then_some(app)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_entry::split_exec;
    use crate::discovery::{discover, tests::fixture};
    use crate::gpu::{GpuKind, tests::gpu as fake_gpu};
    use crate::store::AppConfig;

    fn caps(gpus: usize) -> Capabilities {
        let mut gpus_list = vec![
            fake_gpu("0000:00:02.0", 0x8086, GpuKind::Integrated, "i915"),
            fake_gpu("0000:01:00.0", 0x10de, GpuKind::Dedicated, "nvidia"),
        ];
        gpus_list.truncate(gpus);
        Capabilities {
            bwrap: Ok("/usr/bin/bwrap".into()),
            overlay: true,
            dbus_proxy: None,
            landlock_abi: 12,
            seccomp: true,
            systemd_run: Err("no".into()),
            controllers: Default::default(),
            flatpak: None,
            snap: None,
            gpus: gpus_list,
            wayland: true,
            desktop: String::new(),
        }
    }

    fn programs() -> Programs {
        Programs { launcher: "/opt/Permi Tux/permitux-launch".into(), gui: "/opt/Permi Tux/permitux".into() }
    }

    fn setup() -> (tempfile::TempDir, Paths, Store) {
        let d = tempfile::tempdir().unwrap();
        let p = fixture(d.path());
        let s = Store::new(&p);
        (d, p, s)
    }

    fn run(p: &Paths, s: &Store) -> Report {
        sync(p, &discover(p), &caps(2), s, &programs())
    }

    #[test]
    fn override_is_created_and_removed_and_the_original_is_untouched() {
        let (_d, p, s) = setup();
        let original = p.data_dirs[1].join("applications/demo.desktop");
        let before = fs::read(&original).unwrap();
        s.save_app(&AppConfig::custom("demo", Policy::default())).unwrap();
        let r = run(&p, &s);
        assert_eq!(r.written.len(), 1);
        let ours = p.user_applications().join("demo.desktop");
        let entry = DesktopEntry::parse(&fs::read_to_string(&ours).unwrap());
        let main = entry.main().unwrap();
        assert_eq!(main.get("DBusActivatable"), None);
        assert_eq!(
            split_exec(main.get("Exec").unwrap()).unwrap(),
            ["/opt/Permi Tux/permitux-launch", "run", "--app", "demo", "--", "%U"]
        );
        let new = entry.action("new").unwrap().get("Exec").unwrap();
        assert!(new.ends_with("run --app demo --action new --"), "{new}");
        assert!(entry.action("permitux-net-off").is_some());
        // Discovery still finds the real application, and repeating is a no-op.
        assert_eq!(discover(&p).iter().find(|a| a.id == "demo").unwrap().desktop_file.as_ref(), Some(&original));
        let again = run(&p, &s);
        assert!(again.written.is_empty() && again.removed.is_empty() && again.skipped.is_empty());

        s.remove_app("demo").unwrap();
        assert_eq!(run(&p, &s).removed, [ours]);
        assert_eq!(fs::read(&original).unwrap(), before);
    }

    #[test]
    fn a_general_card_order_reaches_every_app_and_nothing_else_changes() {
        let (_d, p, s) = setup();
        fs::write(p.user_applications().join("mine.desktop"), "[Desktop Entry]\nType=Application\nName=Mine\nExec=/bin/sh\n").unwrap();
        let card = GpuChoice::Specific("0000:01:00.0".into());
        s.save_settings(&Settings { gpu: card, ..Settings::default() }).unwrap();
        run(&p, &s);
        let text = fs::read_to_string(p.user_applications().join("demo.desktop")).unwrap();
        assert!(text.contains("run --app demo") && !text.contains("PermiTux: "), "{text}");
        assert!(!p.user_applications().join("permitux-mine.desktop").exists());
        // With one card there is nothing to order.
        let r = sync(&p, &discover(&p), &caps(1), &s, &programs());
        assert!(!r.removed.is_empty() && !p.user_applications().join("demo.desktop").exists());
    }

    #[test]
    fn user_launcher_gets_a_companion_and_is_never_changed() {
        let (_d, p, s) = setup();
        let user = p.user_applications().join("mine.desktop");
        let text = "[Desktop Entry]\nType=Application\nName=Mine\nExec=/bin/sh %f\nMimeType=text/plain;\n";
        fs::write(&user, text).unwrap();
        s.save_app(&AppConfig::custom("mine", Policy::default())).unwrap();
        run(&p, &s);
        assert_eq!(fs::read_to_string(&user).unwrap(), text);
        let companion = fs::read_to_string(p.user_applications().join("permitux-mine.desktop")).unwrap();
        assert!(companion.contains("Name=Mine (PermiTux)"));
        assert!(!companion.contains("MimeType"));
        assert_eq!(discover(&p).iter().filter(|a| a.name.starts_with("Mine")).count(), 1);
        remove_all(&p);
        assert_eq!(fs::read_to_string(&user).unwrap(), text);
        assert!(!p.user_applications().join("permitux-mine.desktop").exists());
    }

    #[test]
    fn files_edited_by_the_user_are_left_alone() {
        let (_d, p, s) = setup();
        s.save_app(&AppConfig::custom("demo", Policy::default())).unwrap();
        run(&p, &s);
        let ours = p.user_applications().join("demo.desktop");
        let edited = fs::read_to_string(&ours).unwrap() + "\n# my note\n";
        fs::write(&ours, &edited).unwrap();
        s.remove_app("demo").unwrap();
        let r = run(&p, &s);
        assert_eq!(r.skipped, std::slice::from_ref(&ours));
        assert!(remove_all(&p).removed.is_empty());
        assert_eq!(fs::read_to_string(&ours).unwrap(), edited);
    }

    #[test]
    fn install_and_uninstall() {
        let (d, p, s) = setup();
        let from = Programs { launcher: d.path().join("permitux-launch"), gui: d.path().join("permitux") };
        fs::write(&from.launcher, "v1").unwrap();
        fs::write(&from.gui, "gui").unwrap();
        let bin = p.home.join(".local/bin");
        fs::create_dir_all(&bin).unwrap();

        // Somebody else's program of the same name is not replaced.
        fs::write(bin.join("permitux"), "other").unwrap();
        assert!(install(&p, &from).is_err());
        assert_eq!(fs::read_to_string(bin.join("permitux")).unwrap(), "other");
        fs::remove_file(bin.join("permitux")).unwrap();
        fs::remove_file(bin.join("permitux-launch")).ok();

        install(&p, &from).unwrap();
        fs::write(&from.launcher, "v2").unwrap();
        let to = install(&p, &from).unwrap();
        assert_eq!(fs::read_to_string(&to.launcher).unwrap(), "v2", "updating works");

        s.save_app(&AppConfig::custom("demo", Policy::default())).unwrap();
        run(&p, &s);
        assert!(p.user_applications().join(OWN_LAUNCHER).exists(), "sync keeps PermiTux's own entry");
        assert_eq!(uninstall(&p).removed.len(), 4);
        assert_eq!(fs::read_dir(p.user_applications()).unwrap().count(), 0);
        assert!(s.app("demo").unwrap().is_some(), "settings are kept");
    }

    #[test]
    fn links_are_never_written_through() {
        let (d, p, s) = setup();
        let victim = d.path().join("victim");
        fs::write(&victim, "x").unwrap();
        std::os::unix::fs::symlink(&victim, p.user_applications().join("demo.desktop")).unwrap();
        s.save_app(&AppConfig::custom("demo", Policy::default())).unwrap();
        // The link target is not a launcher, so discovery falls through to the original.
        let r = run(&p, &s);
        assert!(r.written.is_empty());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "x");
    }

    #[test]
    fn menus_offer_only_what_works_and_what_differs() {
        let (_d, p, _s) = setup();
        let app = discover(&p).into_iter().find(|a| a.id == "demo").unwrap();
        let ids = |caps: &Capabilities, saved: &Policy| -> Vec<String> {
            menu_actions(&app, caps, saved, &Settings::default()).into_iter().map(|a| a.id).collect()
        };
        let all = ids(&caps(2), &Policy::default());
        let has = |menu: &[String], id: &str| menu.iter().any(|i| i == id);
        assert!(has(&all, "permitux-gpu-0000-01-00-0") && has(&all, "permitux-net-off"));
        assert!(!has(&all, "permitux-net-on") && !has(&all, "permitux-gpu-both"));
        assert!(!has(&all, "permitux-battery"), "needs systemd for its processor limit");

        let one_gpu = ids(&caps(1), &Policy::default());
        assert!(!one_gpu.iter().any(|i| i.contains("gpu") || i.contains("performance")));

        let mut none = caps(1);
        none.bwrap = Err("missing".into());
        assert_eq!(ids(&none, &Policy::default()), ["permitux-configure"]);

        let mut saved = Policy { gpu: GpuChoice::Integrated, ..Policy::default() };
        saved.network.access = NetworkAccess::Blocked;
        let menu = ids(&caps(2), &saved);
        assert!(has(&menu, "permitux-net-on") && has(&menu, "permitux-gpu-both"));
        assert!(!has(&menu, "permitux-gpu-0000-00-02-0"));
    }

    #[test]
    fn removing_settings_of_a_missing_app_cleans_up() {
        let (_d, p, s) = setup();
        s.save_app(&AppConfig::custom("demo", Policy::default())).unwrap();
        run(&p, &s);
        fs::remove_file(p.data_dirs[1].join("applications/demo.desktop")).unwrap();
        assert!(run(&p, &s).removed.is_empty(), "kept while settings exist");
        s.remove_app("demo").unwrap();
        assert_eq!(run(&p, &s).removed.len(), 1);
    }
}
