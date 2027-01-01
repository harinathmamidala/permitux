//! Ubuntu and relatives let only programs with an AppArmor profile create
//! sandboxes. PermiTux's package brings a profile for that, which is used for
//! bubblewrap alone: neither apps without restrictions nor those inside the
//! sandbox get more rights from it than the system gives them otherwise.
//!
//! Newer versions (Ubuntu 26.04) have a profile for bubblewrap of their own, and
//! switching profiles can only take rights away there. Theirs is used then.

use std::ffi::{CStr, OsString};
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

/// See `packaging/debian/apparmor-profile`.
const ENTER: &[u8] = b"exec permitux-sandbox";
const NEXT: &CStr = c"/proc/thread-self/attr/apparmor/exec";
/// "1" where a switch by an ordinary program can only take rights away.
const SWITCH_RESTRICTED: &CStr = c"/proc/sys/kernel/apparmor_restrict_unprivileged_unconfined";

/// Runs inside the sandbox, before the app, if the profile is in use.
const LEAVE: &str = r#"read -r l 2>/dev/null < /proc/self/attr/apparmor/current
case $l in permitux-sandbox*) echo 'exec unconfined' > /proc/self/attr/apparmor/exec ||
echo 'permitux-launch: the app keeps the right to create sandboxes of its own' >&2;; esac
exec "$@""#;

/// Makes the next program this thread becomes use the profile. Without AppArmor
/// or the profile nothing happens, and whether the sandbox works shows by itself.
pub fn enter_on_exec() {
    // SAFETY: plain system calls on a constant path and a live buffer.
    unsafe {
        let fd = libc::open(SWITCH_RESTRICTED.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
        if fd >= 0 {
            let mut value = 0u8;
            let n = libc::read(fd, (&raw mut value).cast(), 1);
            libc::close(fd);
            if n != 1 || value != b'0' {
                return;
            }
        }
        let fd = libc::open(NEXT.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        if fd >= 0 {
            libc::write(fd, ENTER.as_ptr().cast(), ENTER.len());
            libc::close(fd);
        }
    }
}

/// A command for bubblewrap.
pub fn bwrap(program: &Path) -> Command {
    let mut c = Command::new(program);
    // SAFETY: `enter_on_exec` only makes async-signal-safe system calls.
    unsafe {
        c.pre_exec(|| {
            enter_on_exec();
            io::Result::Ok(())
        });
    }
    c
}

/// What to put before the app's own command inside the sandbox.
pub fn leave() -> Vec<OsString> {
    // The file exists, but cannot be read, where AppArmor is switched off.
    if std::fs::read("/proc/self/attr/apparmor/current").is_err() {
        return Vec::new();
    }
    ["/bin/sh", "-c", LEAVE, "sh"].map(Into::into).into()
}
