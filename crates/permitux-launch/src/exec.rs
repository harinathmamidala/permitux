//! The last steps of a launch: start the bus proxy, lock this process down, and
//! replace it with the application.

use permitux_core::apparmor;
use permitux_core::caps::find_in_path;
use permitux_core::gpu::EnvChange;
use permitux_core::kernel;
use permitux_core::paths::{Paths, create_private_dir, trusted_program};
use permitux_core::plan::{Plan, flatpak_slice};
use permitux_core::sandbox::Proxy;
use std::convert::Infallible;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub fn unique_name() -> io::Result<String> {
    let mut b = [0u8; 8];
    File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn show(plan: &Plan) {
    for e in &plan.env {
        match e {
            EnvChange::Set(k, v) => println!("env  {k}={v}"),
            EnvChange::Unset(k) => println!("env  -{k}"),
        }
    }
    println!("landlock  {:?}", plan.landlock);
    println!("seccomp  {:?}", plan.seccomp);
    if let Some(limits) = &plan.flatpak_limits {
        println!("limits  {}", limits.join(" "));
    }
    if let Some(p) = plan.sandbox.as_ref().and_then(|s| s.proxy.as_ref()) {
        println!("proxy  {:?}", p.args);
    }
    println!("run  {:?}", plan.command(None, None));
}

/// A pipe whose ends are closed on exec unless made inheritable.
fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: `fds` has room for the two descriptors the kernel writes.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both descriptors were just created and belong to nobody else.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// Lets the next program keep this descriptor. Returns its number.
fn inheritable(fd: OwnedFd) -> io::Result<i32> {
    let raw = fd.into_raw_fd();
    // SAFETY: `raw` is open and owned by this process until exec.
    if unsafe { libc::fcntl(raw, libc::F_SETFD, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(raw)
}

/// Becomes the application. Returns only if that failed.
pub fn start(plan: &Plan, paths: &Paths, flatpak_id: Option<&str>) -> Result<Infallible, String> {
    let fail = |what: &str| {
        let what = what.to_owned();
        move |e: io::Error| format!("{what}: {e}")
    };
    let mut sync_fd = None;
    let mut instance_fd = None;
    if let Some(sandbox) = &plan.sandbox {
        for dir in &sandbox.create {
            create_private_dir(dir).map_err(fail("cannot create the app's private folder"))?;
        }
        if let Some(proxy) = &sandbox.proxy {
            let fd = start_proxy(proxy).map_err(fail("cannot start the filtered D-Bus connection"))?;
            sync_fd = Some(inheritable(fd).map_err(fail("cannot prepare the sandbox"))?);
        }
    }
    if let (Some(limits), Some(app_id)) = (&plan.flatpak_limits, flatpak_id) {
        let fd = start_limiter(app_id, limits).map_err(fail("cannot prepare the resource limits"))?;
        instance_fd = Some(inheritable(fd).map_err(fail("cannot prepare the resource limits"))?);
    }

    let line = plan.command(sync_fd, instance_fd);
    let program = line.first().ok_or("there is nothing to run")?;
    let program = program.to_str().and_then(find_in_path).ok_or_else(|| {
        format!("the program {} was not found", program.to_string_lossy())
    })?;
    let mut cmd = Command::new(program);
    cmd.args(&line[1..]);
    for change in &plan.env {
        match change {
            EnvChange::Set(k, v) => cmd.env(k, v),
            EnvChange::Unset(k) => cmd.env_remove(k),
        };
    }
    // Where PermiTux itself was told to start has no meaning for the app.
    cmd.current_dir(plan.cwd.as_deref().unwrap_or(&paths.home));

    // From here on this process is restricted too. Nothing may fail open: every
    // error returns before the application exists.
    kernel::apply_landlock(&plan.landlock).map_err(fail("the kernel refused the network rules"))?;
    if let Some(rules) = plan.seccomp {
        kernel::apply_seccomp(rules).map_err(fail("the kernel refused the system-call rules"))?;
    }
    if plan.sandbox.is_some() {
        apparmor::enter_on_exec();
    }
    Err(format!("cannot start the application: {}", cmd.exec()))
}

/// Starts `xdg-dbus-proxy` and waits until its sockets exist. The proxy stops by
/// itself when the returned pipe end is closed everywhere, that is, when the
/// sandbox is gone.
fn start_proxy(proxy: &Proxy) -> io::Result<OwnedFd> {
    if let Some(parent) = proxy.dir.parent() {
        create_private_dir(parent)?;
        remove_stale(parent);
    }
    create_private_dir(&proxy.dir)?;
    let (ours, theirs) = pipe()?;
    let theirs_raw = theirs.as_raw_fd();
    let mut cmd = Command::new(&proxy.program);
    cmd.arg(format!("--fd={theirs_raw}")).args(&proxy.args);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).process_group(0);
    // SAFETY: only async-signal-safe `fcntl` runs between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            if libc::fcntl(theirs_raw, libc::F_SETFD, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    drop(theirs);
    let mut reader = File::from(ours);
    let mut ready = [0u8; 1];
    if reader.read_exact(&mut ready).is_err() {
        let status = child.wait()?;
        return Err(io::Error::other(format!("xdg-dbus-proxy stopped early ({status})")));
    }
    Ok(reader.into())
}

/// Removes socket directories of sandboxes that have ended.
fn remove_stale(parent: &Path) {
    for e in fs::read_dir(parent).into_iter().flatten().flatten() {
        let dir = e.path();
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|a| a.as_secs() > 10));
        let alive = ["session", "system"].iter().any(|s| UnixStream::connect(dir.join(s)).is_ok());
        if old && !alive {
            for s in ["session", "system"] {
                let _ = fs::remove_file(dir.join(s));
            }
            let _ = fs::remove_dir(&dir);
        }
    }
}

/// Starts the short-lived helper that puts limits on a Flatpak's unit. Flatpak
/// reports the instance number through the returned pipe end.
fn start_limiter(app_id: &str, limits: &[String]) -> io::Result<OwnedFd> {
    let (theirs, ours) = pipe()?;
    let raw = theirs.as_raw_fd();
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(["limit-flatpak", "--fd", &raw.to_string(), "--app-id", app_id, "--"]).args(limits);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).process_group(0);
    // SAFETY: only async-signal-safe `fcntl` runs between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            if libc::fcntl(raw, libc::F_SETFD, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn()?;
    Ok(ours)
}

/// Waits for the Flatpak's unit, limits it, and checks that the limits are in
/// force. If that fails the application is closed: it must not run unlimited.
pub fn limit_flatpak(fd: i32, app_id: &str, properties: &[String]) -> Result<(), String> {
    // SAFETY: the parent passed this descriptor for exactly this purpose.
    let mut pipe = unsafe { File::from_raw_fd(fd) };
    let mut instance = String::new();
    pipe.read_to_string(&mut instance).map_err(|e| e.to_string())?;
    let instance = instance.trim().to_owned();
    if instance.is_empty() {
        return Ok(()); // Flatpak itself failed and has already said why.
    }
    let result = apply_flatpak_limits(app_id, &instance, properties);
    if let Err(why) = &result {
        if let Some(flatpak) = trusted_program("flatpak") {
            let _ = Command::new(flatpak).args(["kill", &instance]).status();
        }
        crate::prompt::error("The app was closed", &format!("Its resource limits could not be applied: {why}"));
    }
    result
}

fn apply_flatpak_limits(app_id: &str, instance: &str, properties: &[String]) -> Result<(), String> {
    let systemctl = trusted_program("systemctl").ok_or("systemctl is missing")?;
    let scope = format!("app-flatpak-{app_id}-{instance}.scope");
    let slice = flatpak_slice(app_id);
    let deadline = Instant::now() + Duration::from_secs(5);
    let cgroup = loop {
        let out = Command::new(&systemctl)
            .args(["--user", "show", "--value", "--property=ControlGroup", &scope])
            .output()
            .map_err(|e| e.to_string())?;
        let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !path.is_empty() {
            break path;
        }
        if Instant::now() > deadline {
            return Err("Flatpak did not create a unit for the app".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // The app's own slice also holds helpers started through Flatpak's portal.
    let (unit, cgroup) = match cgroup.rsplit_once('/') {
        Some((parent, _)) if parent.ends_with(&format!("/{slice}")) => (slice, parent.to_owned()),
        _ => (scope, cgroup),
    };
    let status = Command::new(&systemctl)
        .args(["--user", "set-property", "--runtime", &unit])
        .args(properties)
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("the service manager refused the limits".into());
    }
    verify(&Path::new("/sys/fs/cgroup").join(cgroup.trim_start_matches('/')), properties)
}

/// Reads the limits back from the kernel.
fn verify(cgroup: &Path, properties: &[String]) -> Result<(), String> {
    for (prefix, file) in [("MemoryMax=", "memory.max"), ("TasksMax=", "pids.max"), ("CPUQuota=", "cpu.max")] {
        let Some(value) = properties.iter().find_map(|p| p.strip_prefix(prefix)) else { continue };
        if value.is_empty() || value == "infinity" {
            continue;
        }
        let actual = fs::read_to_string(cgroup.join(file)).map_err(|e| format!("{file}: {e}"))?;
        if actual.starts_with("max") {
            return Err(format!("{file} is still unlimited"));
        }
    }
    Ok(())
}

/// Starts this same command again inside a terminal window, for terminal apps
/// that were not started from one. Returns only on failure.
pub fn in_terminal() -> String {
    const TERMINALS: [(&str, &[&str]); 16] = [
        ("xdg-terminal-exec", &[]),
        ("konsole", &["-e"]),
        ("gnome-terminal", &["--"]),
        ("ptyxis", &["--"]),
        ("kgx", &["--"]),
        ("cosmic-term", &["--"]),
        ("xfce4-terminal", &["-x"]),
        ("tilix", &["-e"]),
        ("qterminal", &["-e"]),
        ("alacritty", &["-e"]),
        ("kitty", &[]),
        ("foot", &[]),
        ("mate-terminal", &["-x"]),
        ("lxterminal", &["-e"]),
        ("x-terminal-emulator", &["-e"]),
        ("xterm", &["-e"]),
    ];
    let found = TERMINALS.iter().find_map(|(name, flags)| Some((trusted_program(name)?, *flags)));
    let Some((terminal, flags)) = found else {
        return "this is a terminal application and no known terminal was found".into();
    };
    let me = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => return e.to_string(),
    };
    let error = Command::new(terminal).args(flags).arg(me).args(std::env::args_os().skip(1)).exec();
    format!("cannot open a terminal: {error}")
}
