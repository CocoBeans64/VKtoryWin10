//! The operating-system layer under umem: CPU mappings of chunk memory at title addresses, address
//! reservations, protection, temporary read views of a chunk, a monotonic clock and the strict-mode
//! kill.
//!
//! Linux maps the chunks' dma-buf fds with `mmap`. On Windows the chunks will be pagefile-backed
//! sections imported into Vulkan (docs/win10/PHASE1.md, WP3, measured in PHASE0*.md); until that
//! backend exists [`crate::Memory::new`] refuses to start on Windows and every mapping call here
//! fails with [`unsupported`] (rule 5: loud, never a silent no-op).

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;

#[cfg(unix)]
mod unix {
    use crate::{os_err, Error, Prot, Result};

    fn bits(p: Prot) -> i32 {
        match p {
            Prot::None => libc::PROT_NONE,
            Prot::Read => libc::PROT_READ,
            Prot::ReadWrite => libc::PROT_READ | libc::PROT_WRITE,
        }
    }

    /// Maps `len` bytes of chunk `fd` from `off` at exactly `at`, replacing what is there.
    pub(crate) unsafe fn map_fd(fd: i32, off: u64, len: u64, at: usize, prot: Prot) -> Result<()> {
        let _t = crate::span!("sys mmap");
        let p = unsafe { libc::mmap(at as *mut _, len as usize, bits(prot), libc::MAP_SHARED | libc::MAP_FIXED, fd, off as libc::off_t) };
        if p == libc::MAP_FAILED {
            return Err(os_err());
        }
        Ok(())
    }

    /// Replace `[at, at+len)` by an inaccessible reservation.
    pub(crate) unsafe fn map_none(at: usize, len: u64) {
        let _t = crate::span!("sys map_none");
        unsafe {
            libc::mmap(
                at as *mut _,
                len as usize,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
    }

    /// Reserve address space (PROT_NONE). With `at`, exactly there or fail.
    pub fn reserve(at: Option<usize>, len: u64) -> Result<usize> {
        let (hint, extra) = match at {
            Some(a) => (a, libc::MAP_FIXED_NOREPLACE),
            None => (0, 0),
        };
        let p = unsafe {
            libc::mmap(hint as *mut _, len as usize, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | extra, -1, 0)
        };
        if p == libc::MAP_FAILED {
            return Err(os_err());
        }
        if let Some(a) = at {
            if p as usize != a {
                unsafe { libc::munmap(p, len as usize) };
                return Err(Error::Overlap);
            }
        }
        Ok(p as usize)
    }

    pub(crate) unsafe fn protect(at: usize, len: usize, prot: Prot) -> Result<()> {
        if unsafe { libc::mprotect(at as *mut _, len, bits(prot)) } != 0 {
            return Err(os_err());
        }
        Ok(())
    }

    /// A temporary read-only view of `len` bytes of chunk `fd` from `off`; unmapped on drop.
    pub(crate) struct ReadView {
        p: *mut libc::c_void,
        map_len: usize,
        pre: usize,
    }

    impl ReadView {
        pub(crate) fn new(fd: i32, off: u64, len: usize) -> Result<ReadView> {
            let (base, pre) = (off / crate::PAGE * crate::PAGE, (off % crate::PAGE) as usize);
            // SAFETY: a fresh read-only mapping of our own chunk, unmapped on drop.
            let p = unsafe { libc::mmap(std::ptr::null_mut(), len + pre, libc::PROT_READ, libc::MAP_SHARED, fd, base as libc::off_t) };
            if p == libc::MAP_FAILED {
                return Err(os_err());
            }
            Ok(ReadView { p, map_len: len + pre, pre })
        }

        pub(crate) fn ptr(&self) -> *const u8 {
            // SAFETY: `pre` lies in the mapping.
            unsafe { (self.p as *const u8).add(self.pre) }
        }
    }

    impl Drop for ReadView {
        fn drop(&mut self) {
            unsafe { libc::munmap(self.p, self.map_len) };
        }
    }

    pub(crate) unsafe fn close_fd(fd: i32) {
        unsafe { libc::close(fd) };
    }

    pub(crate) fn now_ns() -> u64 {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
    }

    /// SIGKILL, not abort(): under Wine a SIGABRT on a thread of the unix library goes into Wine's
    /// own signal handler, which may turn it into an exception the title catches and runs on.
    pub(crate) fn kill_self() -> ! {
        unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
        std::process::abort()
    }
}

#[cfg(windows)]
mod windows {
    use crate::{Error, Prot, Result};

    /// The error every mapping call returns until the Windows backend exists.
    pub(crate) fn unsupported() -> Error {
        Error::Os(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "umem has no Windows memory backend yet (docs/win10/PHASE1.md WP3)",
        ))
    }

    pub(crate) unsafe fn map_fd(_fd: i32, _off: u64, _len: u64, _at: usize, _prot: Prot) -> Result<()> {
        Err(unsupported())
    }

    /// Never reached: nothing is mapped without [`map_fd`].
    pub(crate) unsafe fn map_none(_at: usize, _len: u64) {}

    pub fn reserve(_at: Option<usize>, _len: u64) -> Result<usize> {
        Err(unsupported())
    }

    pub(crate) unsafe fn protect(_at: usize, _len: usize, _prot: Prot) -> Result<()> {
        Err(unsupported())
    }

    pub(crate) struct ReadView;

    impl ReadView {
        pub(crate) fn new(_fd: i32, _off: u64, _len: usize) -> Result<ReadView> {
            Err(unsupported())
        }

        pub(crate) fn ptr(&self) -> *const u8 {
            std::ptr::null()
        }
    }

    /// Never reached: no fd is made without the Linux backend.
    pub(crate) unsafe fn close_fd(_fd: i32) {}

    pub(crate) fn now_ns() -> u64 {
        use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
        let (mut c, mut f) = (0i64, 0i64);
        // SAFETY: plain out-parameters.
        unsafe {
            QueryPerformanceCounter(&mut c);
            QueryPerformanceFrequency(&mut f);
        }
        (c as u128 * 1_000_000_000 / f.max(1) as u128) as u64
    }

    /// `abort` cannot be caught on Windows (`__fastfail`), so the title's handlers cannot run on.
    pub(crate) fn kill_self() -> ! {
        std::process::abort()
    }
}
