//! Which controls can really be enforced for an application on this computer.
//!
//! This is the single source of truth: the window uses it to decide what to
//! show, and the planner uses it to refuse what it cannot deliver.

use crate::caps::Capabilities;
use crate::discovery::{App, Kind};
use crate::policy::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Feature {
    NetworkBlock,
    Gpu,
    Files,
    Camera,
    Audio,
    Bluetooth,
    Usb,
    Printers,
    ScreenCapture,
    Keyring,
    X11,
    Cpu,
    Memory,
    Processes,
    Priority,
    Background,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Support {
    Full,
    /// Works, with a limit the user should know about.
    Partial(String),
    Unavailable(String),
}

impl Support {
    pub fn available(&self) -> bool {
        !matches!(self, Support::Unavailable(_))
    }

    pub fn note(&self) -> Option<&str> {
        match self {
            Support::Full => None,
            Support::Partial(s) | Support::Unavailable(s) => Some(s),
        }
    }
}

fn no(reason: impl Into<String>) -> Support {
    Support::Unavailable(reason.into())
}

fn partly(reason: impl Into<String>) -> Support {
    Support::Partial(reason.into())
}

pub fn support(app: &App, caps: &Capabilities, feature: Feature) -> Support {
    use Feature::*;
    match &app.kind {
        Kind::Indirect { reason } => return no(reason.clone()),
        Kind::Snap { .. } if feature != Gpu => {
            return no("Snap apps are managed by the Snap service. Changing their permissions needs administrator rights");
        }
        _ => {}
    }
    match feature {
        Gpu => gpu(caps),
        Cpu | Memory | Processes | Priority => limits(app, caps, feature),
        _ => match &app.kind {
            Kind::Flatpak { .. } => flatpak(caps, feature),
            _ => native(app, caps, feature),
        },
    }
}

fn gpu(caps: &Capabilities) -> Support {
    if caps.gpus.len() < 2 {
        return no("This computer has only one graphics card");
    }
    partly("Works for OpenGL and Vulkan. Most apps follow it, but an app can still pick a card by itself")
}

fn limits(app: &App, caps: &Capabilities, feature: Feature) -> Support {
    if let Err(reason) = &caps.systemd_run {
        return no(reason.clone());
    }
    let controller = match feature {
        Feature::Cpu | Feature::Priority => "cpu",
        Feature::Memory => "memory",
        _ => "pids",
    };
    if !caps.controllers.contains(controller) {
        return no("This system does not let users limit this resource");
    }
    let hard = feature != Feature::Priority;
    match (&app.kind, feature) {
        (Kind::Native | Kind::AppImage { .. }, _) if hard && caps.bwrap.is_err() => {
            partly("App isolation does not work here, so an app could lift this limit by itself")
        }
        (_, Feature::Memory) => partly("The app is closed by the system if it needs more than this"),
        (Kind::Flatpak { .. }, _) => partly("Applied a moment after the app starts"),
        _ => Support::Full,
    }
}

fn flatpak(caps: &Capabilities, feature: Feature) -> Support {
    use Feature::*;
    if caps.flatpak.is_none() {
        return no("The flatpak command is missing");
    }
    match feature {
        ScreenCapture => no("Flatpak apps must already ask you each time through a system dialog"),
        Background => no("Flatpak manages this itself"),
        Camera => partly("The app can still ask for the camera through a system dialog"),
        Usb => partly("The app can still ask for a device through a system dialog"),
        Printers => partly("The app can still print through the system print dialog"),
        X11 => partly("An app that does not support Wayland will not start without this"),
        Files => partly("The app can still open files you pick in a file dialog, and keeps its own private folder"),
        _ => Support::Full,
    }
}

fn native(app: &App, caps: &Capabilities, feature: Feature) -> Support {
    use Feature::*;
    if let Err(reason) = &caps.bwrap {
        return no(reason.clone());
    }
    if !caps.seccomp {
        return no("Sandboxing is not available for this processor type");
    }
    if app.program.as_deref().is_some_and(is_setuid) {
        return no("This program needs elevated rights that a sandbox removes");
    }
    match feature {
        Printers => partly("Printing through the network stays possible unless network access is blocked"),
        ScreenCapture if !caps.wayland => no("On an X11 session every app can see the screen"),
        ScreenCapture => partly("X11 apps can still see each other unless X11 access is off"),
        X11 if !caps.wayland => partly("This is an X11 session, so graphical apps will not start without it"),
        X11 => partly("An app that does not support Wayland will not start without this"),
        Background => partly("Everything ends when the main process ends. Do not use this for apps that start through a helper"),
        _ => Support::Full,
    }
}

fn is_setuid(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o6000 != 0)
}

/// Every feature a policy relies on.
pub fn required(policy: &Policy) -> Vec<Feature> {
    use Feature::*;
    let hw = &policy.hardware;
    let r = &policy.resources;
    [
        (policy.network.access == NetworkAccess::Blocked, NetworkBlock),
        // With a single card, "both" is fulfilled as it is.
        (!matches!(policy.gpu, GpuChoice::Default | GpuChoice::Both), Gpu),
        (policy.restricts_files(), Files),
        (!hw.camera, Camera),
        (!hw.audio, Audio),
        (!hw.bluetooth, Bluetooth),
        (!hw.usb, Usb),
        (!hw.printers, Printers),
        (!hw.screen_capture, ScreenCapture),
        (!policy.privacy.keyring, Keyring),
        (!policy.privacy.x11, X11),
        (r.cpu_percent.is_some(), Cpu),
        (r.memory_mb.is_some(), Memory),
        (r.max_processes.is_some(), Processes),
        (r.priority != crate::policy::Priority::Normal, Feature::Priority),
        (!r.background, Background),
    ]
    .into_iter()
    .filter_map(|(needed, feature)| needed.then_some(feature))
    .collect()
}

impl Feature {
    pub fn label(self) -> &'static str {
        use Feature::*;
        match self {
            NetworkBlock => "Block internet and network",
            Gpu => "Choose graphics card",
            Files => "Folder access",
            Camera => "Camera",
            Audio => "Sound and microphone",
            Bluetooth => "Bluetooth",
            Usb => "USB devices",
            Printers => "Printers",
            ScreenCapture => "Screen capture",
            Keyring => "Saved passwords",
            X11 => "X11 display",
            Cpu => "Processor limit",
            Memory => "Memory limit",
            Processes => "Process limit",
            Priority => "Processor priority",
            Background => "Background processes",
        }
    }

    /// Preferences make an app run better, not safer, so a launch may go ahead
    /// without them as long as the user is told.
    pub fn is_preference(self) -> bool {
        matches!(self, Feature::Gpu | Feature::Priority)
    }

    /// Flatpak apps already have some restrictions built in. Where PermiTux has
    /// no control but the platform gives the same protection, a profile may
    /// still be used.
    pub fn covered_by_platform(self, app: &App) -> bool {
        matches!(app.kind, Kind::Flatpak { .. }) && self == Feature::ScreenCapture
    }
}
