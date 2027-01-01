//! Runs the real launcher on a made-up application and checks, from inside,
//! that each restriction holds. Uses a temporary home directory; nothing of the
//! user's is read or changed. Checks are skipped (with a message) on machines
//! that lack the mechanism.

#![allow(clippy::field_reassign_with_default)]

use permitux_core::caps::Capabilities;
use permitux_core::desktop_entry::quote_exec_arg;
use permitux_core::folders::Folder;
use permitux_core::paths::Paths;
use permitux_core::policy::*;
use permitux_core::store::{AppConfig, Settings, Store, builtin_profiles};
use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

struct World {
    _dir: tempfile::TempDir,
    home: PathBuf,
    sys: PathBuf,
    /// Differs per test, because "is it already running?" looks at the real system.
    id: String,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::Builder::new().prefix("e2e").tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let base = fs::canonicalize(dir.path()).unwrap();
        let (home, sys) = (base.join("home"), base.join("sys"));
        fs::create_dir_all(sys.join("applications")).unwrap();
        for d in ["Documents", "Downloads", "Pictures", ".config", ".local/share"] {
            fs::create_dir_all(home.join(d)).unwrap();
        }
        fs::write(home.join("Documents/secret.txt"), "SECRET").unwrap();
        fs::write(home.join("Downloads/file.txt"), "DOWNLOAD").unwrap();
        fs::write(home.join(".bashrc"), "original").unwrap();
        let id = format!("probe{}", dir.path().file_name().unwrap().to_string_lossy());
        Self { _dir: dir, home, sys, id }
    }

    fn store(&self) -> Store {
        let home = self.home.clone();
        Store::new(&Paths::from_lookup(|k| (k == "HOME").then(|| home.clone().into())).unwrap())
    }

    /// Runs a shell script as the application `probe` under the given policy.
    fn run(&self, policy: &Policy, script: &str) -> Output {
        self.store().save_app(&AppConfig::custom(&self.id, policy.clone())).unwrap();
        self.launch(script, &[], &[])
    }

    fn launch(&self, script: &str, options: &[&str], open: &[&str]) -> Output {
        self.launch_from(&[], script, options, open)
    }

    /// Like `launch`, by a program with these environment variables.
    fn launch_from(&self, parent: &[(&str, &str)], script: &str, options: &[&str], open: &[&str]) -> Output {
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName=Probe\nExec=/bin/bash -c {} probe %F\n",
            quote_exec_arg(script)
        );
        fs::write(self.sys.join(format!("applications/{}.desktop", self.id)), entry).unwrap();
        let mut c = Command::new(env!("CARGO_BIN_EXE_permitux-launch"));
        c.args(["run", "--app", &self.id]).args(options).arg("--").args(open);
        c.env("HOME", &self.home).env("XDG_DATA_DIRS", &self.sys);
        for k in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "WAYLAND_DISPLAY", "DISPLAY"] {
            c.env_remove(k); // Without a display, no question window can open.
        }
        c.envs(parent.iter().copied()).stdin(Stdio::null()).output().unwrap()
    }
}

fn text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}

#[track_caller]
fn expect(o: &Output, wanted: &str) {
    assert_eq!(text(o), wanted, "\nstderr: {}", String::from_utf8_lossy(&o.stderr));
}

fn sandbox_available() -> bool {
    let ok = Capabilities::detect().bwrap.is_ok();
    if !ok {
        eprintln!("skipped: no working sandbox here");
    }
    ok
}

fn private() -> Policy {
    Policy { files: Files { home: HomeAccess::Private, ..Files::default() }, ..Policy::default() }
}

#[test]
fn unrestricted_app_runs_normally() {
    let w = World::new();
    expect(&w.run(&Policy::default(), "cat ~/Documents/secret.txt"), "SECRET");
}

#[test]
fn the_card_for_all_apps_applies_unless_the_app_or_the_launch_says_otherwise() {
    let gpus = Capabilities::detect().gpus;
    let cards = permitux_core::gpu::choices(&gpus);
    let [(first, _), (second, _), ..] = &cards[..] else {
        eprintln!("skipped: one graphics card");
        return;
    };
    let w = World::new();
    let show = "echo ${__GLX_VENDOR_LIBRARY_NAME-}${DRI_PRIME-}${MESA_VK_DEVICE_SELECT-}";
    let only = |pci: &str| GpuChoice::Specific(pci.into());
    w.store().save_settings(&Settings { gpu: only(&first.pci), ..Settings::default() }).unwrap();
    let general = text(&w.launch(show, &[], &[]));
    assert!(!general.is_empty());
    expect(&w.launch(show, &["--gpu", "both"], &[]), "");
    let own = text(&w.run(&Policy { gpu: only(&second.pci), ..Policy::default() }, show));
    assert!(!own.is_empty() && own != general, "{own} {general}");
    // "Both" also undoes what an app inherits from the one that started it.
    let inherited = [("__GLX_VENDOR_LIBRARY_NAME", "x"), ("DRI_PRIME", "1")];
    w.store().save_app(&AppConfig::custom(&w.id, Policy { gpu: GpuChoice::Both, ..Policy::default() })).unwrap();
    expect(&w.launch_from(&inherited, show, &[], &[]), "");
}

#[test]
fn blocked_network() {
    if !sandbox_available() {
        return;
    }
    let w = World::new();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let script = format!("(exec 3<>/dev/tcp/127.0.0.1/{port}) 2>/dev/null && echo open || echo closed; tail -n +3 /proc/net/dev | wc -l");
    let open = text(&w.run(&Policy::default(), &script));
    assert!(open.starts_with("open"), "{open}");
    let mut p = Policy::default();
    p.network.access = NetworkAccess::Blocked;
    expect(&w.run(&p, &script), "closed\n1");
}

#[test]
fn private_files_with_exceptions() {
    if !sandbox_available() {
        return;
    }
    let w = World::new();
    let mut p = private();
    p.files.folders.insert(Folder::Downloads, Access::ReadOnly);
    p.files.folders.insert(Folder::Pictures, Access::ReadWrite);
    let out = w.run(
        &p,
        "cat ~/Documents/secret.txt 2>/dev/null || echo hidden; cat ~/Downloads/file.txt; echo; \
         (echo x > ~/Downloads/new) 2>/dev/null || echo read-only; echo saved > ~/Pictures/p; echo own > ~/note",
    );
    expect(&out, "hidden\nDOWNLOAD\nread-only");
    assert_eq!(fs::read_to_string(w.home.join("Pictures/p")).unwrap(), "saved\n");
    assert!(!w.home.join("note").exists(), "the real home stays untouched");
    expect(&w.run(&p, "cat ~/note"), "own"); // The private home persists.
}

#[test]
fn nothing_outside_the_home_folder_leaks() {
    if !sandbox_available() {
        return;
    }
    let w = World::new();
    // The test directory itself lies in the developer's home, outside $HOME.
    let outside = w.sys.join(format!("applications/{}.desktop", w.id));
    let script = format!("cat {} 2>/dev/null || echo hidden; ls -A /home /root /mnt /media 2>/dev/null | grep -c secret", outside.display());
    expect(&w.run(&private(), &script), "hidden\n0");
}

#[test]
fn escape_attempts() {
    if !sandbox_available() {
        return;
    }
    let w = World::new();
    let secret = w.home.join("Documents/secret.txt");
    let s = secret.display();
    let script = format!(
        "systemd-run --user --wait -q -P -- cat {s} 2>/dev/null; \
         systemctl --user show-environment 2>/dev/null; \
         unshare -Urm sh -c 'umount -l $HOME; cat {s}' 2>/dev/null; \
         for p in /proc/[0-9]*; do cat $p/root{s} 2>/dev/null; done; \
         flatpak-spawn --host cat {s} 2>/dev/null; \
         ls $XDG_RUNTIME_DIR | tr '\\n' ' '; ls -A /tmp | tr '\\n' ' '; echo done"
    );
    let out = text(&w.run(&private(), &script));
    assert!(!out.contains("SECRET") && !out.contains("PATH="), "{out}");
    assert!(out.ends_with("done"));
    for name in ["systemd", "gnupg", "permitux"] {
        assert!(!out.contains(name), "{name} is reachable: {out}");
    }
}

#[test]
fn own_settings_are_out_of_reach_even_when_shared() {
    if !sandbox_available() {
        return;
    }
    let w = World::new();
    let mut p = private();
    p.files.custom = vec![
        CustomFolder { path: w.home.join(".config"), access: Access::ReadWrite },
        CustomFolder { path: w.home.join(".local"), access: Access::ReadWrite },
    ];
    let script = "find ~/.config/permitux ~/.local/share/permitux ~/.local/state/permitux -mindepth 1; \
                  (echo x > ~/.config/permitux/x) 2>/dev/null || echo refused; \
                  mv ~/.config/permitux ~/.config/gone 2>/dev/null || echo refused";
    expect(&w.run(&p, script), "refused\nrefused");
    // The same with the whole home folder visible and only the network off.
    let mut p = Policy::default();
    p.network.access = NetworkAccess::Blocked;
    expect(&w.run(&p, &format!("{script}; (echo x >> ~/.bashrc) 2>/dev/null || echo refused; echo y > ~/normal")), "refused\nrefused\nrefused");
    assert_eq!(fs::read_to_string(w.home.join(".bashrc")).unwrap(), "original");
    assert!(w.home.join("normal").exists());
}

#[test]
fn read_only_home() {
    if !sandbox_available() {
        return;
    }
    let w = World::new();
    let mut p = Policy::default();
    p.files.home = HomeAccess::ReadOnly;
    p.files.folders.insert(Folder::Pictures, Access::ReadWrite);
    p.files.folders.insert(Folder::Downloads, Access::None);
    let out = w.run(
        &p,
        "cat ~/Documents/secret.txt; echo; echo changed > ~/Documents/secret.txt; echo k > ~/Pictures/k; ls -A ~/Downloads | wc -l",
    );
    expect(&out, "SECRET\n0");
    assert_eq!(fs::read_to_string(w.home.join("Documents/secret.txt")).unwrap(), "SECRET");
    assert!(w.home.join("Pictures/k").exists());
}

#[test]
fn hardware() {
    if !sandbox_available() {
        return;
    }
    let w = World::new();
    let mut p = Policy::default();
    p.hardware = builtin_profiles()[0].policy.hardware.clone();
    p.privacy.x11 = false; // No Wayland here, so X11 is the only screen to protect.
    let out = w.run(
        &p,
        "ls /dev | grep -cE '^(video|media|snd|hidraw|bus)'; ls $XDG_RUNTIME_DIR | grep -cE 'pulse|pipewire'; ls -d /run/cups 2>/dev/null; \
         busctl --system call org.bluez / org.freedesktop.DBus.Peer Ping 2>/dev/null && echo bluez; \
         python3 -c 'import socket\ntry: socket.socket(31,3,1); print(\"bt\")\nexcept OSError: pass' 2>/dev/null; echo end",
    );
    expect(&out, "0\n0\nend");
}

#[test]
fn resource_limits() {
    let caps = Capabilities::detect();
    if caps.systemd_run.is_err() || !["cpu", "memory", "pids"].iter().all(|c| caps.controllers.contains(*c)) {
        return;
    }
    let w = World::new();
    let mut p = Policy::default();
    p.resources = Resources {
        cpu_percent: Some(50),
        memory_mb: Some(256),
        max_processes: Some(60),
        priority: Priority::Low,
        background: true,
    };
    let cores = std::thread::available_parallelism().unwrap().get() as u64;
    let out = w.run(&p, "cd /sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); cat memory.max memory.swap.max pids.max cpu.max cpu.weight");
    expect(&out, &format!("268435456\n0\n60\n{} 100000\n20", 50_000 * cores));
    // And the kernel acts on it: this shell tries to hold about 600 MB.
    let out = w.run(&p, "x=$(head -c 600000000 /dev/zero | tr '\\0' x); echo survived");
    assert!(!text(&out).contains("survived"));
}

/// Chrome, for one, asks systemd to move it into a unit of its own.
#[test]
fn apps_cannot_leave_their_limits() {
    let caps = Capabilities::detect();
    if !sandbox_available() || caps.systemd_run.is_err() || !caps.controllers.contains("memory") {
        return;
    }
    let w = World::new();
    let mut p = Policy::default();
    p.resources.memory_mb = Some(256);
    let out = w.run(
        &p,
        "me=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); \
         systemd-run --user --scope -q -- echo moved 2>/dev/null; \
         (echo $$ > $me/../cgroup.procs) 2>/dev/null && echo climbed; \
         (echo max > $me/memory.max) 2>/dev/null && echo raised; cat $me/memory.max",
    );
    expect(&out, "268435456");
}

#[test]
fn background_processes() {
    if !sandbox_available() {
        return;
    }
    let w = World::new();
    let script = "(sleep 1; echo late > ~/late) >/dev/null 2>&1 & exit 0";
    let mut p = Policy::default();
    p.resources.background = false;
    w.run(&p, script);
    std::thread::sleep(Duration::from_millis(1800));
    assert!(!w.home.join("late").exists());
    w.run(&Policy { hardware: Hardware { usb: false, ..Hardware::default() }, ..Policy::default() }, script);
    std::thread::sleep(Duration::from_millis(1800));
    assert!(w.home.join("late").exists());
}

#[test]
fn overrides_are_temporary_and_opening_up_needs_consent() {
    if !sandbox_available() {
        return;
    }
    let w = World::new();
    let strict = builtin_profiles()[0].policy.clone();
    w.run(&strict, "true");
    let read = || w.store().app(&w.id).unwrap();
    let before = read();
    for o in [["--network", "on"], ["--files", "full"], ["--profile", "performance"]] {
        let out = w.launch("echo started", &o, &[]);
        assert_eq!(text(&out), "", "{o:?} must not start without somebody agreeing");
    }
    // Tightening needs no question.
    w.run(&Policy::default(), "true");
    expect(&w.launch("cat ~/Documents/secret.txt 2>/dev/null || echo hidden", &["--files", "restricted"], &[]), "hidden");
    expect(&w.launch("cat ~/Documents/secret.txt", &[], &[]), "SECRET");
    w.store().save_app(&AppConfig::custom(&w.id, strict)).unwrap();
    assert_eq!(read(), before);
}

#[test]
fn damaged_settings_stop_the_launch() {
    let w = World::new();
    w.run(&Policy::default(), "true");
    let file = w.home.join(".config/permitux/apps").join(format!("{}.toml", w.id));
    fs::write(&file, "nonsense").unwrap();
    let out = w.launch("echo started", &[], &[]);
    assert!(!out.status.success());
    assert_eq!(text(&out), "");
}

#[test]
fn opening_a_file_shares_only_that_file() {
    if !sandbox_available() {
        return;
    }
    let w = World::new();
    w.run(&private(), "true");
    fs::write(w.home.join("Documents/a b.txt"), "OPENED").unwrap();
    let url = format!("file://{}/Documents/a%20b.txt", w.home.display());
    let out = w.launch(
        "cat ~/Documents/a\\ b.txt; echo; ls ~/Documents | wc -l; (echo x > ~/Documents/a\\ b.txt) 2>/dev/null || echo read-only",
        &[],
        &[&url],
    );
    expect(&out, "OPENED\n1\nread-only");
    // Nothing about the launch is recorded.
    assert_eq!(fs::read_dir(w.home.join(".local/state/permitux")).unwrap().count(), 0);
}

#[test]
fn no_permitux_process_stays_behind() {
    if !sandbox_available() {
        return;
    }
    let w = World::new();
    // The launcher must have become the sandbox: none of its own processes may
    // exist above the application.
    let mut p = Policy::default();
    p.network.access = NetworkAccess::Blocked;
    w.store().save_app(&AppConfig::custom(&w.id, p)).unwrap();
    let home = w.home.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1200));
        fs::read_dir("/proc")
            .unwrap()
            .flatten()
            .filter(|e| {
                let exe = fs::read_link(e.path().join("exe")).unwrap_or_default();
                let env = fs::read(e.path().join("environ")).unwrap_or_default();
                exe.ends_with("permitux-launch") && String::from_utf8_lossy(&env).contains(&*home.to_string_lossy())
            })
            .count()
    });
    w.launch("sleep 2", &[], &[]);
    assert_eq!(t.join().unwrap(), 0);
}
