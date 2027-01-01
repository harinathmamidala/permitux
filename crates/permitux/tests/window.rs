//! Opens the real window without a display and shows every page. This is what
//! catches mistakes in the C++ part.

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command};
use std::time::Duration;

struct World(tempfile::TempDir);

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for d in ["home", "run", "sys/applications"] {
            fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        fs::set_permissions(dir.path().join("run"), fs::Permissions::from_mode(0o700)).unwrap();
        let entry = "[Desktop Entry]\nType=Application\nName=One\nExec=/bin/sh\n";
        fs::write(dir.path().join("sys/applications/one.desktop"), entry).unwrap();
        Self(dir)
    }

    fn permitux(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_permitux"));
        c.args(args)
            .env("HOME", self.0.path().join("home"))
            .env("XDG_RUNTIME_DIR", self.0.path().join("run"))
            .env("XDG_DATA_DIRS", format!("{}:/usr/share", self.0.path().join("sys").display()))
            .env("QT_QPA_PLATFORM", "offscreen")
            .env("QT_FORCE_STDERR_LOGGING", "1")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .stderr(File::options().create(true).append(true).open(self.log()).unwrap());
        c
    }

    fn log(&self) -> std::path::PathBuf {
        self.0.path().join("log")
    }

    fn finish(&self, mut window: Child) {
        let early = window.try_wait().unwrap();
        let _ = window.kill();
        let _ = window.wait();
        let log = fs::read_to_string(self.log()).unwrap();
        assert!(early.is_none(), "the window closed by itself: {early:?}\n{log}");
        let mistakes: Vec<&str> = log.lines().filter(|l| ["QWidget", "QObject", "QLayout", "QPainter", "QFont", "terminate"].iter().any(|m| l.contains(m))).collect();
        assert!(mistakes.is_empty(), "{mistakes:#?}");
    }
}

fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

#[test]
fn every_page_loads() {
    let w = World::new();
    let window = w.permitux(&[]).spawn().unwrap();
    let socket = w.0.path().join("run/permitux-window");
    (0..100).take_while(|_| !socket.exists()).for_each(|_| pause(100));
    pause(1000);
    let help = w.permitux(&["--help"]).output().unwrap();
    let help = String::from_utf8(help.stdout).unwrap();
    let pages: Vec<&str> = help.split("Pages: ").nth(1).unwrap().trim().split(", ").collect();
    assert_eq!(pages.len(), 8);
    for page in pages {
        // Handed to the open window.
        assert!(w.permitux(&["--page", page]).status().unwrap().success());
        pause(150);
    }
    assert!(w.permitux(&["--app", "one"]).status().unwrap().success());
    pause(300);
    w.finish(window);
}

#[test]
fn prompts_load() {
    for kind in ["loosen", "running", "error"] {
        let w = World::new();
        let args = ["--prompt", kind, "--prompt-title", "Title", "--prompt-body", "Text"];
        let window = w.permitux(&args).spawn().unwrap();
        pause(1200);
        w.finish(window);
    }
}
