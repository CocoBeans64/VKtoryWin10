//! Windows memory as the HLE makes it for the title: a pagefile-backed section shown at two
//! addresses through placeholders (`VirtualAlloc2` + `MapViewOfFile3`, as `XMemMapPhysicalPages`
//! does), and plain `VirtualAlloc` memory.

use crate::dev::R;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, MapViewOfFile3, FILE_MAP_ALL_ACCESS, UnmapViewOfFile, VirtualAlloc, VirtualAlloc2, VirtualFree,
    MEMORY_MAPPED_VIEW_ADDRESS, MEM_COMMIT, MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER,
    MEM_RESERVE, MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, PAGE_READWRITE,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

fn last(what: &str) -> Box<dyn std::error::Error> {
    format!("{what}: Windows error {}", unsafe { GetLastError() }).into()
}

/// One section of `len` bytes, mapped at `a` and, right after it, at `b`: the same pages at two
/// addresses.
pub struct Views {
    section: HANDLE,
    pub a: *mut u8,
    pub b: *mut u8,
}

impl Views {
    pub fn new(len: usize) -> R<Views> {
        unsafe {
            let section =
                CreateFileMappingW(INVALID_HANDLE_VALUE, null(), PAGE_READWRITE, (len as u64 >> 32) as u32, len as u32, null());
            if section.is_null() {
                return Err(last("CreateFileMappingW"));
            }
            let base = VirtualAlloc2(null_mut(), null(), len * 2, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, null_mut(), 0);
            if base.is_null() {
                return Err(last("VirtualAlloc2 placeholder"));
            }
            if VirtualFree(base, len, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) == 0 {
                return Err(last("splitting the placeholder"));
            }
            let mut at = [null_mut::<u8>(); 2];
            for (i, p) in at.iter_mut().enumerate() {
                let want = (base as *mut u8).add(i * len);
                let v = MapViewOfFile3(section, GetCurrentProcess(), want.cast(), 0, len, MEM_REPLACE_PLACEHOLDER, PAGE_READWRITE, null_mut(), 0);
                if v.Value.is_null() {
                    return Err(last("MapViewOfFile3"));
                }
                *p = v.Value.cast();
            }
            Ok(Views { section, a: at[0], b: at[1] })
        }
    }
}

impl Drop for Views {
    fn drop(&mut self) {
        unsafe {
            for p in [self.a, self.b] {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: p.cast() });
            }
            CloseHandle(self.section);
        }
    }
}

/// One section of `len` bytes mapped once (a title physical-page allocation as the HLE backs it).
pub struct Section {
    handle: HANDLE,
    pub p: *mut u8,
}

impl Section {
    pub fn new(len: usize) -> R<Section> {
        unsafe {
            let handle =
                CreateFileMappingW(INVALID_HANDLE_VALUE, null(), PAGE_READWRITE, (len as u64 >> 32) as u32, len as u32, null());
            if handle.is_null() {
                return Err(last("CreateFileMappingW"));
            }
            let v = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, len);
            if v.Value.is_null() {
                CloseHandle(handle);
                return Err(last("MapViewOfFile"));
            }
            Ok(Section { handle, p: v.Value.cast() })
        }
    }

    /// Writes one word per 4 KiB page, so every page is backed.
    pub fn touch(&self, len: usize) {
        for off in (0..len).step_by(4096) {
            wr(self.p, off, 0);
        }
    }
}

impl Drop for Section {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.p.cast() });
            CloseHandle(self.handle);
        }
    }
}

/// Free physical memory in bytes.
pub fn free_ram() -> u64 {
    let mut s: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    s.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut s) } == 0 {
        return 0;
    }
    s.ullAvailPhys
}

/// Plain committed memory (what a title heap is when no section backs it).
pub struct Plain(pub *mut u8);

impl Plain {
    pub fn new(len: usize) -> R<Plain> {
        let p = unsafe { VirtualAlloc(null(), len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
        if p.is_null() {
            return Err(last("VirtualAlloc"));
        }
        Ok(Plain(p.cast()))
    }
}

impl Drop for Plain {
    fn drop(&mut self) {
        unsafe { VirtualFree(self.0.cast(), 0, MEM_RELEASE) };
    }
}

pub fn rd(p: *const u8, off: usize) -> u32 {
    unsafe { (p.add(off) as *const u32).read_volatile() }
}

pub fn wr(p: *mut u8, off: usize, v: u32) {
    unsafe { (p.add(off) as *mut u32).write_volatile(v) }
}
