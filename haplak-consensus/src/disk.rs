//! How much space is free on a disk: a minimal binding to `statvfs(3)`, so
//! a node can refuse a file it has no room for.  Linux (x86-64 and
//! aarch64) only, like the rest of the workspace's FFI.

use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// `struct statvfs` on 64-bit Linux.
#[repr(C)]
#[derive(Default)]
struct StatVfs {
    f_bsize: u64,
    f_frsize: u64,
    f_blocks: u64,
    f_bfree: u64,
    f_bavail: u64,
    f_files: u64,
    f_ffree: u64,
    f_favail: u64,
    f_fsid: u64,
    f_flag: u64,
    f_namemax: u64,
    spare: [i32; 6],
}

unsafe extern "C" {
    fn statvfs(path: *const std::ffi::c_char, buf: *mut StatVfs) -> i32;
}

/// Bytes available to an unprivileged user on the disk holding `path`.
pub fn free_bytes(path: &Path) -> io::Result<u64> {
    let c = CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)?;
    let mut buf = StatVfs::default();
    // SAFETY: `c` is a valid NUL-terminated path and `buf` a writable statvfs.
    if unsafe { statvfs(c.as_ptr(), &mut buf) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(buf.f_bavail.saturating_mul(buf.f_frsize))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_current_directory_has_some_space() {
        let free = super::free_bytes(std::path::Path::new(".")).unwrap();
        assert!(free > 0);
        assert!(super::free_bytes(std::path::Path::new("/no/such/dir")).is_err());
    }
}
