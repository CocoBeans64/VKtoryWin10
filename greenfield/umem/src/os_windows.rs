//! umem's OS layer on Windows (docs/win10/PHASE1.md WP3).
//!
//! A chunk's backing is a pagefile-backed section plus one master view of it anywhere in the
//! address space; the caller imports the master view into Vulkan (`VK_EXT_external_memory_host`), and
//! reads of a chunk's bytes go through it.
//!
//! Title-address mappings are `MapViewOfFile3` views into placeholders. Linux's `mmap(MAP_FIXED)`
//! replaces any sub-range of an older mapping atomically; a Windows view is all or nothing and only
//! goes into a placeholder of exactly its size. So every view made here is kept in [`VIEWS`], and
//! [`replace`] does what MAP_FIXED does: it unmaps the views overlapping the range (their
//! placeholders stay), makes exact placeholders for the rests and the new piece (coalescing and
//! splitting; measured on Windows 10 19045: 4 KiB placeholders and views at 4 KiB section offsets
//! work, coalescing takes whole placeholders only), and maps the rests again as they were. One lock
//! serialises it (Wine's `virtual_mutex` does the same under Linux). The rests are unmapped for a
//! moment: a thread that touches them then faults, and the HLE's fault handler waits while
//! [`remapping`] says so.
//!
//! The caller's contract, as on Linux: the range is address space it owns, here as placeholders
//! (`VirtualAlloc2(MEM_RESERVE_PLACEHOLDER)`, [`reserve`]) or views made here.

use crate::{os_err, Error, Prot, Result};
use std::collections::BTreeMap;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, MapViewOfFile3, UnmapViewOfFile, UnmapViewOfFile2, VirtualAlloc2, VirtualFree, VirtualProtect,
    VirtualQuery, FILE_MAP_ALL_ACCESS, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MEM_FREE, MEM_PRESERVE_PLACEHOLDER,
    MEM_RELEASE, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE, MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// `VirtualFree` flag (winnt.h; not in windows-sys 0.61): merge whole adjacent placeholders.
const MEM_COALESCE_PLACEHOLDERS: u32 = 0x1;

/// A chunk's backing: its section and the master view of all of it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Backing {
    pub section: usize,
    pub master: usize,
}

impl Backing {
    /// A zero-filled section of `size` bytes, mapped once anywhere (the master view).
    pub fn new(size: u64) -> Result<Backing> {
        // SAFETY: plain object creation; every failure path closes what was made.
        unsafe {
            let h = CreateFileMappingW(INVALID_HANDLE_VALUE, null(), PAGE_READWRITE, (size >> 32) as u32, size as u32, null());
            if h.is_null() {
                return Err(os_err());
            }
            let v = MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, size as usize);
            if v.Value.is_null() {
                let e = os_err();
                CloseHandle(h);
                return Err(e);
            }
            Ok(Backing { section: h as usize, master: v.Value as usize })
        }
    }
}

/// Unmaps the master view and closes the section (views of it made at title addresses keep it alive
/// until they go).
pub(crate) unsafe fn close_fd(b: Backing) {
    unsafe {
        UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: b.master as *mut _ });
        CloseHandle(b.section as _);
    }
}

fn page_prot(p: Prot) -> u32 {
    match p {
        Prot::None => PAGE_NOACCESS,
        Prot::Read => PAGE_READONLY,
        Prot::ReadWrite => PAGE_READWRITE,
    }
}

#[derive(Clone, Copy)]
struct View {
    len: usize,
    b: Backing,
    off: u64,
    prot: Prot,
}

/// Every title-address view made here, by start. Held through the system calls of [`replace`].
static VIEWS: Mutex<BTreeMap<usize, View>> = Mutex::new(BTreeMap::new());
/// The span [`replace`] is working on (start, end), for the fault handler ([`remapping`]).
static REMAPPING: Mutex<Option<(usize, usize)>> = Mutex::new(None);

/// Whether `addr` lies in a range being remapped now: a fault there is the gap between the unmap of a
/// view and the mapping of its rest, and the access should wait and run again.
pub fn remapping(addr: usize) -> bool {
    REMAPPING.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|(s, e)| s <= addr && addr < e)
}

/// The region `VirtualQuery` reports at `a`: (start, end, state, allocation base).
unsafe fn region(a: usize) -> Option<(usize, usize, u32, usize)> {
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: an out-parameter of the right size.
    if unsafe { VirtualQuery(a as *const _, &mut m, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
        return None;
    }
    let s = m.BaseAddress as usize;
    Some((s, s + m.RegionSize, m.State, m.AllocationBase as usize))
}

/// The placeholder holding `a` (a reserved region that is its own allocation: each placeholder is,
/// measured), or an error naming what is there instead (the caller's contract is broken).
/// `VirtualQuery` at an inner address reports from that page on, so the start is the allocation
/// base and the end is asked again from there.
unsafe fn placeholder_at(a: usize) -> Result<(usize, usize)> {
    match unsafe { region(a) } {
        Some((_, _, MEM_RESERVE, base)) => match unsafe { region(base) } {
            Some((s, e, MEM_RESERVE, b)) if b == s && s <= a && a < e => Ok((s, e)),
            _ => Err(Error::Invalid("umem (Windows): the range is not a placeholder (part of a normal reservation)")),
        },
        Some((_, _, MEM_FREE, _)) => Err(Error::Invalid("umem (Windows): the range is not reserved (no placeholder there)")),
        _ => Err(Error::Invalid("umem (Windows): the range is not a placeholder (committed or mapped)")),
    }
}

/// Makes `[s, e)` one placeholder: coalesces the whole placeholders that cover it, then splits off what
/// lies outside it.
unsafe fn exact_placeholder(s: usize, e: usize) -> Result<()> {
    unsafe {
        let (ls, _) = placeholder_at(s)?;
        let (_, re) = placeholder_at(e - 1)?;
        let first = placeholder_at(s)?;
        if first != (ls, re) {
            // More than one placeholder covers [s, e): merge them (whole ones only).
            if VirtualFree(ls as *mut _, re - ls, MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS) == 0 {
                return Err(os_err());
            }
        }
        if (ls, re) != (s, e) && VirtualFree(s as *mut _, e - s, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) == 0 {
            return Err(os_err());
        }
        Ok(())
    }
}

/// Maps `len` bytes of `b` from `off` at exactly `[at, at+len)`, which is a placeholder.
unsafe fn map_into(b: Backing, off: u64, len: usize, at: usize, prot: Prot) -> Result<()> {
    unsafe {
        exact_placeholder(at, at + len)?;
        // Read-write first, then `prot`: a view's protection can never go above the one it was mapped with
        // (VirtualProtect fails with ERROR_INVALID_PARAMETER), and the title opens no-access commits later.
        let v = MapViewOfFile3(b.section as _, GetCurrentProcess(), at as *const _, off, len, MEM_REPLACE_PLACEHOLDER, PAGE_READWRITE, null_mut(), 0);
        if v.Value.is_null() {
            return Err(os_err());
        }
        if v.Value as usize != at {
            return Err(Error::Invalid("umem (Windows): MapViewOfFile3 mapped elsewhere"));
        }
        if prot != Prot::ReadWrite {
            let mut old = 0u32;
            if VirtualProtect(at as *const _, len, page_prot(prot), &mut old) == 0 {
                return Err(os_err());
            }
        }
    }
    Ok(())
}

/// What `mmap(MAP_FIXED)` does on Linux: `[at, at+len)` shows `new` (backing, offset, protection), or
/// with `None` nothing (a placeholder), and the parts of older views outside the range stay as they
/// were.
unsafe fn replace(at: usize, len: usize, new: Option<(Backing, u64, Prot)>) -> Result<()> {
    let e = at + len;
    let mut views = VIEWS.lock().unwrap_or_else(|p| p.into_inner());
    let hits: Vec<(usize, View)> = views.range(..e).rev().take_while(|(&s, v)| s + v.len > at).map(|(&s, v)| (s, *v)).collect();
    let lo = hits.iter().map(|h| h.0).min().unwrap_or(at).min(at);
    let hi = hits.iter().map(|h| h.0 + h.1.len).max().unwrap_or(e).max(e);
    *REMAPPING.lock().unwrap_or_else(|p| p.into_inner()) = Some((lo, hi));
    let r = (|| -> Result<()> {
        let mut pieces = Vec::new();
        for &(s, v) in &hits {
            // SAFETY: a view made here; its placeholder stays.
            if unsafe { UnmapViewOfFile2(GetCurrentProcess(), MEMORY_MAPPED_VIEW_ADDRESS { Value: s as *mut _ }, MEM_PRESERVE_PLACEHOLDER) } == 0 {
                return Err(os_err());
            }
            views.remove(&s);
            if s < at {
                pieces.push((s, View { len: at - s, ..v }));
            }
            if s + v.len > e {
                pieces.push((e, View { len: s + v.len - e, off: v.off + (e - s) as u64, ..v }));
            }
        }
        if let Some((b, off, prot)) = new {
            pieces.push((at, View { len, b, off, prot }));
        }
        pieces.sort_by_key(|p| p.0);
        for (s, v) in pieces {
            // SAFETY: [s, s+len) is placeholders now (the caller's, or the views unmapped above).
            unsafe { map_into(v.b, v.off, v.len, s, v.prot)? };
            views.insert(s, v);
        }
        Ok(())
    })();
    *REMAPPING.lock().unwrap_or_else(|p| p.into_inner()) = None;
    r
}

/// Maps `len` bytes of chunk `b` from `off` at exactly `at`, replacing what is there.
pub(crate) unsafe fn map_fd(b: Backing, off: u64, len: u64, at: usize, prot: Prot) -> Result<()> {
    let _t = crate::span!("sys MapViewOfFile3");
    unsafe { replace(at, len as usize, Some((b, off, prot))) }
}

/// Replace `[at, at+len)` by a placeholder.
pub(crate) unsafe fn map_none(at: usize, len: u64) {
    let _t = crate::span!("sys map_none");
    if let Err(e) = unsafe { replace(at, len as usize, None) } {
        crate::loud::fail("umem (Windows): unmapping a range failed", || format!("{at:#x}+{len:#x}: {e}"));
    }
}

/// Reserve address space as a placeholder. With `at`, exactly there or fail.
pub fn reserve(at: Option<usize>, len: u64) -> Result<usize> {
    // SAFETY: a reservation; nothing is mapped.
    let p = unsafe {
        VirtualAlloc2(null_mut(), at.map_or(null(), |a| a as *const _), len as usize, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, null_mut(), 0)
    } as usize;
    if p == 0 {
        return Err(if at.is_some() { Error::Overlap } else { os_err() });
    }
    Ok(p)
}

/// `mprotect`: the views made here in `[at, at+len)`. A view only partly in the range is split
/// first (its rests keep their protection).
pub(crate) unsafe fn protect(at: usize, len: usize, prot: Prot) -> Result<()> {
    let e = at + len;
    let hits: Vec<(usize, View)> = {
        let views = VIEWS.lock().unwrap_or_else(|p| p.into_inner());
        views.range(..e).rev().take_while(|(&s, v)| s + v.len > at).map(|(&s, v)| (s, *v)).collect()
    };
    for (s, v) in hits {
        let (a, b) = (s.max(at), (s + v.len).min(e));
        if (a, b) == (s, s + v.len) {
            let mut old = 0u32;
            // SAFETY: a whole view made here.
            if unsafe { VirtualProtect(a as *const _, b - a, page_prot(prot), &mut old) } == 0 {
                return Err(os_err());
            }
            if let Some(x) = VIEWS.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&s) {
                x.prot = prot;
            }
        } else {
            // SAFETY: the part of a view made here, mapped again on its own with `prot`.
            unsafe { replace(a, b - a, Some((v.b, v.off + (a - s) as u64, prot)))? };
        }
    }
    Ok(())
}

/// `len` bytes of chunk `b` from `off`, read through its master view (no temporary mapping).
pub(crate) struct ReadView {
    p: *const u8,
}

impl ReadView {
    pub(crate) fn new(b: Backing, off: u64, _len: usize) -> Result<ReadView> {
        Ok(ReadView { p: (b.master + off as usize) as *const u8 })
    }

    pub(crate) fn ptr(&self) -> *const u8 {
        self.p
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    const K: usize = 1024;

    fn rd(a: usize) -> u32 {
        unsafe { (a as *const u32).read_volatile() }
    }

    fn fill(b: Backing, len: usize) {
        for i in (0..len).step_by(4) {
            unsafe { ((b.master + i) as *mut u32).write_volatile((i / 4) as u32) };
        }
    }

    /// Word `i` of a backing filled by [`fill`] holds `i`.
    fn word_at(off: usize) -> u32 {
        (off / 4) as u32
    }

    #[test]
    fn views_replace_like_map_fixed() {
        let b = Backing::new(1024 * K as u64).unwrap();
        fill(b, 1024 * K);
        let base = reserve(None, 512 * K as u64).unwrap();
        unsafe {
            // One view over 256 KiB at offset 0.
            map_fd(b, 0, 256 * K as u64, base, Prot::ReadWrite).unwrap();
            assert_eq!(rd(base + 8 * K), word_at(8 * K));
            // Re-point a 4 KiB page in its middle to offset 512 KiB: the rests keep showing offset 0..
            map_fd(b, 512 * K as u64, 4 * K as u64, base + 64 * K, Prot::ReadWrite).unwrap();
            assert_eq!(rd(base + 64 * K), word_at(512 * K));
            assert_eq!(rd(base + 60 * K), word_at(60 * K));
            assert_eq!(rd(base + 68 * K), word_at(68 * K));
            // A write through the title address lands in the backing (seen through the master view).
            ((base + 64 * K) as *mut u32).write_volatile(0xdead_beef);
            assert_eq!(rd(b.master + 512 * K), 0xdead_beef);
            // A mapping over two older views and a reserved gap.
            map_fd(b, 0, 4 * K as u64, base + 300 * K, Prot::ReadWrite).unwrap();
            map_fd(b, 768 * K as u64, 128 * K as u64, base + 200 * K, Prot::ReadWrite).unwrap();
            assert_eq!(rd(base + 200 * K), word_at(768 * K));
            assert_eq!(rd(base + 300 * K), word_at(768 * K + 100 * K));
            assert_eq!(rd(base + 100 * K), word_at(100 * K));
            // A hole punched in the middle: reserved again, the rests stay.
            map_none(base + 16 * K, 8 * K as u64);
            assert!(region(base + 16 * K).is_some_and(|r| r.2 == MEM_RESERVE));
            assert_eq!(rd(base + 12 * K), word_at(12 * K));
            assert_eq!(rd(base + 24 * K), word_at(24 * K));
            // Protection of part of a view: the rest stays writable.
            protect(base + 32 * K, 4 * K, Prot::Read).unwrap();
            ((base + 40 * K) as *mut u32).write_volatile(7);
            assert_eq!(rd(base + 32 * K), word_at(32 * K));
            let (_, _, st, _) = region(base + 32 * K).unwrap();
            assert_ne!(st, MEM_FREE);
            // Everything gone: one placeholder again.
            map_none(base, 512 * K as u64);
            assert!(VIEWS.lock().unwrap().range(base..base + 512 * K).next().is_none());
            exact_placeholder(base, base + 512 * K).unwrap();
            assert_eq!(placeholder_at(base).unwrap(), (base, base + 512 * K));
            VirtualFree(base as *mut _, 0, MEM_RELEASE);
            close_fd(b);
        }
    }

    #[test]
    fn a_range_that_is_not_reserved_is_refused() {
        let b = Backing::new(64 * K as u64).unwrap();
        let at = reserve(None, 64 * K as u64).unwrap();
        unsafe {
            VirtualFree(at as *mut _, 0, MEM_RELEASE);
            assert!(map_fd(b, 0, 64 * K as u64, at, Prot::ReadWrite).is_err());
            close_fd(b);
        }
    }
}
