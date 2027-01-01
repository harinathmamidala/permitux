//! AppImages mount themselves with a set-user-ID helper, which cannot work in a
//! sandbox. For restricted launches PermiTux unpacks the image once into its own
//! data directory and runs the unpacked copy. The AppImage file is never changed.

use crate::caps::Capabilities;
use crate::paths::{Paths, create_private_dir, is_executable};
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Stable 64-bit hash for naming things. Not for security decisions.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3))
}

/// Type-2 AppImages carry the magic bytes `AI\x02` in the ELF header padding.
pub fn is_appimage(path: &Path) -> bool {
    let mut head = [0u8; 11];
    fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok()
        && head.starts_with(b"\x7fELF")
        && &head[8..11] == b"AI\x02"
}

/// Executable AppImages in the places people usually keep them.
pub fn find_loose(paths: &Paths) -> Vec<PathBuf> {
    let home = ["Applications", "AppImages", "Downloads", "Desktop", ".local/bin", "bin"]
        .map(|d| paths.home.join(d));
    let mut found: Vec<PathBuf> = home
        .into_iter()
        .chain([PathBuf::from("/opt")])
        .flat_map(|d| fs::read_dir(d).into_iter().flatten().flatten())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("appimage")))
        .filter(|p| is_executable(p) && is_appimage(p))
        .filter_map(|p| fs::canonicalize(p).ok())
        .collect();
    found.sort();
    found.dedup();
    found
}

/// The directory holding the unpacked form of exactly this version of the file.
pub fn unpacked_dir(paths: &Paths, image: &Path) -> std::io::Result<PathBuf> {
    let m = fs::metadata(image)?;
    let identity = format!("{}\0{}\0{}\0{}", m.dev(), m.ino(), m.size(), m.mtime());
    let path = fnv1a(image.as_os_str().as_encoded_bytes());
    let version = fnv1a(identity.as_bytes());
    Ok(paths.data.join("appimages").join(format!("{path:016x}-{version:016x}")))
}

/// Deletes unpacked copies of earlier versions of the same file, except those
/// that a running program was started from.
fn remove_older(current: &Path) {
    let (Some(parent), Some(name)) = (current.parent(), current.file_name().and_then(|n| n.to_str())) else {
        return;
    };
    let Some((image, _)) = name.split_once('-') else { return };
    let prefix = format!("{image}-");
    let running: Vec<PathBuf> = fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| fs::read_link(e.path().join("exe")).ok())
        .collect();
    for e in fs::read_dir(parent).into_iter().flatten().flatten() {
        let old = e.path();
        let same_image = e.file_name().to_str().is_some_and(|n| n.starts_with(&prefix));
        if same_image && old != current && !running.iter().any(|r| r.starts_with(&old)) {
            let _ = fs::remove_dir_all(&old);
        }
    }
}

/// Unpacks the image if needed. The image's own extraction code runs, so it runs
/// in a sandbox with no network, no home directory and one writable folder.
pub fn ensure_unpacked(paths: &Paths, caps: &Capabilities, image: &Path) -> Result<PathBuf, String> {
    let err = |e: std::io::Error| format!("could not unpack the AppImage: {e}");
    let target = unpacked_dir(paths, image).map_err(err)?;
    let root = target.join("squashfs-root");
    if is_executable(&root.join("AppRun")) {
        return Ok(root);
    }
    let bwrap = caps.bwrap.as_ref().map_err(Clone::clone)?;
    let parent = paths.data.join("appimages");
    create_private_dir(&parent).map_err(err)?;
    let work = tempfile::Builder::new().prefix(".unpack-").tempdir_in(&parent).map_err(err)?;
    let out = crate::apparmor::bwrap(bwrap)
        .args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/run", "--tmpfs", "/tmp"])
        .arg("--tmpfs").arg(&paths.home)
        .arg("--ro-bind").arg(image).arg("/tmp/image")
        .arg("--bind").arg(work.path()).arg("/tmp/out")
        .args(["--unshare-all", "--die-with-parent", "--clearenv", "--chdir", "/tmp/out"])
        .args(["--", "/tmp/image", "--appimage-extract"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .map_err(err)?;
    if !out.status.success() || !is_executable(&work.path().join("squashfs-root/AppRun")) {
        return Err(format!(
            "could not unpack the AppImage: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    // Another launch may have finished first; both copies are identical.
    if let Err(e) = fs::rename(work.path(), &target)
        && !root.is_dir()
    {
        return Err(err(e));
    }
    remove_older(&target);
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_older_copies_of_the_same_image_are_removed() {
        let d = tempfile::tempdir().unwrap();
        for n in ["aa-1", "aa-2", "bb-1"] {
            fs::create_dir(d.path().join(n)).unwrap();
        }
        remove_older(&d.path().join("aa-2"));
        assert!(!d.path().join("aa-1").exists());
        assert!(d.path().join("aa-2").exists() && d.path().join("bb-1").exists());
    }

    #[test]
    fn appimage_magic() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("x");
        fs::write(&f, b"\x7fELF\x02\x01\x01\x00AI\x02rest").unwrap();
        assert!(is_appimage(&f));
        fs::write(&f, b"\x7fELF\x02\x01\x01\x00\x00\x00\x00rest").unwrap();
        assert!(!is_appimage(&f));
        fs::write(&f, b"AI").unwrap();
        assert!(!is_appimage(&f));
    }
}
