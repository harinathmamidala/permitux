//! The bridge to the window, which is C++. Everything crosses as text: what the
//! user did goes in, and the page to show next comes back as JSON.

use crate::instance::{self, Request};
use crate::ui::{Effect, Page, Ui};
use serde::Serialize;
use serde_json::Value;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Command, Stdio};

#[cxx::bridge(namespace = "permitux")]
pub mod window {
    extern "Rust" {
        type Backend;
        /// Reports one thing the user did and returns what to show and do next.
        fn send(self: &mut Backend, what: &str, key: &str, value: &str) -> String;
    }

    unsafe extern "C++" {
        include!("permitux/src/window.h");
        fn run_window(backend: Box<Backend>, desktop_id: &str) -> i32;
        fn run_prompt(desktop_id: &str, kind: &str, title: &str, body: &str) -> bool;
        fn deliver(request: &str) -> bool;
    }
}

pub struct Backend {
    pub ui: Ui,
    /// What the window starts with.
    pub request: Request,
    pub listener: Option<UnixListener>,
}

#[derive(Serialize)]
struct Reply {
    page: Page,
    effects: Vec<Effect>,
}

impl Backend {
    fn send(&mut self, what: &str, key: &str, value: &str) -> String {
        let ui = &mut self.ui;
        match what {
            "start" => {
                let request = std::mem::take(&mut self.request);
                self.open(&request);
                if let Some(listener) = self.listener.take() {
                    instance::serve(listener, |r| serde_json::to_string(&r).is_ok_and(|r| window::deliver(&r)));
                }
            }
            "open" => {
                if let Ok(request) = serde_json::from_str(value) {
                    self.open(&request);
                }
            }
            "section" => ui.show_section(key),
            "back" => ui.back(),
            "close" => ui.close(),
            "save" => {
                ui.save();
            }
            "activate" => ui.activate(key),
            "change" => {
                if let Ok(value) = serde_json::from_str::<Value>(value) {
                    ui.change(key, &value);
                }
            }
            "answer" => ui.answer(key, value),
            "folder" => ui.add_folder(Path::new(key)),
            _ => {}
        }
        let mut effects = Vec::new();
        for effect in self.ui.take_effects() {
            effects.push(match effect {
                Effect::Launch(id) => match launch(&id) {
                    Ok(()) => continue,
                    Err(e) => Effect::Notify(format!("The launcher could not be started: {e}")),
                },
                other => other,
            });
        }
        serde_json::to_string(&Reply { page: self.ui.page(), effects }).unwrap_or_default()
    }

    fn open(&mut self, request: &Request) {
        if !request.page.is_empty() {
            self.ui.show_section(&request.page);
        }
        if !request.app.is_empty() {
            self.ui.open_app(&request.app);
        }
    }
}

/// Starts an application the same way its menu entry would.
fn launch(id: &str) -> std::io::Result<()> {
    let programs = permitux_core::integration::Programs::locate()?;
    let mut child = Command::new(programs.launcher)
        .args(["run", "--app", id])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()?;
    // Only collects the exit status; the app does not depend on it.
    std::thread::spawn(move || child.wait());
    Ok(())
}
