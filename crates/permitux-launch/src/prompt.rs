//! Questions and messages for the user. The window program shows them; without
//! it, or when it fails, the answer to every question is "no".

use permitux_core::integration::Programs;
use std::io::{BufRead, IsTerminal, Write};
use std::process::{Command, Stdio};

fn window(kind: &str, title: &str, body: &str) -> Option<bool> {
    let gui = Programs::locate().ok()?.gui;
    // Exit codes: 0 = accepted, 10 = declined, anything else = no window appeared.
    let status = Command::new(gui)
        .args(["--prompt", kind, "--prompt-title", title, "--prompt-body", body])
        .stdin(Stdio::null())
        .status()
        .ok()?;
    match status.code() {
        Some(0) => Some(true),
        Some(10) => Some(false),
        _ => None,
    }
}

fn ask(kind: &str, title: &str, body: &str) -> bool {
    if let Some(answer) = window(kind, title, body) {
        return answer;
    }
    if !std::io::stdin().is_terminal() {
        eprintln!("permitux-launch: {title}\n{body}\nNobody could be asked, so nothing was started.");
        return false;
    }
    eprint!("{title}\n{body}\nContinue? [y/N] ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).is_ok()
        && matches!(line.trim().to_lowercase().as_str(), "y" | "yes")
}

pub fn confirm_loosened(app: &str, loosened: &[String]) -> bool {
    let list: Vec<String> = loosened.iter().map(|l| format!("\u{2022} {l}")).collect();
    ask(
        "loosen",
        &format!("Open {app} with fewer restrictions?"),
        &format!("For this launch only:\n{}\n\nYour saved settings stay as they are.", list.join("\n")),
    )
}

pub fn confirm_running(app: &str) -> bool {
    ask(
        "running",
        &format!("{app} is already running"),
        "Many apps pass a new launch to the copy that is already open. These one-time settings would then have no effect. Close the app first to be sure.",
    )
}

pub fn error(title: &str, body: &str) {
    eprintln!("permitux-launch: {title}: {body}");
    if !std::io::stdin().is_terminal() {
        window("error", title, body);
    }
}
