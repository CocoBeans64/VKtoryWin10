//! Calls into the Wine unix library (vkback-unix: umem and vkback live) and the end of the process.
//!
//! A thread that is inside a unix call when the process ends is ended by Wine with a forced unwind
//! (`pthread_exit`). That unwind runs into the library's `extern "C"` entry, which cannot unwind, and
//! Rust aborts the process: "panic in a function that cannot unwind" (port2 vk35 at the window's
//! close, vk38 and perf5 b-85a6021f after a title crash; correct/c1 with `RUST_BACKTRACE=1`:
//! `panic_cannot_unwind` <- `vkback_unix::live_done` <- `__wine_unix_call_dispatcher`). Making the
//! entries `extern "C-unwind"` is no fix: a forced unwind through frames with destructors or
//! `catch_unwind` (both are in the entries) is undefined behaviour.
//!
//! So every call goes through [`dispatch`], and every way the process ends calls [`close`] first:
//! from then on calls are refused at once, and `close` waits for the calls under way to come back
//! (the longest wait inside is the fence watcher's, 50 ms). No thread is in the library when the
//! threads end. Exits that call [`close`]: the title's `TerminateProcess` of itself and its
//! unhandled-exception filter (victory-hle kernel.rs), the end after a suspend (lifecycle.rs),
//! a removed device (d3d12x.rs), and the CRT's `exit` before the other threads end (the loader's
//! `detach_all`, through `victory_loader::before_threads_end`). Not covered: the loader's
//! `end_process` after its 5 s detach deadline (it may not take locks or the heap) and a crash of
//! our own code.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

/// The status a refused call returns (`STATUS_PROCESS_IS_TERMINATING`).
pub const ENDING: i32 = 0xC000_010A_u32 as i32;

/// How long [`close`] waits for the calls under way.
const DRAIN: std::time::Duration = std::time::Duration::from_secs(2);

/// Calls under way, and whether the gate is closed.
static INSIDE: AtomicU32 = AtomicU32::new(0);
static CLOSED: AtomicBool = AtomicBool::new(false);

/// The library's dispatcher, in ntdll's `__wine_unix_call_dispatcher` form.
pub type Dispatcher = unsafe extern "system" fn(u64, u32, *mut c_void) -> i32;

/// Calls entry `op` of the unix library `funcs` through ntdll's dispatcher `f`, unless the process
/// is ending ([`ENDING`]).
///
/// # Safety
/// As the dispatcher: `funcs` is the library's handle and `args` what entry `op` takes.
pub unsafe fn dispatch(f: Dispatcher, funcs: u64, op: u32, args: *mut c_void) -> i32 {
    // Counted before the look at the gate: a `close` that sees no call under way after closing
    // is never followed by a call that got in.
    INSIDE.fetch_add(1, SeqCst);
    if CLOSED.load(SeqCst) {
        INSIDE.fetch_sub(1, SeqCst);
        return ENDING;
    }
    // SAFETY: forwarded from the caller.
    let r = unsafe { f(funcs, op, args) };
    INSIDE.fetch_sub(1, SeqCst);
    r
}

/// The process is ending: refuses further calls and waits (2 s at most) for those under way.
/// Later calls do nothing.
pub fn close() {
    if CLOSED.swap(true, SeqCst) {
        return;
    }
    let started = std::time::Instant::now();
    while INSIDE.load(SeqCst) != 0 && started.elapsed() < DRAIN {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    match INSIDE.load(SeqCst) {
        0 => tracing::info!(ms = started.elapsed().as_millis() as u64, "process ending: no thread is in the unix library"),
        n => tracing::warn!(threads = n, "process ending: threads still in the unix library after 2 s; the process may abort on the way out"),
    }
}

/// The renderer library (vkback-unix: umem and vkback live), loaded, with how its entries are
/// called: [`dispatch`]`(library.dispatch, library.funcs, op, args)`.
pub struct Library {
    pub dispatch: Dispatcher,
    pub funcs: u64,
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtQueryVirtualMemory(process: *mut c_void, at: *const c_void, class: u32, out: *mut c_void, len: usize, returned: *mut usize) -> i32;
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    max: u16,
    buffer: *const u16,
}

/// Whether this process runs under Wine (ntdll exports `wine_get_version`).
pub fn under_wine() -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    // SAFETY: lookups in ntdll.
    unsafe { GetProcAddress(GetModuleHandleA(c"ntdll.dll".as_ptr().cast()), c"wine_get_version".as_ptr().cast()).is_some() }
}

/// Loads the renderer library named by `VICTORY_UMEM_SO`.
/// - Under Wine: a Linux .so (default `wine_default`), through Wine's unix library loader
///   (`NtQueryVirtualMemory` class `MemoryWineLoadUnixLibByName`), called through ntdll's
///   `__wine_unix_call_dispatcher`.
/// - Natively on Windows (docs/win10/PHASE1.md WP2): the same crate built as `vkback_unix.dll`
///   (default: next to this executable), loaded with `LoadLibraryW`; its exported table
///   `__wine_unix_call_funcs` is called in process through [`in_process`].
pub fn load(wine_default: &str) -> Result<Library, String> {
    if under_wine() {
        let so = std::env::var("VICTORY_UMEM_SO").unwrap_or_else(|_| wine_default.into());
        // SAFETY: as `load_wine` says.
        return unsafe { load_wine(&so) }.map_err(|e| format!("{so}: {e}"));
    }
    let dll = native_library().ok_or("no path for vkback_unix.dll")?;
    // SAFETY: as `load_native` says.
    unsafe { load_native(&dll) }.map_err(|e| format!("{}: {e}", dll.display()))
}

/// Natively: where the renderer library is (`VICTORY_UMEM_SO`, else `vkback_unix.dll` next to this
/// executable).
pub fn native_library() -> Option<std::path::PathBuf> {
    match std::env::var_os("VICTORY_UMEM_SO") {
        Some(p) => Some(std::path::PathBuf::from(p)),
        None => std::env::current_exe().ok().map(|e| e.with_file_name("vkback_unix.dll")),
    }
}

/// Natively: the renderer library is there to load (umem and vkback then run in process; the HLE
/// places title GPU memory for umem, victory-hle umem.rs `enabled`).
pub fn native_library_present() -> bool {
    !under_wine() && native_library().is_some_and(|p| p.is_file())
}

/// # Safety
/// Loads and runs the library's initialisers.
unsafe fn load_wine(so: &str) -> Result<Library, String> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // "/a/b.so" -> "\??\Z:\a\b.so"
    let name: Vec<u16> = format!("\\??\\Z:{}", so.replace('/', "\\")).encode_utf16().collect();
    let us = UnicodeString { length: (name.len() * 2) as u16, max: (name.len() * 2) as u16, buffer: name.as_ptr() };
    // SAFETY: lookups in ntdll; the query fills 16 bytes.
    unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
        let var = GetProcAddress(ntdll, c"__wine_unix_call_dispatcher".as_ptr().cast()).ok_or("ntdll has no __wine_unix_call_dispatcher")?;
        let dispatch: u64 = *(var as *const u64);
        let mut res = [0u64; 2];
        let st = NtQueryVirtualMemory(GetCurrentProcess() as *mut c_void, (&raw const us).cast(), 1002, res.as_mut_ptr().cast(), 16, std::ptr::null_mut());
        if st != 0 {
            return Err(format!("the unix library did not load (status {st:#x})"));
        }
        Ok(Library { dispatch: std::mem::transmute::<u64, Dispatcher>(dispatch), funcs: res[1] })
    }
}

/// An entry of the library's table: `NTSTATUS (*)(void *args)`.
type Entry = unsafe extern "C" fn(*mut c_void) -> i32;
/// Entries in the table of the library loaded in process ([`load_native`]).
static ENTRIES: AtomicU32 = AtomicU32::new(0);
/// What Wine returns for a code past the table.
const INVALID_PARAMETER: i32 = 0xC000_000D_u32 as i32;

/// The dispatcher for a library loaded in process: entry `op` of the table at `funcs`.
///
/// # Safety
/// `funcs` is the table [`load_native`] found; `args` what entry `op` takes.
pub unsafe extern "system" fn in_process(funcs: u64, op: u32, args: *mut c_void) -> i32 {
    if op >= ENTRIES.load(SeqCst) {
        return INVALID_PARAMETER;
    }
    // SAFETY: `op` is inside the table (checked above).
    unsafe { (*(funcs as *const Entry).add(op as usize))(args) }
}

/// # Safety
/// Loads and runs the DLL's initialisers.
unsafe fn load_native(dll: &std::path::Path) -> Result<Library, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let wide: Vec<u16> = dll.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: a NUL-terminated path; the exports are read as the DLL defines them (vkback-unix lib.rs).
    unsafe {
        let m = LoadLibraryW(wide.as_ptr());
        if m.is_null() {
            return Err(format!("LoadLibraryW failed (error {})", windows_sys::Win32::Foundation::GetLastError()));
        }
        let funcs = GetProcAddress(m, c"__wine_unix_call_funcs".as_ptr().cast()).ok_or("no export __wine_unix_call_funcs")?;
        let count = GetProcAddress(m, c"vkback_entry_count".as_ptr().cast()).ok_or("no export vkback_entry_count")?;
        let n = *(count as *const u32);
        // Both callers load the same DLL (one module, counted references): the same table.
        ENTRIES.store(n, SeqCst);
        if let Some(f) = GetProcAddress(m, c"vkback_umem_remapping".as_ptr().cast()) {
            UMEM_REMAPPING.store(f as usize, SeqCst);
        }
        Ok(Library { dispatch: in_process, funcs: funcs as u64 })
    }
}

/// The DLL's `vkback_umem_remapping` (natively; 0 until loaded or under Wine).
static UMEM_REMAPPING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Natively: whether `addr` is in the gap of a remap umem has under way (its views are unmapped and
/// mapped again on Windows, umem os_windows.rs `replace`). False under Wine, where the unix side's
/// `mmap(MAP_FIXED)` leaves no gap, and before the DLL is loaded.
pub fn umem_remapping(addr: usize) -> bool {
    let f = UMEM_REMAPPING.load(SeqCst);
    if f == 0 {
        return false;
    }
    // SAFETY: the DLL's export of this signature (vkback-unix lib.rs); the DLL stays loaded.
    unsafe { std::mem::transmute::<usize, extern "C" fn(usize) -> bool>(f)(addr) }
}

/// Whether [`close`] was called.
pub fn closed() -> bool {
    CLOSED.load(SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "system" fn fake(_: u64, op: u32, _: *mut c_void) -> i32 {
        op as i32
    }

    /// The bridge in process (docs/win10/PHASE1.md WP2), through the real DLL:
    /// `VICTORY_UMEM_SO=<path to vkback_unix.dll> cargo test -p victory-gpu unixgate -- --ignored`.
    #[test]
    #[ignore = "needs vkback_unix.dll (VICTORY_UMEM_SO), Windows without Wine"]
    fn the_dll_answers_in_process() {
        #[repr(C)]
        #[derive(Default)]
        struct Call {
            a: [u64; 6],
            o: [u64; 6],
            ret: i64,
        }
        let call = |lib: &Library, op: u32, c: &mut Call| unsafe { (lib.dispatch)(lib.funcs, op, (c as *mut Call).cast()) };
        assert!(!under_wine(), "this test is for Windows without Wine");
        let lib = load("").unwrap();
        // OP_HELLO: this process and this thread, so the call ran here.
        let mut c = Call::default();
        assert_eq!(call(&lib, 0, &mut c), 0);
        assert_eq!(c.o[0], u64::from(std::process::id()));
        assert_eq!(c.o[1], u64::from(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }));
        // A code past the table is refused, as Wine refuses it.
        assert_eq!(call(&lib, 10_000, &mut Call::default()), INVALID_PARAMETER);
        // OP_INIT makes umem's device (its Windows backend, WP3); OP_LAST_ERROR says why if not.
        let last_error = |lib: &Library| {
            let mut text = vec![0u8; 512];
            let mut le = Call::default();
            le.a = [text.as_mut_ptr() as u64, text.len() as u64, 0, 0, 0, 0];
            call(lib, 21, &mut le);
            String::from_utf8_lossy(&text[..le.ret.max(0) as usize]).into_owned()
        };
        let mut init = Call::default();
        assert_eq!(call(&lib, 4, &mut init), 0);
        assert_eq!(init.ret, 0, "OP_INIT: {}", last_error(&lib));
        // OP_COMMIT (GTT cached, read-write) at a placeholder we reserve, then OP_LOCATE: title memory
        // the CPU writes at its address and the GPU reaches at a device address.
        use windows_sys::Win32::System::Memory::{VirtualAlloc2, MEM_RESERVE, MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS};
        let len = 1u64 << 20;
        let at = unsafe {
            VirtualAlloc2(std::ptr::null_mut(), std::ptr::null(), len as usize, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, std::ptr::null_mut(), 0)
        } as u64;
        assert_ne!(at, 0);
        let mut commit = Call::default();
        commit.a = [1, at, len, 2, 0, 0];
        assert_eq!(call(&lib, 5, &mut commit), 0);
        assert_eq!(commit.ret, 0, "OP_COMMIT: {}", last_error(&lib));
        unsafe { ((at + 4096) as *mut u32).write_volatile(0x5eed_1234) };
        let mut loc = Call::default();
        loc.a[0] = at + 4096;
        assert_eq!(call(&lib, 16, &mut loc), 0);
        assert_eq!(loc.ret, 0, "OP_LOCATE: not mapped");
        assert_eq!(loc.o[2], commit.o[2] + 4096, "the device address follows the title address");
        // The same DLL a second time (umem.rs and vklive.rs both load it): the same table.
        assert_eq!(load("").unwrap().funcs, lib.funcs);
    }

    #[test]
    fn calls_pass_until_closed() {
        // SAFETY: the fake takes nothing.
        assert_eq!(unsafe { dispatch(fake, 0, 7, std::ptr::null_mut()) }, 7);
        close();
        assert!(closed());
        // SAFETY: as above.
        assert_eq!(unsafe { dispatch(fake, 0, 7, std::ptr::null_mut()) }, ENDING);
        assert_eq!(INSIDE.load(SeqCst), 0);
    }
}
