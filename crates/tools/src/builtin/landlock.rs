//! Landlock fallback rung of the sandbox ladder: when bubblewrap is absent
//! a Landlock ruleset between fork and exec (`pre_exec`) that allow-lists
//! the read and write roots — everything not granted is denied, and any
//! failure aborts the exec (fail-closed, mirroring the launcher's exit-125
//! contract). The system root is granted read+execute (traversal +
//! interpreters), the workspace/scratch/write roots add write rights; the
//! `REFER`/`TRUNCATE`/`IOCTL_DEV` bits are included only when the running
//! ABI supports them. Landlock cannot restrict network — the `allow_network`
//! flag is a no-op on this rung.
//!
//! The access-mask constants and builders are cfg-agnostic so they are
//! unit-testable on any host; only the syscall paths are Linux-gated.

/// Landlock filesystem access-right bits (kernel UAPI, stable across ABIs).
/// On non-Linux hosts they are consumed only by the mask-builder tests.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const ACCESS_FS_EXECUTE: u64 = 1 << 0;
const ACCESS_FS_WRITE_FILE: u64 = 1 << 1;
const ACCESS_FS_READ_FILE: u64 = 1 << 2;
const ACCESS_FS_READ_DIR: u64 = 1 << 3;
const ACCESS_FS_REMOVE_DIR: u64 = 1 << 4;
const ACCESS_FS_REMOVE_FILE: u64 = 1 << 5;
const ACCESS_FS_MAKE_CHAR: u64 = 1 << 6;
const ACCESS_FS_MAKE_DIR: u64 = 1 << 7;
const ACCESS_FS_MAKE_REG: u64 = 1 << 8;
const ACCESS_FS_MAKE_SOCK: u64 = 1 << 9;
const ACCESS_FS_MAKE_FIFO: u64 = 1 << 10;
const ACCESS_FS_MAKE_BLOCK: u64 = 1 << 11;
const ACCESS_FS_MAKE_SYM: u64 = 1 << 12;
/// ABI >= 2.
const ACCESS_FS_REFER: u64 = 1 << 13;
const ACCESS_FS_TRUNCATE: u64 = 1 << 14;
/// ABI >= 5.
const ACCESS_FS_IOCTL_DEV: u64 = 1 << 15;

/// Rights that only apply when the rule's parent fd is a directory.
/// `landlock_add_rule` rejects a file rule carrying any of these with EINVAL
/// (a command path in `extra_read_paths` is a file, e.g. `/bin/sh`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn landlock_directory_only_access() -> u64 {
    ACCESS_FS_READ_DIR
        | ACCESS_FS_REMOVE_DIR
        | ACCESS_FS_REMOVE_FILE
        | ACCESS_FS_MAKE_CHAR
        | ACCESS_FS_MAKE_DIR
        | ACCESS_FS_MAKE_REG
        | ACCESS_FS_MAKE_SOCK
        | ACCESS_FS_MAKE_FIFO
        | ACCESS_FS_MAKE_BLOCK
        | ACCESS_FS_MAKE_SYM
        | ACCESS_FS_REFER
}

/// `landlock_create_ruleset` flag: return the kernel's ABI version instead of
/// creating a ruleset (0 on kernels without Landlock). Linux-only — see the
/// cfg_attr note on the access bits.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const LANDLOCK_CREATE_RULESET_VERSION: u32 = 0x1;
/// `landlock_add_rule` rule type: path-beneath.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const LANDLOCK_RULE_PATH_BENEATH: u32 = 0x1;

/// Read access for a root: traverse ancestors, read files/dirs, execute
/// binaries (interpreters under /usr/bin must start).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn landlock_read_access() -> u64 {
    ACCESS_FS_EXECUTE | ACCESS_FS_READ_FILE | ACCESS_FS_READ_DIR
}

/// ABI-aware full write access: everything the running kernel supports.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn landlock_write_access(abi: i64) -> u64 {
    let mut rights = ACCESS_FS_WRITE_FILE
        | ACCESS_FS_REMOVE_DIR
        | ACCESS_FS_REMOVE_FILE
        | ACCESS_FS_MAKE_CHAR
        | ACCESS_FS_MAKE_DIR
        | ACCESS_FS_MAKE_REG
        | ACCESS_FS_MAKE_SOCK
        | ACCESS_FS_MAKE_FIFO
        | ACCESS_FS_MAKE_BLOCK
        | ACCESS_FS_MAKE_SYM;
    if abi >= 2 {
        rights |= ACCESS_FS_REFER | ACCESS_FS_TRUNCATE;
    }
    if abi >= 5 {
        rights |= ACCESS_FS_IOCTL_DEV;
    }
    rights
}

/// The allowed_access mask for one path rule, dropping directory-only rights
/// for a file parent. `writable` selects the read+write union; read-only rules
/// keep the read mask.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn landlock_rule_access(abi: i64, is_directory: bool, writable: bool) -> u64 {
    let mut allowed = landlock_read_access();
    if writable {
        allowed |= landlock_write_access(abi);
    }
    if !is_directory {
        allowed &= !landlock_directory_only_access();
    }
    allowed
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct LandlockRulesetAttr {
    handled_access_fs: u64,
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct LandlockPathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
}

/// Query the running kernel's Landlock ABI version (>= 1 = supported;
/// negative = ENOSYS/EOPNOTSUPP on kernels without Landlock).
#[cfg(target_os = "linux")]
fn landlock_abi() -> i64 {
    // SAFETY: a null attr pointer with a zero size and the version flag is
    // the documented kernel interface for the ABI query.
    unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<LandlockRulesetAttr>(),
            0usize,
            LANDLOCK_CREATE_RULESET_VERSION as u64,
        )
    }
}

/// Fail-closed probe: the version query must succeed (kernel >= 5.13 with
/// Landlock enabled). Cheap — one syscall, no state.
#[cfg(target_os = "linux")]
pub(crate) fn landlock_available() -> bool {
    landlock_abi() >= 1
}

/// Non-Linux stub: the runtime-gated Linux ladder in `build_guarded_command`
/// still probes availability everywhere, so the probe must exist on every
/// platform; it reports unavailable and the ladder's fail-closed error path
/// takes over.
#[cfg(not(target_os = "linux"))]
pub(crate) fn landlock_available() -> bool {
    false
}

/// Install the ruleset on the current process. Called in the sandboxed child
/// between fork and exec — only async-signal-safe work happens after the
/// fork (the CStrings are pre-collected by the caller; the syscalls and
/// `prctl` are signal-safe). Any failure returns an error, which aborts the
/// exec: fail-closed by construction.
#[cfg(target_os = "linux")]
pub(crate) fn landlock_confine(
    read_roots: &[std::ffi::CString],
    write_roots: &[std::ffi::CString],
) -> std::io::Result<()> {
    let abi = landlock_abi();
    if abi < 1 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "landlock: kernel ABI unsupported",
        ));
    }
    // restrict_self requires no_new_privs (or CAP_SYS_ADMIN).
    // SAFETY: prctl with a constant option and an int arg.
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        return Err(std::io::Error::last_os_error());
    }

    let read_access = landlock_read_access();
    let write_access = landlock_write_access(abi);
    let attr = LandlockRulesetAttr {
        handled_access_fs: read_access | write_access,
    };
    // SAFETY: attr is a valid ruleset-attr struct; size matches the kernel's.
    let ruleset_fd = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &attr as *const LandlockRulesetAttr,
            std::mem::size_of::<LandlockRulesetAttr>(),
            0u32 as u64,
        )
    };
    if ruleset_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let ruleset_fd = ruleset_fd as i32;

    let mut result: std::io::Result<()> = Ok(());
    for root in read_roots.iter().chain(write_roots.iter()) {
        // SAFETY: root is a NUL-terminated path; O_PATH avoids opening the
        // target itself (works for files and dirs alike).
        let fd = unsafe { libc::open(root.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
        if fd < 0 {
            result = Err(std::io::Error::last_os_error());
            break;
        }
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: fd is open; fstat is async-signal-safe and fills stat.
        let fstat = unsafe { libc::fstat(fd, stat.as_mut_ptr()) };
        if fstat != 0 {
            result = Err(std::io::Error::last_os_error());
            // SAFETY: fd is a valid descriptor from the open above.
            unsafe { libc::close(fd) };
            break;
        }
        // SAFETY: fstat succeeded and initialized the struct.
        let is_directory = unsafe { stat.assume_init() }.st_mode & libc::S_IFMT == libc::S_IFDIR;
        let writable = write_roots.iter().any(|w| w == root);
        let allowed = landlock_rule_access(abi, is_directory, writable);
        let path_beneath = LandlockPathBeneathAttr {
            allowed_access: allowed,
            parent_fd: fd,
        };
        // SAFETY: path_beneath is a valid path-beneath attr; the fd is open.
        let add = unsafe {
            libc::syscall(
                libc::SYS_landlock_add_rule,
                ruleset_fd,
                LANDLOCK_RULE_PATH_BENEATH as u64,
                &path_beneath as *const LandlockPathBeneathAttr,
                0u32 as u64,
            )
        };
        // SAFETY: fd is a valid descriptor from the open above.
        unsafe { libc::close(fd) };
        if add != 0 {
            result = Err(std::io::Error::last_os_error());
            break;
        }
    }

    if result.is_ok() {
        // SAFETY: ruleset_fd is a valid ruleset descriptor.
        let restrict =
            unsafe { libc::syscall(libc::SYS_landlock_restrict_self, ruleset_fd, 0u32 as u64) };
        if restrict != 0 {
            result = Err(std::io::Error::last_os_error());
        }
    }
    // SAFETY: ruleset_fd is a valid descriptor.
    unsafe { libc::close(ruleset_fd) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_access_covers_traversal_and_execution() {
        let access = landlock_read_access();
        assert_eq!(access & ACCESS_FS_EXECUTE, ACCESS_FS_EXECUTE);
        assert_eq!(access & ACCESS_FS_READ_FILE, ACCESS_FS_READ_FILE);
        assert_eq!(access & ACCESS_FS_READ_DIR, ACCESS_FS_READ_DIR);
        assert_eq!(
            access & ACCESS_FS_WRITE_FILE,
            0,
            "reads never include writes"
        );
    }

    #[test]
    fn write_access_is_abi_aware() {
        let abi1 = landlock_write_access(1);
        assert_eq!(abi1 & ACCESS_FS_REFER, 0, "REFER needs ABI 2");
        assert_eq!(abi1 & ACCESS_FS_IOCTL_DEV, 0, "IOCTL_DEV needs ABI 5");
        assert!(abi1 & ACCESS_FS_MAKE_REG != 0);

        let abi2 = landlock_write_access(2);
        assert!(abi2 & ACCESS_FS_REFER != 0);
        assert!(abi2 & ACCESS_FS_TRUNCATE != 0);
        assert_eq!(abi2 & ACCESS_FS_IOCTL_DEV, 0);

        let abi3 = landlock_write_access(3);
        assert!(abi3 & ACCESS_FS_TRUNCATE != 0);
        assert_eq!(abi3 & ACCESS_FS_IOCTL_DEV, 0, "IOCTL_DEV needs ABI 5");

        let abi4 = landlock_write_access(4);
        assert_eq!(abi4 & ACCESS_FS_IOCTL_DEV, 0, "IOCTL_DEV needs ABI 5");

        let abi5 = landlock_write_access(5);
        assert!(abi5 & ACCESS_FS_IOCTL_DEV != 0);
    }

    #[test]
    fn write_access_is_a_superset_of_read_access() {
        let abi = landlock_write_access(2) | landlock_read_access();
        assert_eq!(abi & landlock_read_access(), landlock_read_access());
    }

    #[test]
    fn file_rules_drop_directory_only_rights() {
        let file_access = landlock_rule_access(5, false, true);
        assert_eq!(file_access & landlock_directory_only_access(), 0);
        assert!(file_access & ACCESS_FS_EXECUTE != 0);
        assert!(file_access & ACCESS_FS_READ_FILE != 0);
        assert!(file_access & ACCESS_FS_WRITE_FILE != 0);
        assert!(file_access & ACCESS_FS_TRUNCATE != 0);
        assert!(file_access & ACCESS_FS_IOCTL_DEV != 0);

        let read_only_file = landlock_rule_access(5, false, false);
        assert_eq!(read_only_file & ACCESS_FS_WRITE_FILE, 0);
        assert_eq!(read_only_file & ACCESS_FS_EXECUTE, ACCESS_FS_EXECUTE);

        let directory_access = landlock_rule_access(5, true, true);
        assert_eq!(
            directory_access & landlock_directory_only_access(),
            landlock_directory_only_access()
        );
    }
}
