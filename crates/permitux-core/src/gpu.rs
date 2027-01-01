//! Finding graphics cards and steering applications to one of them.
//!
//! Selection works through environment variables read by the graphics
//! libraries. It is a preference: an application can still enumerate every card
//! itself, unless the sandbox hides the other device nodes.

use crate::policy::GpuChoice;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gpu {
    /// PCI address, e.g. `0000:01:00.0`.
    pub pci: String,
    pub vendor: u16,
    pub device: u16,
    pub name: String,
    pub kind: GpuKind,
    pub driver: String,
    pub render_node: Option<PathBuf>,
    pub card_node: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuKind {
    Integrated,
    Dedicated,
}

impl Gpu {
    /// The proprietary driver has its own selection mechanism; all others use Mesa.
    pub fn is_nvidia_proprietary(&self) -> bool {
        self.driver == "nvidia"
    }

    pub fn vendor_name(&self) -> &'static str {
        match self.vendor {
            0x8086 => "Intel",
            0x1002 => "AMD",
            0x10de => "NVIDIA",
            _ => "Other",
        }
    }
}

/// One change to the environment of the launched application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvChange {
    Set(String, String),
    Unset(String),
}

pub fn detect() -> Vec<Gpu> {
    detect_in(Path::new("/"))
}

/// Reads `/sys/class/drm` below `root`.
pub fn detect_in(root: &Path) -> Vec<Gpu> {
    let drm = root.join("sys/class/drm");
    let mut gpus: Vec<Gpu> = Vec::new();
    for entry in fs::read_dir(&drm).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_card = name.strip_prefix("card").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if !is_card {
            continue;
        }
        let Ok(device) = fs::canonicalize(entry.path().join("device")) else { continue };
        let (Some(vendor), Some(device_id)) = (read_hex(&device.join("vendor")), read_hex(&device.join("device"))) else {
            continue; // Not a PCI device (virtual or platform display).
        };
        let Some(pci) = device.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        if gpus.iter().any(|g| g.pci == pci) {
            continue;
        }
        let driver = fs::read_link(device.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let node = |prefix: &str| {
            fs::read_dir(device.join("drm")).ok()?.flatten().find_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with(prefix).then(|| PathBuf::from("/dev/dri").join(n))
            })
        };
        gpus.push(Gpu {
            name: gpu_name(root, &device, &pci, vendor, device_id),
            kind: classify(&device, &pci, vendor),
            render_node: node("renderD"),
            card_node: node("card"),
            pci,
            vendor,
            device: device_id,
            driver,
        });
    }
    gpus.sort_by(|a, b| a.pci.cmp(&b.pci));
    gpus
}

fn read_hex(path: &Path) -> Option<u16> {
    let text = fs::read_to_string(path).ok()?;
    u16::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
}

fn classify(device: &Path, pci: &str, vendor: u16) -> GpuKind {
    match vendor {
        // Intel integrated graphics is always device 02 on the root bus; Arc cards are not.
        0x8086 if pci.starts_with("0000:00:02.") => GpuKind::Integrated,
        // amdgpu's metrics table starts with size (u16) and format revision (u8).
        // Revision 1 is used by cards, 2 and 3 by processors with graphics.
        // Only separate cards are powered down when idle, and asking one for its
        // metrics would wake it.
        0x1002 if fs::read_to_string(device.join("power/runtime_status")).is_ok_and(|s| s.trim() == "suspended") => {
            GpuKind::Dedicated
        }
        0x1002 => match fs::read(device.join("gpu_metrics")).ok().and_then(|b| b.get(2).copied()) {
            Some(2 | 3) => GpuKind::Integrated,
            Some(_) => GpuKind::Dedicated,
            None => {
                let vram = fs::read_to_string(device.join("mem_info_vram_total"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok());
                if vram.is_some_and(|v| v <= 1 << 30) { GpuKind::Integrated } else { GpuKind::Dedicated }
            }
        },
        _ => GpuKind::Dedicated,
    }
}

/// Every card an application can be sent to, with the name to show for it.
pub fn choices(gpus: &[Gpu]) -> Vec<(&Gpu, String)> {
    gpus.iter()
        .filter(|g| g.render_node.is_some() && selection_problem(g, gpus).is_none())
        .map(|g| (g, label(g, gpus)))
        .collect()
}

/// The card's name, with its slot when the name alone is ambiguous.
pub fn label(gpu: &Gpu, gpus: &[Gpu]) -> String {
    if gpus.iter().filter(|g| g.name == gpu.name).count() > 1 {
        format!("{} (slot {})", gpu.name, gpu.pci.trim_start_matches("0000:"))
    } else {
        gpu.name.clone()
    }
}

/// What to call having every card.
pub fn all_label(gpus: &[Gpu]) -> &'static str {
    if gpus.len() > 2 { "All graphics cards" } else { "Both graphics cards" }
}

/// What to call a choice on this computer. Empty for "nothing chosen".
pub fn choice_label(choice: &GpuChoice, gpus: &[Gpu]) -> String {
    match (resolve(choice, gpus), choice) {
        (_, GpuChoice::Both) => all_label(gpus).into(),
        (Ok(None), _) => String::new(),
        (Ok(Some(g)), _) => format!("Only {}", label(g, gpus)),
        (Err(_), GpuChoice::Integrated) => "Power-saving graphics card (not present)".into(),
        (Err(_), GpuChoice::Dedicated) => "Faster graphics card (not present)".into(),
        (Err(_), _) => "Graphics card that is no longer present".into(),
    }
}

fn gpu_name(root: &Path, sys: &Path, pci: &str, vendor: u16, device: u16) -> String {
    // AMD uses one PCI ID for several products and tells them apart by revision.
    if vendor == 0x1002
        && let Some(revision) = read_hex(&sys.join("revision"))
        && let Ok(text) = fs::read_to_string(root.join("usr/share/libdrm/amdgpu.ids"))
        && let Some(name) = lookup_amdgpu_ids(&text, device, revision)
    {
        return name;
    }
    let info = root.join("proc/driver/nvidia/gpus").join(pci).join("information");
    if let Some(model) = fs::read_to_string(info).ok().and_then(|t| {
        t.lines().find_map(|l| l.strip_prefix("Model:").map(|m| m.trim().to_owned()))
    }) {
        return model;
    }
    for ids in ["usr/share/hwdata/pci.ids", "usr/share/misc/pci.ids"] {
        if let Ok(bytes) = fs::read(root.join(ids))
            && let Some(name) = lookup_pci_ids(&String::from_utf8_lossy(&bytes), vendor, device)
        {
            return name;
        }
    }
    format!("Graphics card {vendor:04x}:{device:04x}")
}

fn lookup_amdgpu_ids(text: &str, device: u16, revision: u16) -> Option<String> {
    let hex = |s: &str| u16::from_str_radix(s.trim(), 16).ok();
    text.lines().filter(|l| !l.starts_with('#')).find_map(|l| {
        let mut parts = l.splitn(3, ',');
        let found = hex(parts.next()?)? == device && hex(parts.next()?)? == revision;
        let name = parts.next()?.trim().trim_end_matches(" Graphics");
        found.then(|| if name.starts_with("AMD") { name.to_owned() } else { format!("AMD {name}") })
    })
}

fn lookup_pci_ids(text: &str, vendor: u16, device: u16) -> Option<String> {
    let vendor_prefix = format!("{vendor:04x}  ");
    let device_prefix = format!("\t{device:04x}  ");
    let mut lines = text.lines().skip_while(|l| !l.starts_with(&vendor_prefix));
    let vendor_name = match vendor {
        0x8086 => "Intel",
        0x1002 => "AMD",
        0x10de => "NVIDIA",
        _ => lines.next()?.split_once("  ")?.1,
    };
    let device_name = lines
        .skip_while(|l| l.starts_with(&vendor_prefix))
        .take_while(|l| l.starts_with(['\t', '#']))
        .find_map(|l| l.strip_prefix(&device_prefix))?;
    // "CometLake-S GT1 [UHD Graphics 610]" reads better as just the product name.
    let product = device_name
        .split_once('[')
        .and_then(|(_, r)| r.split_once(']'))
        .map_or(device_name, |(inner, _)| inner);
    Some(format!("{vendor_name} {product}"))
}

/// Picks the one card a choice refers to. `Ok(None)` means every card.
pub fn resolve<'a>(choice: &GpuChoice, gpus: &'a [Gpu]) -> Result<Option<&'a Gpu>, String> {
    let by_kind = |kind, label: &str| {
        gpus.iter()
            .find(|g| g.kind == kind)
            .map(Some)
            .ok_or_else(|| format!("this computer has no {label} graphics card"))
    };
    match choice {
        GpuChoice::Default | GpuChoice::Both => Ok(None),
        GpuChoice::Integrated => by_kind(GpuKind::Integrated, "integrated"),
        GpuChoice::Dedicated => by_kind(GpuKind::Dedicated, "dedicated"),
        GpuChoice::Specific(pci) => gpus
            .iter()
            .find(|g| &g.pci == pci)
            .map(Some)
            .ok_or_else(|| format!("the selected graphics card ({pci}) is not present")),
    }
}

/// Why a particular card cannot be selected, if so.
pub fn selection_problem(gpu: &Gpu, gpus: &[Gpu]) -> Option<String> {
    let nvidia = gpus.iter().filter(|g| g.is_nvidia_proprietary()).count();
    (gpu.is_nvidia_proprietary() && nvidia > 1).then(|| {
        "With several NVIDIA cards, the driver offers no reliable way to choose between them".into()
    })
}

const MANAGED: [&str; 11] = [
    "__NV_PRIME_RENDER_OFFLOAD",
    "__NV_PRIME_RENDER_OFFLOAD_PROVIDER",
    "__VK_LAYER_NV_optimus",
    "__GLX_VENDOR_LIBRARY_NAME",
    "__EGL_VENDOR_LIBRARY_FILENAMES",
    "VK_LOADER_DRIVERS_SELECT",
    "VK_LOADER_DRIVERS_DISABLE",
    "DRI_PRIME",
    "MESA_VK_DEVICE_SELECT",
    "MESA_VK_DEVICE_SELECT_FORCE_DEFAULT_DEVICE",
    "CUDA_VISIBLE_DEVICES",
];

/// The environment for having every card: free of any earlier choice, which an
/// application started by another one would inherit.
pub fn every_card() -> Vec<EnvChange> {
    MANAGED.iter().map(|k| EnvChange::Unset((*k).into())).collect()
}

/// The environment in which the graphics libraries offer only `target`.
///
/// `egl_dir` is the directory with GLVND vendor files as seen by the
/// application, or `None` when it cannot be known (inside Flatpak runtimes).
pub fn environment(target: &Gpu, gpus: &[Gpu], egl_dir: Option<&Path>) -> Vec<EnvChange> {
    let mut set: Vec<(&str, String)> = Vec::new();
    let egl_vendor = |needle: &str| {
        let mut files: Vec<_> = fs::read_dir(egl_dir?)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().contains(needle)))
            .collect();
        files.sort();
        files.first().map(|p| p.to_string_lossy().into_owned())
    };
    if target.is_nvidia_proprietary() {
        set.push(("__NV_PRIME_RENDER_OFFLOAD", "1".into()));
        set.push(("__GLX_VENDOR_LIBRARY_NAME", "nvidia".into()));
        set.push(("__VK_LAYER_NV_optimus", "NVIDIA_only".into()));
        set.push(("VK_LOADER_DRIVERS_SELECT", "*nvidia*".into()));
        if let Some(file) = egl_vendor("nvidia") {
            set.push(("__EGL_VENDOR_LIBRARY_FILENAMES", file));
        }
    } else {
        if gpus.iter().any(Gpu::is_nvidia_proprietary) {
            set.push(("__GLX_VENDOR_LIBRARY_NAME", "mesa".into()));
            set.push(("VK_LOADER_DRIVERS_DISABLE", "*nvidia*".into()));
            set.push(("CUDA_VISIBLE_DEVICES", "-1".into()));
            if let Some(file) = egl_vendor("mesa") {
                set.push(("__EGL_VENDOR_LIBRARY_FILENAMES", file));
            }
        }
        if gpus.iter().filter(|g| !g.is_nvidia_proprietary()).count() > 1 {
            // OpenGL and Vulkan both read this one.
            set.push(("DRI_PRIME", format!("pci-{}", target.pci.replace([':', '.'], "_"))));
            // Vulkan programs may list all cards and pick one themselves, so
            // the others are left out of the list.
            let twins = gpus.iter().filter(|g| (g.vendor, g.device) == (target.vendor, target.device)).count() > 1;
            set.push(if twins {
                ("MESA_VK_DEVICE_SELECT_FORCE_DEFAULT_DEVICE", "1".into())
            } else {
                ("MESA_VK_DEVICE_SELECT", format!("{:04x}:{:04x}!", target.vendor, target.device))
            });
        }
    }
    // Anything inherited from the parent process would contradict the choice.
    let unset = MANAGED
        .iter()
        .filter(|k| !set.iter().any(|(s, _)| s == *k))
        .map(|k| EnvChange::Unset(k.to_string()));
    let mut out: Vec<EnvChange> = unset.collect();
    out.extend(set.into_iter().map(|(k, v)| EnvChange::Set(k.into(), v)));
    out
}

pub fn host_egl_dir() -> Option<&'static Path> {
    let dir = Path::new("/usr/share/glvnd/egl_vendor.d");
    dir.is_dir().then_some(dir)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn gpu(pci: &str, vendor: u16, kind: GpuKind, driver: &str) -> Gpu {
        Gpu {
            pci: pci.into(),
            vendor,
            device: 1,
            name: "Test".into(),
            kind,
            driver: driver.into(),
            render_node: Some("/dev/dri/renderD128".into()),
            card_node: Some("/dev/dri/card0".into()),
        }
    }

    fn value(env: &[EnvChange], key: &str) -> Option<String> {
        env.iter().find_map(|e| match e {
            EnvChange::Set(k, v) if k == key => Some(v.clone()),
            _ => None,
        })
    }

    fn card(root: &Path, n: u32, pci: &str, vendor: &str, driver: &str, metrics: Option<u8>) {
        let dev = root.join("sys/devices/pci0").join(pci);
        fs::create_dir_all(dev.join(format!("drm/card{n}"))).unwrap();
        fs::create_dir_all(dev.join(format!("drm/renderD{}", 128 + n))).unwrap();
        fs::write(dev.join("vendor"), format!("{vendor}\n")).unwrap();
        fs::write(dev.join("device"), "0x1234\n").unwrap();
        if let Some(rev) = metrics {
            fs::write(dev.join("gpu_metrics"), [0x80, 0, rev, 1]).unwrap();
        }
        let drv = root.join("sys/drivers").join(driver);
        fs::create_dir_all(&drv).unwrap();
        std::os::unix::fs::symlink(&drv, dev.join("driver")).unwrap();
        let class = root.join("sys/class/drm").join(format!("card{n}"));
        fs::create_dir_all(&class).unwrap();
        std::os::unix::fs::symlink(&dev, class.join("device")).unwrap();
        fs::create_dir_all(root.join(format!("sys/class/drm/card{n}-HDMI-A-1"))).unwrap();
    }

    #[test]
    fn detects_and_classifies() {
        let dir = tempfile::tempdir().unwrap();
        card(dir.path(), 0, "0000:01:00.0", "0x10de", "nvidia", None);
        card(dir.path(), 1, "0000:00:02.0", "0x8086", "i915", None);
        card(dir.path(), 2, "0000:05:00.0", "0x1002", "amdgpu", Some(2));
        card(dir.path(), 3, "0000:06:00.0", "0x1002", "amdgpu", Some(1));
        card(dir.path(), 4, "0000:07:00.0", "0x8086", "xe", None);
        let kinds: Vec<_> = detect_in(dir.path()).into_iter().map(|g| (g.pci, g.kind)).collect();
        use GpuKind::*;
        assert_eq!(
            kinds,
            [
                ("0000:00:02.0".to_string(), Integrated),
                ("0000:01:00.0".to_string(), Dedicated),
                ("0000:05:00.0".to_string(), Integrated),
                ("0000:06:00.0".to_string(), Dedicated),
                ("0000:07:00.0".to_string(), Dedicated),
            ]
        );
    }

    #[test]
    fn nvidia_and_intel() {
        let gpus = [
            gpu("0000:00:02.0", 0x8086, GpuKind::Integrated, "i915"),
            gpu("0000:01:00.0", 0x10de, GpuKind::Dedicated, "nvidia"),
        ];
        let env = environment(&gpus[1], &gpus, None);
        assert_eq!(value(&env, "__GLX_VENDOR_LIBRARY_NAME").unwrap(), "nvidia");
        let env = environment(&gpus[0], &gpus, None);
        assert_eq!(value(&env, "__GLX_VENDOR_LIBRARY_NAME").unwrap(), "mesa");
        assert_eq!(value(&env, "DRI_PRIME"), None);
        assert!(env.contains(&EnvChange::Unset("__NV_PRIME_RENDER_OFFLOAD".into())));
    }

    #[test]
    fn two_mesa_cards_use_dri_prime() {
        let mut gpus = [
            gpu("0000:05:00.0", 0x1002, GpuKind::Integrated, "amdgpu"),
            gpu("0000:06:00.0", 0x1002, GpuKind::Dedicated, "amdgpu"),
        ];
        gpus[1].device = 0x7480;
        let env = environment(&gpus[1], &gpus, None);
        assert_eq!(value(&env, "DRI_PRIME").unwrap(), "pci-0000_06_00_0");
        assert_eq!(value(&env, "MESA_VK_DEVICE_SELECT").unwrap(), "1002:7480!");
        assert_eq!(value(&env, "__GLX_VENDOR_LIBRARY_NAME"), None);
        // Identical cards can only be told apart by slot.
        gpus[1].device = gpus[0].device;
        let env = environment(&gpus[1], &gpus, None);
        assert_eq!(value(&env, "MESA_VK_DEVICE_SELECT"), None);
        assert_eq!(value(&env, "MESA_VK_DEVICE_SELECT_FORCE_DEFAULT_DEVICE").unwrap(), "1");
        assert_eq!(label(&gpus[1], &gpus), "Test (slot 06:00.0)");
    }

    #[test]
    fn amd_processor_graphics_with_an_nvidia_card() {
        let gpus = [
            gpu("0000:01:00.0", 0x10de, GpuKind::Dedicated, "nvidia"),
            gpu("0000:05:00.0", 0x1002, GpuKind::Integrated, "amdgpu"),
        ];
        let env = environment(&gpus[1], &gpus, None);
        assert_eq!(value(&env, "__GLX_VENDOR_LIBRARY_NAME").unwrap(), "mesa");
        assert_eq!(value(&env, "VK_LOADER_DRIVERS_DISABLE").unwrap(), "*nvidia*");
        assert_eq!(value(&env, "CUDA_VISIBLE_DEVICES").unwrap(), "-1");
        let env = environment(&gpus[0], &gpus, None);
        assert_eq!(value(&env, "VK_LOADER_DRIVERS_SELECT").unwrap(), "*nvidia*");
    }

    #[test]
    fn a_sleeping_amd_card_is_dedicated_and_named_by_revision() {
        let dir = tempfile::tempdir().unwrap();
        card(dir.path(), 0, "0000:03:00.0", "0x1002", "amdgpu", None);
        let dev = dir.path().join("sys/devices/pci0/0000:03:00.0");
        fs::create_dir_all(dev.join("power")).unwrap();
        fs::write(dev.join("power/runtime_status"), "suspended\n").unwrap();
        fs::write(dev.join("mem_info_vram_total"), "536870912\n").unwrap();
        fs::write(dev.join("revision"), "0xc1\n").unwrap();
        fs::create_dir_all(dir.path().join("usr/share/libdrm")).unwrap();
        fs::write(
            dir.path().join("usr/share/libdrm/amdgpu.ids"),
            "# ids\n1.0.0\n1234,\tC0,\tAMD Radeon X\n1234,\tC1,\tAMD Radeon 780M Graphics\n",
        )
        .unwrap();
        let g = &detect_in(dir.path())[0];
        assert_eq!((g.kind, g.name.as_str()), (GpuKind::Dedicated, "AMD Radeon 780M"));
    }

    #[test]
    fn choices_are_called_by_card_name() {
        let mut gpus = vec![
            gpu("0000:00:02.0", 0x8086, GpuKind::Integrated, "i915"),
            gpu("0000:01:00.0", 0x10de, GpuKind::Dedicated, "nvidia"),
        ];
        gpus[1].name = "NVIDIA X".into();
        assert_eq!(choice_label(&GpuChoice::Dedicated, &gpus), "Only NVIDIA X");
        assert_eq!(choice_label(&GpuChoice::Specific("0000:01:00.0".into()), &gpus), "Only NVIDIA X");
        assert_eq!(choice_label(&GpuChoice::Both, &gpus), "Both graphics cards");
        assert_eq!(choice_label(&GpuChoice::Default, &gpus), "");
        assert_eq!(choices(&gpus).len(), 2);
        gpus[1].render_node = None; // Cannot draw anything.
        assert_eq!(choices(&gpus).len(), 1);
    }

    #[test]
    fn missing_card_is_an_error_not_a_fallback() {
        let gpus = [gpu("0000:00:02.0", 0x8086, GpuKind::Integrated, "i915")];
        assert!(resolve(&GpuChoice::Dedicated, &gpus).is_err());
        assert!(resolve(&GpuChoice::Specific("0000:09:00.0".into()), &gpus).is_err());
        assert_eq!(resolve(&GpuChoice::Default, &gpus), Ok(None));
        assert_eq!(resolve(&GpuChoice::Both, &gpus), Ok(None));
    }

    #[test]
    fn pci_ids_lookup() {
        let text = "1002  AMD\n\t0001  Foo\n8086  Intel Corporation\n\t9ba4  CometLake-S GT1 [UHD Graphics 610]\n\t9ba5  Bar\n";
        assert_eq!(lookup_pci_ids(text, 0x8086, 0x9ba4).unwrap(), "Intel UHD Graphics 610");
        assert_eq!(lookup_pci_ids(text, 0x1002, 0x9ba4), None);
    }
}
