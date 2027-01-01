//! Turning a policy into the exact command to run.
//!
//! Planning fails if any protection in the policy cannot be delivered. There is
//! no "run it anyway" path here.

use crate::apparmor;
use crate::caps::{Capabilities, find_in_path};
use crate::discovery::{App, Kind};
use crate::flatpak::{self, Permissions};
use crate::gpu::{self, EnvChange, Gpu};
use crate::kernel::{ABI_SCOPE, LandlockRules, SeccompRules};
use crate::paths::Paths;
use crate::policy::*;
use crate::sandbox::{self, Sandbox, Session};
use crate::support::{self, Feature, Support};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error, PartialEq)]
pub enum PlanError {
    #[error("\"{}\" cannot be enforced for this app: {reason}", feature.label())]
    Unsupported { feature: Feature, reason: String },
    #[error("these settings are not valid: {0}")]
    Invalid(#[from] PolicyError),
    #[error("{0}")]
    Other(String),
}

impl From<String> for PlanError {
    fn from(s: String) -> Self {
        PlanError::Other(s)
    }
}

pub struct Request<'a> {
    pub app: &'a App,
    pub policy: &'a Policy,
    pub action: Option<&'a str>,
    pub files: &'a [String],
    pub caps: &'a Capabilities,
    pub paths: &'a Paths,
    pub session: &'a Session,
    /// The Flatpak's own permissions; required for Flatpak apps.
    pub flatpak: Option<&'a Permissions>,
    /// Where the AppImage was unpacked; required for sandboxed AppImages.
    pub unpacked: Option<&'a Path>,
    /// A name that no other launch uses.
    pub unique: &'a str,
}

/// Everything needed to start the application once.
#[derive(Debug, Clone)]
pub struct Plan {
    /// The application's own command, without any wrappers.
    argv: Vec<OsString>,
    /// Position in `argv` where extra `flatpak run` options belong.
    flatpak_slot: Option<usize>,
    /// The `systemd-run` prefix.
    scope: Vec<OsString>,
    pub sandbox: Option<Sandbox>,
    pub env: Vec<EnvChange>,
    pub landlock: LandlockRules,
    pub seccomp: Option<SeccompRules>,
    /// Limits to put on a Flatpak's own unit once it exists.
    pub flatpak_limits: Option<Vec<String>>,
    pub cwd: Option<PathBuf>,
    /// Things the user should know about this launch.
    pub notes: Vec<String>,
}

impl Plan {
    pub fn command(&self, sync_fd: Option<i32>, instance_fd: Option<i32>) -> Vec<OsString> {
        let mut argv = self.argv.clone();
        if let (Some(slot), Some(fd)) = (self.flatpak_slot, instance_fd) {
            argv.insert(slot, format!("--instance-id-fd={fd}").into());
        }
        let inner = match &self.sandbox {
            Some(s) => s.command(sync_fd, &[apparmor::leave(), argv].concat()),
            None => argv,
        };
        [self.scope.clone(), inner].concat()
    }
}

pub fn plan(r: &Request) -> Result<Plan, PlanError> {
    r.policy.validate()?;
    let mut notes = Vec::new();
    for feature in support::required(r.policy) {
        let Support::Unavailable(reason) = support::support(r.app, r.caps, feature) else { continue };
        // Without X11 there is no screen to capture on an X11 session.
        let moot = feature == Feature::ScreenCapture && !r.policy.privacy.x11;
        if moot || feature.covered_by_platform(r.app) {
            continue;
        }
        if feature.is_preference() {
            notes.push(format!("{} was skipped: {reason}", feature.label()));
            continue;
        }
        return Err(PlanError::Unsupported { feature, reason });
    }

    let gpu = match r.caps.gpus.len() {
        0 | 1 => None,
        _ => gpu::resolve(&r.policy.gpu, &r.caps.gpus).unwrap_or_else(|why| {
            notes.push(format!("Graphics card choice was skipped: {why}"));
            None
        }),
    };
    let gpu = gpu.filter(|g| match gpu::selection_problem(g, &r.caps.gpus) {
        Some(why) => {
            notes.push(why);
            false
        }
        None => true,
    });

    let card_env = |egl_dir: Option<&Path>| match gpu {
        Some(card) => gpu::environment(card, &r.caps.gpus, egl_dir),
        None if r.policy.gpu == GpuChoice::Both && r.caps.gpus.len() > 1 => gpu::every_card(),
        None => Vec::new(),
    };

    let argv = r.app.command(r.action, r.files)?;
    let mut plan = match &r.app.kind {
        Kind::Flatpak { app_id } => flatpak_plan(r, app_id, argv, card_env(None))?,
        Kind::Snap { .. } | Kind::Indirect { .. } => Plan {
            env: card_env(None),
            ..plain(argv.into_iter().map(Into::into).collect(), r.app)
        },
        Kind::Native | Kind::AppImage { .. } => native_plan(r, argv, gpu, card_env(gpu::host_egl_dir()))?,
    };
    notes.append(&mut plan.notes);
    plan.notes = notes;
    Ok(plan)
}

fn plain(argv: Vec<OsString>, app: &App) -> Plan {
    Plan {
        argv,
        flatpak_slot: None,
        scope: Vec::new(),
        sandbox: None,
        env: Vec::new(),
        landlock: LandlockRules::default(),
        seccomp: None,
        flatpak_limits: None,
        cwd: app.working_dir.clone().filter(|d| d.is_dir()),
        notes: Vec::new(),
    }
}

/// Whether a native application or AppImage runs in a sandbox. Limits alone ask
/// for one too: with free access to systemd or the control files, an application
/// can leave its unit (Chrome does so on every start) or raise its own limit.
pub fn uses_sandbox(policy: &Policy, caps: &Capabilities) -> bool {
    policy.needs_sandbox() || (policy.has_hard_limits() && caps.bwrap.is_ok() && caps.seccomp)
}

fn native_plan(
    r: &Request,
    argv: Vec<String>,
    gpu: Option<&Gpu>,
    mut env: Vec<EnvChange>,
) -> Result<Plan, PlanError> {
    let p = r.policy;
    let sandboxed = uses_sandbox(p, r.caps);
    let program = r.app.program.clone().ok_or_else(|| format!("{} is not installed", r.app.name))?;
    let mut argv: Vec<OsString> = argv.into_iter().map(Into::into).collect();

    let mut visible_program = program.clone();
    if sandboxed {
        // Use the file that was examined, wherever `$PATH` points inside.
        let replacement: PathBuf = match (&r.app.kind, r.unpacked) {
            (Kind::AppImage { path }, Some(root)) => {
                let set = |k: &str, v: &Path| EnvChange::Set(k.into(), v.to_string_lossy().into_owned());
                env.push(set("APPDIR", root));
                env.push(set("APPIMAGE", path));
                visible_program = root.to_owned();
                root.join("AppRun")
            }
            (Kind::AppImage { .. }, None) => {
                return Err("the AppImage has not been unpacked".to_owned().into());
            }
            _ => program.clone(),
        };
        let slot = argv.iter().position(|a| {
            a.to_str().and_then(find_in_path).and_then(|f| fs::canonicalize(f).ok()).as_ref() == Some(&program)
        });
        if let Some(slot) = slot {
            let found = argv[slot].to_str().and_then(find_in_path);
            // Outside home the name is kept, because some programs look at it.
            argv[slot] = match found {
                Some(f) if r.unpacked.is_none() && !f.starts_with(&r.paths.home) => f.into(),
                _ => replacement.into(),
            };
        } else if r.unpacked.is_some() {
            return Err("the AppImage launcher is not understood".to_owned().into());
        }
    }

    let sandbox = if sandboxed {
        let runtime = r.paths.runtime.clone().unwrap_or_else(|| r.paths.state.clone());
        Some(sandbox::build(&sandbox::Request {
            app: r.app,
            policy: p,
            caps: r.caps,
            paths: r.paths,
            session: r.session,
            gpu,
            files: r.files,
            program: &visible_program,
            proxy_dir: runtime.join("permitux").join(r.unique),
        })?)
    } else {
        None
    };

    let landlock = if sandboxed {
        LandlockRules {
            scope_signals: r.caps.landlock_abi >= ABI_SCOPE,
            // X11 libraries try an abstract socket first and give up when it is
            // refused instead of absent, so this rule and X11 exclude each other.
            // Offline sandboxes do not need it: they cannot see such sockets.
            scope_sockets: r.caps.landlock_abi >= ABI_SCOPE && !p.privacy.x11,
        }
    } else {
        LandlockRules::default()
    };
    let mut notes = sandbox.as_ref().map(|s| s.notes.clone()).unwrap_or_default();
    if p.has_hard_limits() && !sandboxed {
        notes.push("Without app isolation, the app could lift its resource limits by itself".into());
    }
    if sandboxed && !landlock.scope_signals && p.network.access != NetworkAccess::Blocked {
        notes.push("This kernel cannot fully separate the app from other programs of yours (needs Linux 6.12)".into());
    }

    let mut scope = Vec::new();
    if let Ok(run) = &r.caps.systemd_run
        && (sandboxed || p.needs_limits())
    {
        scope.extend([run.into(), "--user".into(), "--scope".into(), "--quiet".into(), "--collect".into()]);
        scope.push("--slice=app.slice".into());
        scope.push(format!("--unit={}", unit_name(&r.app.id, r.unique)).into());
        scope.push(format!("--description={} (PermiTux)", r.app.name.replace('\n', " ")).into());
        for prop in limit_properties(p, r.caps, false) {
            scope.push(format!("--property={prop}").into());
        }
        scope.push("--".into());
    }

    Ok(Plan {
        scope,
        env,
        landlock,
        seccomp: sandboxed.then_some(SeccompRules { block_bluetooth: !p.hardware.bluetooth }),
        // The sandbox sets its own working directory.
        cwd: if sandboxed { None } else { r.app.working_dir.clone().filter(|d| d.is_dir()) },
        sandbox,
        notes,
        ..plain(argv, r.app)
    })
}

fn flatpak_plan(
    r: &Request,
    app_id: &str,
    argv: Vec<String>,
    env: Vec<EnvChange>,
) -> Result<Plan, PlanError> {
    let flatpak = r.caps.flatpak.clone().ok_or_else(|| "the flatpak command is missing".to_owned())?;
    let run = argv.iter().position(|a| a == "run");
    let slot = run
        .and_then(|i| argv[i..].iter().position(|a| a == app_id).map(|j| i + j))
        .ok_or_else(|| "this Flatpak launcher is not understood".to_owned())?;
    let perms = r.flatpak.ok_or_else(|| "the Flatpak's permissions are unknown".to_owned())?;
    let mut options = flatpak::run_options(r.policy, perms, r.paths)?;
    for change in env {
        options.push(match change {
            EnvChange::Set(k, v) => format!("--env={k}={v}"),
            EnvChange::Unset(k) => format!("--unset-env={k}"),
        });
    }
    let mut out: Vec<OsString> = vec![flatpak.into()];
    out.extend(argv[run.unwrap_or(1)..slot].iter().map(Into::into));
    out.extend(options.into_iter().map(Into::into));
    let flatpak_slot = Some(out.len());
    out.extend(argv[slot..].iter().map(Into::into));

    // Limits from an earlier launch stay on the app's slice until replaced.
    let leftover = r.paths.runtime.as_ref().is_some_and(|rt| {
        rt.join("systemd/user.control").join(format!("{}.d", flatpak_slice(app_id))).is_dir()
    });
    Ok(Plan {
        flatpak_slot,
        flatpak_limits: (r.policy.needs_limits() || (leftover && r.caps.systemd_run.is_ok()))
            .then(|| limit_properties(r.policy, r.caps, true)),
        ..plain(out, r.app)
    })
}

/// systemd properties for the policy's limits. With `all`, settings without a
/// limit are written out as "unlimited" so that older values are cleared.
fn limit_properties(p: &Policy, caps: &Capabilities, all: bool) -> Vec<String> {
    let r = &p.resources;
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as u32;
    let mut out = Vec::new();
    let has = |c: &str| caps.controllers.contains(c);
    if has("cpu") {
        match r.cpu_percent {
            Some(pct) => out.push(format!("CPUQuota={}%", pct * cores)),
            None if all => out.push("CPUQuota=".into()),
            None => {}
        }
        let weight = match r.priority {
            Priority::Low => 20,
            Priority::Normal => 100,
            Priority::High => 500,
        };
        if weight != 100 || all {
            out.push(format!("CPUWeight={weight}"));
        }
    }
    if has("memory") {
        match r.memory_mb {
            // Without the swap limit the app would only become slow, not limited.
            Some(mb) => out.extend([format!("MemoryMax={mb}M"), "MemorySwapMax=0".into()]),
            None if all => out.extend(["MemoryMax=infinity".into(), "MemorySwapMax=infinity".into()]),
            None => {}
        }
    }
    if has("pids") {
        match r.max_processes {
            Some(n) => out.push(format!("TasksMax={n}")),
            None if all => out.push("TasksMax=infinity".into()),
            None => {}
        }
    }
    out
}

/// systemd's escaping for a part of a unit name.
pub fn unit_escape(text: &str) -> String {
    let mut out = String::new();
    for (i, b) in text.bytes().enumerate() {
        if b.is_ascii_alphanumeric() || b == b':' || b == b'_' || (b == b'.' && i > 0) {
            out.push(b as char);
        } else {
            out.push_str(&format!("\\x{b:02x}"));
        }
    }
    out
}

pub fn unit_name(app_id: &str, unique: &str) -> String {
    format!("app-permitux-{}-{unique}.scope", unit_escape(app_id))
}

pub fn flatpak_slice(app_id: &str) -> String {
    format!("app-{}.slice", unit_escape(app_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::{GpuKind, tests::gpu as fake_gpu};
    use crate::store::builtin_profiles;

    fn caps() -> Capabilities {
        Capabilities {
            bwrap: Ok("/usr/bin/bwrap".into()),
            overlay: true,
            dbus_proxy: Some("/usr/bin/xdg-dbus-proxy".into()),
            landlock_abi: 12,
            seccomp: true,
            systemd_run: Ok("/usr/bin/systemd-run".into()),
            controllers: ["cpu", "memory", "pids"].map(String::from).into(),
            flatpak: Some("/usr/bin/flatpak".into()),
            snap: None,
            gpus: vec![
                fake_gpu("0000:00:02.0", 0x8086, GpuKind::Integrated, "i915"),
                fake_gpu("0000:01:00.0", 0x10de, GpuKind::Dedicated, "nvidia"),
            ],
            wayland: true,
            desktop: "KDE".into(),
        }
    }

    struct Fx {
        _d: tempfile::TempDir,
        paths: Paths,
        app: App,
        caps: Capabilities,
        session: Session,
    }

    fn fx() -> Fx {
        let d = tempfile::tempdir().unwrap();
        let paths = crate::discovery::tests::fixture(d.path());
        paths.create_own_dirs().unwrap();
        let app = crate::discovery::find(&paths, "demo").unwrap();
        let session = Session { session_bus: Some("unix:path=/x".into()), ..Session::default() };
        Fx { _d: d, paths, app, caps: caps(), session }
    }

    impl Fx {
        fn plan(&self, policy: &Policy, files: &[String]) -> Result<Plan, PlanError> {
            plan(&Request {
                app: &self.app,
                policy,
                action: None,
                files,
                caps: &self.caps,
                paths: &self.paths,
                session: &self.session,
                flatpak: Some(&Permissions::default()),
                unpacked: None,
                unique: "t1",
            })
        }

        fn line(&self, policy: &Policy) -> Vec<String> {
            let p = self.plan(policy, &[]).unwrap();
            p.command(Some(9), Some(8)).into_iter().map(|s| s.into_string().unwrap()).collect()
        }
    }

    fn has_pair(line: &[String], a: &str, b: &str) -> bool {
        line.windows(2).any(|w| w[0] == a && w[1] == b)
    }

    #[test]
    fn no_restrictions_means_no_wrappers() {
        let f = fx();
        assert_eq!(f.line(&Policy::default()), ["/bin/sh", "-c", "true"]);
    }

    #[test]
    fn strict_profile_command() {
        let f = fx();
        let line = f.line(&builtin_profiles()[0].policy);
        assert_eq!(line[0], "/usr/bin/systemd-run");
        for flag in ["--unshare-net", "--unshare-pid", "--unshare-ipc"] {
            assert!(line.contains(&flag.to_string()), "{flag}");
        }
        for d in ["/run", "/tmp"] {
            assert!(has_pair(&line, "--tmpfs", d));
        }
        // The real bus is never mounted or named inside.
        assert!(!line.iter().any(|a| a == "unix:path=/x"));
        let proxy = f.plan(&builtin_profiles()[0].policy, &[]).unwrap().sandbox.unwrap().proxy.unwrap();
        assert!(proxy.args.contains(&"--filter".into()));
    }

    #[test]
    fn hidden_folders_and_own_files() {
        let f = fx();
        for d in ["Documents", "Documents/work"] {
            std::fs::create_dir_all(f.paths.home.join(d)).unwrap();
        }
        let mut p = Policy::default();
        p.files.folders.insert(crate::folders::Folder::Documents, Access::None);
        p.files.custom.push(CustomFolder { path: f.paths.home.join("Documents/work"), access: Access::ReadWrite });
        let line = f.line(&p);
        let docs = f.paths.home.join("Documents").display().to_string();
        let work = format!("{docs}/work");
        let own = f.paths.config.display().to_string();
        let at = |a: &str, b: &str| line.windows(2).position(|w| w[0] == a && w[1] == b).unwrap();
        assert!(at("--tmpfs", &docs) < at("--bind", &work));
        assert!(at("--bind", &work) < at("--remount-ro", &docs));
        assert!(has_pair(&line, "--tmpfs", &own), "PermiTux's settings stay hidden");
    }

    #[test]
    fn missing_capability_refuses_instead_of_running_open() {
        let mut f = fx();
        f.caps.bwrap = Err("no sandbox".into());
        let mut p = Policy::default();
        p.network.access = NetworkAccess::Blocked;
        assert!(matches!(f.plan(&p, &[]), Err(PlanError::Unsupported { feature: Feature::NetworkBlock, .. })));
        f.caps.systemd_run = Err("no systemd".into());
        let mut p = Policy::default();
        p.resources.memory_mb = Some(512);
        assert!(matches!(f.plan(&p, &[]), Err(PlanError::Unsupported { feature: Feature::Memory, .. })));
    }

    #[test]
    fn missing_gpu_is_a_note_not_a_failure() {
        let mut f = fx();
        f.caps.gpus.truncate(1);
        let p = Policy { gpu: GpuChoice::Dedicated, ..Policy::default() };
        let plan = f.plan(&p, &[]).unwrap();
        assert!(plan.env.is_empty());
        assert_eq!(plan.notes.len(), 1);
    }

    #[test]
    fn both_cards_hides_none_and_is_silent_without_a_choice() {
        let mut f = fx();
        let nodes = |line: Vec<String>| line.iter().filter(|a| *a == "/dev/dri").count();
        let mut p = Policy { gpu: GpuChoice::Integrated, ..Policy::default() };
        p.network.access = NetworkAccess::Blocked;
        assert_eq!(nodes(f.line(&p)), 0);
        p.gpu = GpuChoice::Both;
        assert_eq!(nodes(f.line(&p)) > 0, Path::new("/dev/dri").exists());
        // A choice inherited from another application is dropped.
        let env = f.plan(&p, &[]).unwrap().env;
        assert!(!env.is_empty() && env.iter().all(|e| matches!(e, EnvChange::Unset(_))));
        f.caps.gpus.truncate(1);
        let plan = f.plan(&p, &[]).unwrap();
        assert!(plan.env.is_empty() && plan.notes.is_empty());
    }

    #[test]
    fn hostile_file_names_stay_single_arguments() {
        let f = fx();
        let name = "--bind / / ; $(id) `x`\n".to_string();
        let p = f.plan(&builtin_profiles()[0].policy, std::slice::from_ref(&name)).unwrap();
        let line = p.command(None, None);
        assert_eq!(line.last().unwrap(), &OsString::from(&name));
        let sep = line.iter().rposition(|a| a == "--").unwrap();
        assert!(sep < line.len() - 1);
    }

    #[test]
    fn flatpak_options_go_before_the_application() {
        let mut f = fx();
        f.app.kind = Kind::Flatpak { app_id: "org.x.App".into() };
        f.app.argv = ["/usr/bin/flatpak", "run", "--share=network", "org.x.App", "@@u", "%u", "@@"].map(String::from).into();
        let mut p = Policy::default();
        p.network.access = NetworkAccess::Blocked;
        p.resources.cpu_percent = Some(10);
        let line = f.line(&p);
        let pos = |s: &str| line.iter().position(|a| a == s).unwrap();
        assert!(pos("--share=network") < pos("--unshare=network"));
        assert!(pos("--unshare=network") < pos("org.x.App"));
        assert!(pos("--instance-id-fd=8") < pos("org.x.App"));
    }

    #[test]
    fn strict_works_for_flatpak_but_never_for_indirect_launchers() {
        let mut f = fx();
        let strict = &builtin_profiles()[0].policy;
        f.app.kind = Kind::Flatpak { app_id: "org.x.App".into() };
        f.app.argv = ["flatpak", "run", "org.x.App"].map(String::from).into();
        assert!(f.plan(strict, &[]).is_ok());
        f.app.kind = Kind::Indirect { reason: "r".into() };
        assert!(f.plan(strict, &[]).is_err());
        f.app.kind = Kind::Snap { name: "x".into() };
        assert!(f.plan(strict, &[]).is_err());
    }

    #[test]
    fn abstract_sockets_are_cut_off_unless_x11_needs_them() {
        let f = fx();
        let mut p = Policy::default();
        p.hardware.camera = false;
        assert!(!f.plan(&p, &[]).unwrap().landlock.scope_sockets);
        p.privacy.x11 = false;
        assert!(f.plan(&p, &[]).unwrap().landlock.scope_sockets);
    }

    #[test]
    fn unit_names() {
        assert_eq!(unit_name("google-chrome", "1"), "app-permitux-google\\x2dchrome-1.scope");
        assert_eq!(flatpak_slice("org.mozilla.firefox"), "app-org.mozilla.firefox.slice");
    }
}
