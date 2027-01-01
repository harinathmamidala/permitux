//! Kernel restrictions PermiTux applies to itself right before becoming the
//! application: Landlock (signals, abstract sockets) and seccomp (system calls). Both are inherited by everything the application starts and cannot be
//! removed. Both work without privileges.
//!
//! All `unsafe` code in the core library
//! is in this file.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

const LANDLOCK_CREATE_RULESET_VERSION: u32 = 1;
const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1 << 0;
const SCOPE_SIGNAL: u64 = 1 << 1;

/// First Landlock version that can separate programs from each other.
pub const ABI_SCOPE: i32 = 6;

#[repr(C)]
#[derive(Default)]
struct RulesetAttr {
    access_fs: u64,
    access_net: u64,
    scoped: u64,
}

/// Isolation rules for one launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LandlockRules {
    /// Refuse signals to programs outside the sandbox.
    pub scope_signals: bool,
    /// Refuse connections to abstract sockets outside the sandbox.
    pub scope_sockets: bool,
}

/// The Landlock version of the running kernel, or 0 if unavailable.
pub fn landlock_abi() -> i32 {
    // SAFETY: with this flag the kernel takes a null pointer and a zero size.
    let v = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<RulesetAttr>(),
            0usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    v.max(0) as i32
}

fn check(ret: libc::c_long) -> io::Result<libc::c_long> {
    if ret < 0 { Err(io::Error::last_os_error()) } else { Ok(ret) }
}

pub fn set_no_new_privs() -> io::Result<()> {
    // SAFETY: no pointers are involved.
    check(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } as libc::c_long).map(drop)
}

/// Applies the rules to the calling thread for good. Fails rather than applying
/// less than what was asked for.
pub fn apply_landlock(rules: &LandlockRules) -> io::Result<()> {
    if !rules.scope_signals && !rules.scope_sockets {
        return Ok(());
    }
    if landlock_abi() < ABI_SCOPE {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "this kernel cannot isolate abstract sockets"));
    }
    let attr = RulesetAttr {
        scoped: if rules.scope_signals { SCOPE_SIGNAL } else { 0 }
            | if rules.scope_sockets { SCOPE_ABSTRACT_UNIX_SOCKET } else { 0 },
        ..RulesetAttr::default()
    };
    // SAFETY: `attr` is a live structure with the kernel's layout and that size.
    let fd = check(unsafe {
        libc::syscall(libc::SYS_landlock_create_ruleset, &attr as *const RulesetAttr, size_of::<RulesetAttr>(), 0u32)
    })?;
    // SAFETY: the kernel just returned this descriptor and nothing else owns it.
    let ruleset = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    set_no_new_privs()?;
    // SAFETY: a valid descriptor and no flags.
    check(unsafe { libc::syscall(libc::SYS_landlock_restrict_self, ruleset.as_raw_fd(), 0u32) })?;
    Ok(())
}

/// System-call rules for one launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SeccompRules {
    pub block_bluetooth: bool,
}

const AF_BLUETOOTH: u32 = 31;
const TIOCSTI: u32 = 0x5412;
const TIOCLINUX: u32 = 0x541C;
const RET_ALLOW: u32 = 0x7fff_0000;
const RET_ERRNO: u32 = 0x0005_0000;

const LD_ABS: u16 = 0x20;
const JEQ: u16 = 0x15;
const JGE: u16 = 0x35;
const RET: u16 = 0x06;

/// Offsets in `struct seccomp_data` (little-endian low halves of arguments).
const NR: u32 = 0;
const ARCH: u32 = 4;
const fn arg(n: u32) -> u32 {
    16 + 8 * n
}

fn ins(code: u16, jt: u8, jf: u8, k: u32) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}

struct ArchNumbers {
    audit_arch: u32,
    socket: u32,
    ioctl: u32,
    x32: bool,
}

#[cfg(target_arch = "x86_64")]
const ARCHES: &[ArchNumbers] = &[
    ArchNumbers { audit_arch: 0xC000_003E, socket: 41, ioctl: 16, x32: true },
    ArchNumbers { audit_arch: 0x4000_0003, socket: 359, ioctl: 54, x32: false },
];
#[cfg(target_arch = "aarch64")]
const ARCHES: &[ArchNumbers] = &[
    ArchNumbers { audit_arch: 0xC000_00B7, socket: 198, ioctl: 29, x32: false },
    ArchNumbers { audit_arch: 0x4000_0028, socket: 281, ioctl: 54, x32: false },
];
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
const ARCHES: &[ArchNumbers] = &[];

pub fn seccomp_supported() -> bool {
    !ARCHES.is_empty()
}

fn build_filter(rules: SeccompRules) -> Vec<libc::sock_filter> {
    let errno = |e: i32| ins(RET, 0, 0, RET_ERRNO | e as u32);
    let mut prog = vec![ins(LD_ABS, 0, 0, ARCH)];
    for a in ARCHES {
        let mut b = Vec::new();
        // Every check reloads the call number and jumps only within itself.
        let mut check = |body: &[libc::sock_filter], nr: u32| {
            b.push(ins(LD_ABS, 0, 0, NR));
            b.push(ins(JEQ, 0, body.len() as u8, nr));
            b.extend_from_slice(body);
        };
        // io_uring can create sockets without the `socket` call. ENOSYS makes
        // programs use their ordinary fallback.
        check(&[errno(libc::ENOSYS)], 425);
        // Typing into the controlling terminal would run commands outside.
        check(
            &[
                ins(LD_ABS, 0, 0, arg(1)),
                ins(JEQ, 1, 0, TIOCSTI),
                ins(JEQ, 0, 1, TIOCLINUX),
                errno(libc::EPERM),
            ],
            a.ioctl,
        );
        if rules.block_bluetooth {
            check(
                &[
                    ins(LD_ABS, 0, 0, arg(0)),
                    ins(JEQ, 0, 1, AF_BLUETOOTH),
                    errno(libc::EAFNOSUPPORT),
                ],
                a.socket,
            );
        }
        if a.x32 {
            b.push(ins(LD_ABS, 0, 0, NR));
            b.push(ins(JGE, 0, 1, 0x4000_0000));
            b.push(errno(libc::ENOSYS));
        }
        b.push(ins(RET, 0, 0, RET_ALLOW));
        prog.push(ins(JEQ, 0, b.len() as u8, a.audit_arch));
        prog.extend(b);
    }
    // A calling convention this filter does not know is refused.
    prog.push(errno(libc::ENOSYS));
    prog
}

pub fn apply_seccomp(rules: SeccompRules) -> io::Result<()> {
    if !seccomp_supported() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "system-call filtering is not available for this processor type",
        ));
    }
    let mut filter = build_filter(rules);
    let prog = libc::sock_fprog { len: filter.len() as u16, filter: filter.as_mut_ptr() };
    set_no_new_privs()?;
    // SAFETY: `prog` points to `filter`, which lives until after the call; the
    // kernel copies and verifies the program.
    check(unsafe {
        libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, 0u32, &prog as *const libc::sock_fprog)
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the filter on one made-up system call, as the kernel would.
    fn simulate(prog: &[libc::sock_filter], arch: u32, nr: u32, args: [u32; 3]) -> u32 {
        let load = |k: u32| match k {
            NR => nr,
            ARCH => arch,
            k => args[((k - 16) / 8) as usize],
        };
        let (mut pc, mut acc) = (0usize, 0u32);
        loop {
            let i = prog[pc];
            pc += 1;
            match i.code {
                LD_ABS => acc = load(i.k),
                JEQ => pc += if acc == i.k { i.jt } else { i.jf } as usize,
                JGE => pc += if acc >= i.k { i.jt } else { i.jf } as usize,
                RET => return i.k,
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn filter_decisions() {
        let all = build_filter(SeccompRules { block_bluetooth: true });
        let none = build_filter(SeccompRules::default());
        for a in ARCHES {
            let run = |p: &[_], nr, args| simulate(p, a.audit_arch, nr, args);
            assert_ne!(run(&all, a.socket, [AF_BLUETOOTH, 3, 1]), RET_ALLOW);
            assert_eq!(run(&none, a.socket, [AF_BLUETOOTH, 3, 1]), RET_ALLOW);
            assert_eq!(run(&all, a.socket, [1, 1, 99]), RET_ALLOW, "unix sockets are untouched");
            assert_ne!(run(&none, a.ioctl, [0, TIOCSTI, 0]), RET_ALLOW);
            assert_ne!(run(&none, a.ioctl, [0, TIOCLINUX, 0]), RET_ALLOW);
            assert_eq!(run(&none, a.ioctl, [0, 0x5401, 0]), RET_ALLOW);
            assert_ne!(run(&none, 425, [0, 0, 0]), RET_ALLOW, "io_uring");
            assert_eq!(run(&all, 1, [0, 0, 0]), RET_ALLOW);
        }
        assert_ne!(simulate(&all, 0xdead, 1, [0, 0, 0]), RET_ALLOW, "unknown architecture");
    }
}
