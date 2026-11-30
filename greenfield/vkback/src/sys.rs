//! What vkback asks of the operating system besides Vulkan: clocks, the calling thread's CPU time
//! and counters, the local time, fault-safe reads of this process's memory and RenderDoc's in-app
//! API. Linux (vkback as a Wine unix library) and Windows (vkback in process,
//! docs/win10/PHASE1.md WP1).

/// Nanoseconds of a monotonic clock (log time stamps, intervals).
pub fn monotonic_ns() -> u64 {
    imp::monotonic_ns()
}

/// The title's `QueryPerformanceCounter` value now (the D3D12 path's system clock stamps).
pub fn title_qpc() -> u64 {
    imp::title_qpc()
}

/// The calling thread's CPU time in ns.
pub fn thread_cpu_ns() -> u64 {
    imp::thread_cpu_ns()
}

/// The calling thread's voluntary and involuntary context switches, minor and major page faults.
/// Windows keeps none of them per thread: -1 each there (shown as such, never as 0).
pub fn thread_counters() -> [i64; 4] {
    imp::thread_counters()
}

/// Local wall-clock hour, minute and second.
pub fn local_hms() -> (u32, u32, u32) {
    imp::local_hms()
}

/// Reads `out.len()` bytes at `addr` of this process without ever faulting: false when any of
/// it is not readable.
pub fn read_self_raw(addr: u64, out: &mut [u8]) -> bool {
    imp::read_self_raw(addr, out)
}

/// `RENDERDOC_GetAPI` if RenderDoc's layer is loaded into this process.
pub fn renderdoc_get_api() -> Option<usize> {
    imp::renderdoc_get_api()
}

/// Whether process `pid` is still running (left-over temporary files are removed only when not).
pub fn pid_alive(pid: u32) -> bool {
    imp::pid_alive(pid)
}

/// The folder for data kept across runs (shader store, installed tools): `~/.local/share` on Linux,
/// `%LOCALAPPDATA%` on Windows.
pub fn data_home() -> Option<std::path::PathBuf> {
    imp::data_home()
}

/// The default folder for a live run's own files (`VKB_LIVE_DIR`).
pub fn live_dir_default() -> std::path::PathBuf {
    imp::live_dir_default()
}

/// The folder for caches kept across runs: `$XDG_CACHE_HOME` or `~/.cache` on Linux,
/// `%LOCALAPPDATA%` on Windows.
pub fn cache_home() -> Option<std::path::PathBuf> {
    imp::cache_home()
}

#[cfg(unix)]
mod imp {
    fn clock(id: libc::clockid_t) -> u64 {
        let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(id, &mut t) };
        t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
    }

    pub fn monotonic_ns() -> u64 {
        clock(libc::CLOCK_MONOTONIC)
    }

    /// Wine counts the title's QueryPerformanceCounter as CLOCK_MONOTONIC_RAW in 100 ns ticks.
    pub fn title_qpc() -> u64 {
        clock(libc::CLOCK_MONOTONIC_RAW) / 100
    }

    pub fn thread_cpu_ns() -> u64 {
        clock(libc::CLOCK_THREAD_CPUTIME_ID)
    }

    pub fn thread_counters() -> [i64; 4] {
        let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(libc::RUSAGE_THREAD, &mut ru) };
        [ru.ru_nvcsw, ru.ru_nivcsw, ru.ru_minflt, ru.ru_majflt]
    }

    pub fn local_hms() -> (u32, u32, u32) {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs() as libc::time_t;
        // SAFETY: localtime_r writes only into `tm`.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        unsafe { libc::localtime_r(&t, &mut tm) };
        (tm.tm_hour as u32, tm.tm_min as u32, tm.tm_sec as u32)
    }

    pub fn read_self_raw(addr: u64, out: &mut [u8]) -> bool {
        let local = libc::iovec { iov_base: out.as_mut_ptr().cast(), iov_len: out.len() };
        let remote = libc::iovec { iov_base: addr as *mut libc::c_void, iov_len: out.len() };
        let n = unsafe { libc::process_vm_readv(libc::getpid(), &local, 1, &remote, 1, 0) };
        n == out.len() as isize
    }

    pub fn pid_alive(pid: u32) -> bool {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }

    pub fn data_home() -> Option<std::path::PathBuf> {
        std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share"))
    }

    pub fn live_dir_default() -> std::path::PathBuf {
        "/tmp/vkback-live".into()
    }

    pub fn cache_home() -> Option<std::path::PathBuf> {
        use std::path::PathBuf;
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
    }

    pub fn renderdoc_get_api() -> Option<usize> {
        unsafe {
            let lib = libc::dlopen(c"librenderdoc.so".as_ptr(), libc::RTLD_NOW | libc::RTLD_NOLOAD);
            if lib.is_null() {
                return None;
            }
            let get = libc::dlsym(lib, c"RENDERDOC_GetAPI".as_ptr());
            (!get.is_null()).then_some(get as usize)
        }
    }
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, GetThreadTimes};

    pub fn title_qpc() -> u64 {
        let mut c = 0i64;
        // SAFETY: an out-parameter.
        unsafe { QueryPerformanceCounter(&mut c) };
        c as u64
    }

    pub fn monotonic_ns() -> u64 {
        static FREQ: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        let f = *FREQ.get_or_init(|| {
            let mut f = 0i64;
            // SAFETY: an out-parameter.
            unsafe { QueryPerformanceFrequency(&mut f) };
            f.max(1) as u64
        });
        (title_qpc() as u128 * 1_000_000_000 / f as u128) as u64
    }

    /// Kernel + user time from `GetThreadTimes` (100 ns units, updated at the scheduler tick).
    pub fn thread_cpu_ns() -> u64 {
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        // SAFETY: out-parameters for the calling thread's pseudo handle.
        unsafe { GetThreadTimes(GetCurrentThread(), &mut c, &mut e, &mut k, &mut u) };
        let t = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
        (t(k) + t(u)) * 100
    }

    pub fn thread_counters() -> [i64; 4] {
        [-1; 4]
    }

    pub fn local_hms() -> (u32, u32, u32) {
        // SAFETY: GetLocalTime fills the struct.
        let mut st = unsafe { std::mem::zeroed() };
        unsafe { GetLocalTime(&mut st) };
        (u32::from(st.wHour), u32::from(st.wMinute), u32::from(st.wSecond))
    }

    pub fn read_self_raw(addr: u64, out: &mut [u8]) -> bool {
        let mut n = 0usize;
        // SAFETY: ReadProcessMemory on our own process fails instead of faulting.
        let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), addr as *const _, out.as_mut_ptr().cast(), out.len(), &mut n) };
        ok != 0 && n == out.len()
    }

    pub fn pid_alive(pid: u32) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ACCESS_DENIED, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        // SAFETY: plain handle queries; the handle is closed.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                // A process we may not open is still a running process.
                return GetLastError() == ERROR_ACCESS_DENIED;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code) != 0;
            CloseHandle(h);
            ok && code == STILL_ACTIVE as u32
        }
    }

    pub fn cache_home() -> Option<std::path::PathBuf> {
        std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from)
    }

    pub fn data_home() -> Option<std::path::PathBuf> {
        cache_home()
    }

    pub fn live_dir_default() -> std::path::PathBuf {
        std::env::temp_dir().join("vkback-live")
    }

    pub fn renderdoc_get_api() -> Option<usize> {
        unsafe {
            let lib = GetModuleHandleA(c"renderdoc.dll".as_ptr().cast());
            if lib.is_null() {
                return None;
            }
            GetProcAddress(lib, c"RENDERDOC_GetAPI".as_ptr().cast()).map(|f| f as usize)
        }
    }
}
