//! One-time changes to an application's policy, and what they mean for safety.

use crate::gpu::{self, Gpu};
use crate::folders::Folder;
use crate::policy::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Override {
    Gpu(GpuChoice),
    Network(bool),
    Files(FilesPreset),
    /// Replace the whole policy with a profile.
    Profile(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilesPreset {
    Full,
    ReadOnly,
    Restricted,
}

/// Applies overrides in order. `profile` looks up a profile's policy.
pub fn apply<E>(
    saved: &Policy,
    overrides: &[Override],
    profile: impl Fn(&str) -> Result<Policy, E>,
) -> Result<Policy, E> {
    let mut p = saved.clone();
    for o in overrides {
        match o {
            Override::Gpu(g) => p.gpu = g.clone(),
            Override::Network(true) => p.network = Network::default(),
            Override::Network(false) => p.network.access = NetworkAccess::Blocked,
            Override::Files(FilesPreset::Full) => p.files = Files::default(),
            Override::Files(FilesPreset::ReadOnly) => {
                p.files.home = HomeAccess::ReadOnly;
                for a in p.files.folders.values_mut() {
                    *a = (*a).min(Access::ReadOnly);
                }
                for c in &mut p.files.custom {
                    c.access = c.access.min(Access::ReadOnly);
                }
            }
            Override::Files(FilesPreset::Restricted) => {
                p.files = Files { home: HomeAccess::Private, keep_app_data: true, ..Files::default() };
            }
            Override::Profile(id) => p = profile(id)?,
        }
    }
    Ok(p)
}

/// What the application gets for a folder under these settings.
pub fn folder_access(files: &Files, folder: Folder) -> Access {
    files.folders.get(&folder).copied().unwrap_or(home_default(files.home))
}

fn home_default(home: HomeAccess) -> Access {
    match home {
        HomeAccess::Full => Access::ReadWrite,
        HomeAccess::ReadOnly => Access::ReadOnly,
        HomeAccess::Private => Access::None,
    }
}

/// Protections that `new` gives up compared to `old`, in plain words. Empty
/// means the change cannot make the application less restricted.
pub fn loosened(old: &Policy, new: &Policy) -> Vec<String> {
    let mut out = Vec::new();
    let mut say = |cond: bool, text: &str| {
        if cond {
            out.push(text.to_owned());
        }
    };
    say(old.restricts_network() && !new.restricts_network(), "Internet and network access is allowed");

    let home_rank = |h: HomeAccess| match h {
        HomeAccess::Private => 0,
        HomeAccess::ReadOnly => 1,
        HomeAccess::Full => 2,
    };
    if home_rank(new.files.home) > home_rank(old.files.home) {
        say(
            true,
            if new.files.home == HomeAccess::Full {
                "The app can read and change your personal files"
            } else {
                "The app can read your personal files"
            },
        );
    } else {
        for f in Folder::ALL {
            say(
                folder_access(&new.files, f) > folder_access(&old.files, f),
                &format!("More access to {}", f.label()),
            );
        }
        let custom = |files: &Files, c: &CustomFolder| {
            files.custom.iter().find(|o| o.path == c.path).map(|o| o.access)
        };
        for c in &new.files.custom {
            let before = custom(&old.files, c).unwrap_or(home_default(old.files.home));
            say(c.access > before, &format!("More access to {}", c.path.display()));
        }
        for c in &old.files.custom {
            let lifted =
                custom(&new.files, c).is_none() && home_default(new.files.home) > c.access;
            say(lifted, &format!("More access to {}", c.path.display()));
        }
        say(
            new.files.home == HomeAccess::Private && new.files.keep_app_data && !old.files.keep_app_data
                && old.files.home == HomeAccess::Private,
            "The app can use its existing settings and data",
        );
    }

    let (oh, nh) = (&old.hardware, &new.hardware);
    say(nh.camera && !oh.camera, "Camera is allowed");
    say(nh.audio && !oh.audio, "Sound and microphone are allowed");
    say(nh.bluetooth && !oh.bluetooth, "Bluetooth is allowed");
    say(nh.usb && !oh.usb, "USB devices are allowed");
    say(nh.printers && !oh.printers, "Printers are allowed");
    say(nh.screen_capture && !oh.screen_capture, "Screen capture is allowed");
    say(new.privacy.keyring && !old.privacy.keyring, "Saved passwords are accessible");
    say(new.privacy.x11 && !old.privacy.x11, "X11 display access is allowed");
    say(new.resources.background && !old.resources.background, "Background processes may keep running");
    out
}

/// A policy in short phrases; empty when it restricts nothing.
pub fn describe(p: &Policy, gpus: &[Gpu]) -> Vec<String> {
    let mut out = Vec::new();
    if p.restricts_network() {
        out.push("No internet".into());
    }
    let card = gpu::choice_label(&p.gpu, gpus);
    if !card.is_empty() {
        out.push(card);
    }
    match p.files.home {
        HomeAccess::Private => out.push("Private files".into()),
        HomeAccess::ReadOnly => out.push("Read-only files".into()),
        HomeAccess::Full if p.restricts_files() => out.push("Some folders restricted".into()),
        HomeAccess::Full => {}
    }
    let hw = &p.hardware;
    let off: Vec<&str> = [
        (hw.camera, "camera"),
        (hw.audio, "sound"),
        (hw.bluetooth, "Bluetooth"),
        (hw.usb, "USB"),
        (hw.printers, "printers"),
        (hw.screen_capture, "screen capture"),
        (p.privacy.keyring, "saved passwords"),
        (p.privacy.x11, "X11"),
    ]
    .into_iter()
    .filter_map(|(on, n)| (!on).then_some(n))
    .collect();
    if !off.is_empty() {
        out.push(format!("No {}", off.join(", ")));
    }
    let r = &p.resources;
    if let Some(c) = r.cpu_percent {
        out.push(format!("Processor {c}%"));
    }
    if let Some(m) = r.memory_mb {
        out.push(format!("Memory {m} MB"));
    }
    if let Some(n) = r.max_processes {
        out.push(format!("{n} processes"));
    }
    match r.priority {
        Priority::Low => out.push("Low priority".into()),
        Priority::High => out.push("High priority".into()),
        Priority::Normal => {}
    }
    if !r.background {
        out.push("No background processes".into());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::builtin_profiles;

    fn run(p: &Policy, o: &[Override]) -> Policy {
        apply::<()>(p, o, |id| Ok(builtin_profiles().into_iter().find(|x| x.id == id).unwrap().policy)).unwrap()
    }

    fn strict() -> Policy {
        builtin_profiles()[0].policy.clone()
    }

    #[test]
    fn gpu_override_changes_nothing_else_and_needs_no_warning() {
        let saved = strict();
        let p = run(&saved, &[Override::Gpu(GpuChoice::Dedicated)]);
        assert!(loosened(&saved, &p).is_empty());
        assert_eq!(Policy { gpu: GpuChoice::Default, ..p }, saved);
    }

    #[test]
    fn opening_up_is_reported() {
        let saved = strict();
        assert!(!loosened(&saved, &run(&saved, &[Override::Network(true)])).is_empty());
        assert!(!loosened(&saved, &run(&saved, &[Override::Files(FilesPreset::Full)])).is_empty());
        assert!(!loosened(&saved, &run(&saved, &[Override::Files(FilesPreset::ReadOnly)])).is_empty());
        assert!(!loosened(&saved, &run(&saved, &[Override::Files(FilesPreset::Restricted)])).is_empty());
        assert!(!loosened(&saved, &run(&saved, &[Override::Profile("performance".into())])).is_empty());
    }

    #[test]
    fn tightening_is_not_reported() {
        let open = Policy::default();
        for o in [
            Override::Network(false),
            Override::Files(FilesPreset::ReadOnly),
            Override::Files(FilesPreset::Restricted),
            Override::Profile("strict-privacy".into()),
        ] {
            assert_eq!(loosened(&open, &run(&open, &[o])), Vec::<String>::new());
        }
        assert!(loosened(&strict(), &strict()).is_empty());
    }

    #[test]
    fn read_only_override_keeps_hidden_folders_hidden() {
        let mut saved = Policy::default();
        saved.files.folders.insert(Folder::Documents, Access::None);
        saved.files.folders.insert(Folder::Music, Access::ReadWrite);
        let p = run(&saved, &[Override::Files(FilesPreset::ReadOnly)]);
        assert_eq!(p.files.folders[&Folder::Documents], Access::None);
        assert_eq!(p.files.folders[&Folder::Music], Access::ReadOnly);
        assert!(loosened(&saved, &p).is_empty());
    }

    #[test]
    fn removing_a_hidden_custom_folder_is_reported() {
        let mut saved = Policy::default();
        saved.files.custom.push(CustomFolder { path: "/home/u/secret".into(), access: Access::None });
        assert!(!loosened(&saved, &Policy::default()).is_empty());
    }
}
