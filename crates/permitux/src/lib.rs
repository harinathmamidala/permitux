//! The PermiTux window. It edits PermiTux's settings and nothing else; closing
//! it ends the program completely.

mod backend;
mod instance;
mod ui;

use permitux_core::caps::Capabilities;
use permitux_core::integration::OWN_ID;
use permitux_core::paths::Paths;
use backend::{Backend, window};
use instance::{Claim, Request};
use std::process::ExitCode;

fn option(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

/// The whole program. A library, so that tests can use its parts.
pub fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("Usage: permitux [--app ID] [--page NAME]\n\nPages: {}", ui::SECTIONS.join(", "));
        return ExitCode::SUCCESS;
    }
    if let Some(kind) = option(&args, "--prompt") {
        // Exit status: 0 = go ahead, 10 = declined. Qt ends the program in
        // another way when it cannot open a window.
        let [title, body] = ["--prompt-title", "--prompt-body"].map(|o| option(&args, o).unwrap_or_default());
        let yes = window::run_prompt(OWN_ID, &kind, &title, &body);
        return if yes { ExitCode::SUCCESS } else { ExitCode::from(10) };
    }
    match run(&args) {
        Ok(status) => status,
        Err(e) => {
            eprintln!("permitux: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    let paths = Paths::from_env().map_err(|e| format!("cannot find your home folder: {e}"))?;
    let request = Request {
        page: option(args, "--page").unwrap_or_default(),
        app: option(args, "--app").unwrap_or_default(),
        token: std::env::var("XDG_ACTIVATION_TOKEN").unwrap_or_default(),
    };
    let runtime = paths.runtime.clone();
    let listener = match instance::claim(runtime.as_deref(), &request) {
        Claim::HandedOver => return Ok(ExitCode::SUCCESS),
        Claim::First(listener) => Some(listener),
        Claim::Unavailable => None,
    };
    let owns_socket = listener.is_some();
    let ui = ui::Ui::new(paths, Capabilities::detect());
    let status = window::run_window(Box::new(Backend { ui, request, listener }), OWN_ID);
    if let Some(dir) = runtime.filter(|_| owns_socket) {
        let _ = std::fs::remove_file(instance::socket_path(&dir));
    }
    Ok(ExitCode::from(status.clamp(0, 255) as u8))
}
