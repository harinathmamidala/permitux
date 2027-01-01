//! Finding out whether an application is already running. Many apps pass a new
//! launch to the running copy, which would ignore one-time settings.

use crate::caps::Capabilities;
use crate::discovery::{App, Kind};
use crate::plan::unit_escape;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::process::{Command, Stdio};

pub fn is_running(app: &App, caps: &Capabilities) -> bool {
    match &app.kind {
        Kind::Flatpak { app_id } => caps.flatpak.as_ref().is_some_and(|f| {
            Command::new(f)
                .args(["ps", "--columns=application"])
                .stdin(Stdio::null())
                .output()
                .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).lines().any(|l| l.trim() == app_id))
        }),
        _ => native_running(app),
    }
}

fn native_running(app: &App) -> bool {
    let own_cgroup = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let Ok(uid) = fs::metadata("/proc/self").map(|m| m.uid()) else { return false };
    let id = unit_escape(&app.id);
    let prefixes =
        [format!("/app-{id}-"), format!("/app-{id}@"), format!("/app-{id}.s"), format!("/app-permitux-{id}-")];
    // An interpreter runs many different applications, so seeing it says nothing.
    let program = app.program.as_deref().filter(|p| !is_interpreter(p));
    let me = std::process::id().to_string();
    fs::read_dir("/proc").into_iter().flatten().flatten().any(|e| {
        let name = e.file_name();
        let Some(pid) = name.to_str().filter(|n| n.bytes().all(|b| b.is_ascii_digit())) else { return false };
        if pid == me || !e.metadata().is_ok_and(|m| m.uid() == uid) {
            return false;
        }
        let dir = e.path();
        if program.is_some_and(|p| fs::read_link(dir.join("exe")).is_ok_and(|x| x == p)) {
            return true;
        }
        // The desktop puts this very launch in a unit named after the app too.
        fs::read_to_string(dir.join("cgroup"))
            .is_ok_and(|c| c != own_cgroup && prefixes.iter().any(|p| c.contains(p.as_str())))
    })
}

/// Programs that run other programs' code. Scripts need no entry here: a running
/// script shows its interpreter, so it never matches by file name anyway.
fn is_interpreter(program: &std::path::Path) -> bool {
    let name = program.file_name().unwrap_or_default().to_string_lossy();
    let base = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '-');
    [
        "sh", "bash", "dash", "zsh", "fish", "busybox", "env", "python", "perl", "ruby", "lua", "node", "java", "gjs",
        "electron", "mono", "dotnet", "wine", "wine64", "wine-preloader",
    ]
    .contains(&base)
        || ["electron", "wine"].contains(&&*name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpreters_do_not_identify_an_app() {
        for p in ["/usr/bin/python3.14", "/usr/bin/bash", "/usr/lib/jvm/x/bin/java", "/usr/lib/electron39/electron"] {
            assert!(is_interpreter(p.as_ref()), "{p}");
        }
        for p in ["/usr/bin/blender", "/opt/google/chrome/chrome", "/usr/bin/kate"] {
            assert!(!is_interpreter(p.as_ref()), "{p}");
        }
    }
}
