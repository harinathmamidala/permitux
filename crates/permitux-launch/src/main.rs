//! Starts one application with its saved (or temporarily changed) settings, then
//! gets out of the way: this process *becomes* the application through `exec`.

mod exec;
mod prompt;

use permitux_core::appimage;
use permitux_core::caps::Capabilities;
use permitux_core::discovery::{self, App, Kind};
use permitux_core::flatpak::Permissions;
use permitux_core::integration::{self, Programs, Report};
use permitux_core::overrides::{self, FilesPreset, Override};
use permitux_core::paths::Paths;
use permitux_core::plan::{self, Request};
use permitux_core::policy::{GpuChoice, Policy};
use permitux_core::running;
use permitux_core::sandbox::Session;
use permitux_core::store::Store;
use clap::{Args, Parser, Subcommand, ValueEnum};
use std::io::IsTerminal;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

#[derive(Parser)]
#[command(version, about = "Starts applications with their PermiTux settings")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Start an application
    Run(RunArgs),
    /// Open the settings window for a launcher or AppImage file
    Configure {
        #[arg(long)]
        launcher_file: PathBuf,
    },
    /// List applications and their settings
    List {
        /// Include entries that are normally hidden from menus
        #[arg(long)]
        all: bool,
    },
    /// Show what this computer can enforce
    Doctor,
    /// Update right-click entries to match the saved settings
    Sync,
    /// Remove every launcher and menu entry PermiTux created
    RemoveIntegration,
    /// Install PermiTux for your user account (no administrator rights needed)
    Install,
    /// Remove PermiTux and everything it created, except your settings
    Uninstall,
    /// Applies limits to a Flatpak that has just been started (internal)
    #[command(hide = true)]
    LimitFlatpak {
        #[arg(long)]
        fd: i32,
        #[arg(long)]
        app_id: String,
        properties: Vec<String>,
    },
}

#[derive(Args)]
struct RunArgs {
    /// Application ID, as shown by `list`
    #[arg(long, required_unless_present = "launcher_file")]
    app: Option<String>,
    /// A .desktop or AppImage file instead of an ID
    #[arg(long, conflicts_with = "app")]
    launcher_file: Option<PathBuf>,
    /// One of the application's own actions, such as "new-window"
    #[arg(long)]
    action: Option<String>,
    /// Graphics card for this launch only: both, integrated, dedicated, or an
    /// address shown by `doctor`, such as 0000:01:00.0
    #[arg(long, value_parser = parse_gpu)]
    gpu: Option<GpuChoice>,
    /// Network access for this launch only
    #[arg(long, value_enum)]
    network: Option<Switch>,
    /// Access to personal files for this launch only
    #[arg(long, value_enum)]
    files: Option<Files>,
    /// Use this profile for this launch only
    #[arg(long)]
    profile: Option<String>,
    /// Show the command instead of running it
    #[arg(long)]
    dry_run: bool,
    /// Files or addresses to open
    #[arg(last = true)]
    open: Vec<String>,
}

fn parse_gpu(text: &str) -> Result<GpuChoice, String> {
    let choice = match text {
        // Launchers made by earlier versions still say "default".
        "both" | "default" => GpuChoice::Both,
        "integrated" => GpuChoice::Integrated,
        "dedicated" => GpuChoice::Dedicated,
        pci => GpuChoice::Specific(pci.into()),
    };
    let policy = Policy { gpu: choice.clone(), ..Policy::default() };
    policy.validate().map(|()| choice).map_err(|e| e.to_string())
}

#[derive(Clone, Copy, ValueEnum)]
enum Switch {
    On,
    Off,
}

#[derive(Clone, Copy, ValueEnum)]
enum Files {
    Full,
    ReadOnly,
    Restricted,
}

impl RunArgs {
    fn overrides(&self) -> Vec<Override> {
        let mut out = Vec::new();
        // The profile replaces everything, so single changes come after it.
        if let Some(p) = &self.profile {
            out.push(Override::Profile(p.clone()));
        }
        out.extend(self.gpu.clone().map(Override::Gpu));
        out.extend(self.network.map(|n| Override::Network(matches!(n, Switch::On))));
        out.extend(self.files.map(|f| {
            Override::Files(match f {
                Files::Full => FilesPreset::Full,
                Files::ReadOnly => FilesPreset::ReadOnly,
                Files::Restricted => FilesPreset::Restricted,
            })
        }));
        out
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Cmd::Run(args) => return run(args),
        Cmd::Configure { launcher_file } => configure(&launcher_file),
        Cmd::List { all } => list(all),
        Cmd::Doctor => doctor(),
        Cmd::Sync => sync(),
        Cmd::RemoveIntegration => remove_integration(),
        Cmd::Install => install(),
        Cmd::Uninstall => uninstall(),
        Cmd::LimitFlatpak { fd, app_id, properties } => exec::limit_flatpak(fd, &app_id, &properties),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("permitux-launch: {e}");
            ExitCode::FAILURE
        }
    }
}

fn paths() -> Result<Paths, String> {
    Paths::from_env().map_err(|e| format!("cannot find your home folder: {e}"))
}

fn run(args: RunArgs) -> ExitCode {
    let paths = match paths() {
        Ok(p) => p,
        Err(e) => {
            prompt::error("PermiTux", &e);
            return ExitCode::FAILURE;
        }
    };
    let apps = discovery::discover(&paths);
    let app = match (&args.app, &args.launcher_file) {
        (Some(id), _) => apps.iter().find(|a| &a.id == id).ok_or_else(|| {
            format!("\"{id}\" is not installed any more. Its PermiTux settings can be removed in PermiTux")
        }),
        (None, Some(f)) => integration::app_for_file(&apps, f)
            .ok_or_else(|| format!("{} does not belong to an installed application", f.display())),
        (None, None) => Err("no application was given".into()),
    };
    let app = match app {
        Ok(a) => a,
        Err(e) => {
            prompt::error("The application cannot be started", &e);
            return ExitCode::FAILURE;
        }
    };
    match launch(&paths, app, &args) {
        Ok(Outcome::Cancelled | Outcome::Shown) => ExitCode::SUCCESS,
        Ok(Outcome::Started(never)) => match never {},
        Err(e) => {
            prompt::error(&format!("{} was not started", app.name), &e);
            ExitCode::FAILURE
        }
    }
}

enum Outcome {
    Cancelled,
    Shown,
    Started(std::convert::Infallible),
}

fn launch(paths: &Paths, app: &App, args: &RunArgs) -> Result<Outcome, String> {
    paths.create_own_dirs().map_err(|e| format!("cannot create PermiTux's folders: {e}"))?;
    paths.remove_old_history();
    let store = Store::new(paths);
    let saved = store.effective_policy(&app.id).map_err(|e| e.to_string())?;
    let changes = args.overrides();
    let mut policy = overrides::apply(&saved, &changes, |id| store.profile(id).map(|p| p.policy))
        .map_err(|e| e.to_string())?;
    let temporary = policy != saved;
    let loosened = overrides::loosened(&saved, &policy);

    if let Kind::Indirect { reason } = &app.kind
        && policy != Policy::default()
    {
        return Err(reason.clone());
    }
    if app.terminal && !args.dry_run && !std::io::stdin().is_terminal() {
        return Err(exec::in_terminal());
    }

    match store.settings() {
        Ok(s) => s.complete(&mut policy),
        Err(e) => eprintln!("permitux-launch: the general settings were skipped: {e}"),
    }

    let caps = Capabilities::detect();
    if !args.dry_run && temporary {
        if !loosened.is_empty() && !prompt::confirm_loosened(&app.name, &loosened) {
            return Ok(Outcome::Cancelled);
        }
        if running::is_running(app, &caps) && !prompt::confirm_running(&app.name) {
            return Ok(Outcome::Cancelled);
        }
    }

    let flatpak = match (&app.kind, &caps.flatpak) {
        (Kind::Flatpak { app_id }, Some(f)) => Some(Permissions::query(f, app_id)?),
        _ => None,
    };
    let unpacked = match &app.kind {
        Kind::AppImage { path } if plan::uses_sandbox(&policy, &caps) => {
            Some(appimage::ensure_unpacked(paths, &caps, path)?)
        }
        _ => None,
    };
    let session = Session::from_env();
    let unique = exec::unique_name().map_err(|e| e.to_string())?;
    let plan = plan::plan(&Request {
        app,
        policy: &policy,
        action: args.action.as_deref(),
        files: &args.open,
        caps: &caps,
        paths,
        session: &session,
        flatpak: flatpak.as_ref(),
        unpacked: unpacked.as_deref(),
        unique: &unique,
    })
    .map_err(|e| e.to_string())?;
    for note in &plan.notes {
        eprintln!("permitux-launch: {note}");
    }
    if args.dry_run {
        exec::show(&plan);
        return Ok(Outcome::Shown);
    }
    let app_id = match &app.kind {
        Kind::Flatpak { app_id } => Some(app_id.as_str()),
        _ => None,
    };
    exec::start(&plan, paths, app_id).map(Outcome::Started)
}

fn configure(file: &std::path::Path) -> Result<(), String> {
    let paths = paths()?;
    let apps = discovery::discover(&paths);
    let gui = Programs::locate().map_err(|e| e.to_string())?.gui;
    let mut cmd = Command::new(gui);
    match integration::app_for_file(&apps, file) {
        Some(app) => cmd.args(["--app", &app.id]),
        None => {
            prompt::error(
                "No settings for this file",
                &format!("{} does not belong to an installed application", file.display()),
            );
            return Ok(());
        }
    };
    Err(format!("cannot open PermiTux: {}", cmd.exec()))
}

fn list(all: bool) -> Result<(), String> {
    let paths = paths()?;
    let store = Store::new(&paths);
    let gpus = permitux_core::gpu::detect();
    for app in discovery::discover(&paths) {
        if app.hidden && !all {
            continue;
        }
        let state = match store.effective_policy(&app.id) {
            Ok(p) => overrides::describe(&p, &gpus).join("; "),
            Err(e) => format!("ERROR: {e}"),
        };
        println!("{:<42} {:<9} {:<30} {state}", app.id, app.kind.label(), app.name);
    }
    Ok(())
}

fn doctor() -> Result<(), String> {
    let caps = Capabilities::detect();
    let show = |name: &str, value: String| println!("{name:<22} {value}");
    let probe = |r: &Result<PathBuf, String>| match r {
        Ok(p) => format!("yes ({})", p.display()),
        Err(e) => format!("NO - {e}"),
    };
    show("Sandbox", probe(&caps.bwrap));
    show("Discardable changes", if caps.overlay { "yes" } else { "no" }.into());
    show(
        "Filtered D-Bus",
        caps.dbus_proxy.as_ref().map_or("NO - install xdg-dbus-proxy".into(), |p| format!("yes ({})", p.display())),
    );
    show("Landlock version", caps.landlock_abi.to_string());
    show("System-call filter", if caps.seccomp { "yes" } else { "no" }.into());
    show("Resource limits", probe(&caps.systemd_run));
    show("Limitable resources", caps.controllers.iter().cloned().collect::<Vec<_>>().join(", "));
    show("Flatpak", if caps.flatpak.is_some() { "yes" } else { "not installed" }.into());
    show("Snap", if caps.snap.is_some() { "yes" } else { "not installed" }.into());
    show("Display", if caps.wayland { "Wayland" } else { "X11" }.into());
    show("Desktop", caps.desktop.clone());
    for g in &caps.gpus {
        show("Graphics card", format!("{} - {:?}, {} driver, {}", g.name, g.kind, g.driver, g.pci));
    }
    Ok(())
}

fn print_report(report: &Report) -> Result<(), String> {
    let all = [("wrote", &report.written), ("removed", &report.removed), ("left alone", &report.skipped)];
    for (what, files) in all {
        for f in files {
            println!("{what}: {}", f.display());
        }
    }
    if report.errors.is_empty() { Ok(()) } else { Err(report.errors.join("\n")) }
}

fn sync() -> Result<(), String> {
    let paths = paths()?;
    let programs = Programs::locate().map_err(|e| e.to_string())?;
    let report = integration::sync(
        &paths,
        &discovery::discover(&paths),
        &Capabilities::detect(),
        &Store::new(&paths),
        &programs,
    );
    print_report(&report)
}

fn remove_integration() -> Result<(), String> {
    print_report(&integration::remove_all(&paths()?))
}

fn install() -> Result<(), String> {
    let paths = paths()?;
    let from = Programs::locate().map_err(|e| e.to_string())?;
    if !from.gui.is_file() {
        return Err(format!("{} is missing. Build the whole project first", from.gui.display()));
    }
    if from.gui.starts_with("/usr") {
        return Err("PermiTux is already installed on this computer by a package".into());
    }
    let to = integration::install(&paths, &from).map_err(|e| e.to_string())?;
    println!("installed: {}\ninstalled: {}", to.gui.display(), to.launcher.display());
    // Existing launchers must point to the installed copy.
    let store = Store::new(&paths);
    print_report(&integration::sync(&paths, &discovery::discover(&paths), &Capabilities::detect(), &store, &to))
}

fn uninstall() -> Result<(), String> {
    let paths = paths()?;
    print_report(&integration::uninstall(&paths))?;
    if Programs::locate().is_ok_and(|p| p.gui.starts_with("/usr") && p.gui.is_file()) {
        println!("Your launchers are back to normal. Remove the program itself with your package manager");
    }
    println!("Your settings remain in {}", paths.config.display());
    println!("Private app folders remain in {}", paths.data.display());
    Ok(())
}
