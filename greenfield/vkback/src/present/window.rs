//! The window frames are presented into. Linux (vkback as a Wine unix library): a child X window of
//! Wine's whole window for the title, on our own xcb connection (xcb.rs), following its size.
//! Windows (vkback in process, docs/win10/PHASE1.md WP4): the title's HWND itself.

use ash::vk;

/// What happened to the game window since the last look.
#[derive(Default)]
pub struct Seen {
    /// Its new client size, if it changed.
    pub size: Option<(u32, u32)>,
    pub destroyed: bool,
    /// Shown (true) or minimised (false), if it changed.
    pub mapped: Option<bool>,
    /// Window-system errors on our connection, by (request, code) (X only).
    pub errors: Vec<(u8, u8)>,
}

#[cfg(unix)]
pub use unix::Window;
#[cfg(windows)]
pub use windows::Window;

#[cfg(unix)]
mod unix {
    use super::{vk, Seen};
    use crate::present::xcb;

    pub struct Window {
        x: &'static xcb::Xcb,
        conn: *mut xcb::Conn,
        parent: u32,
        child: u32,
    }

    impl Window {
        /// Our child in the game window `parent` (an X window id); with the game window's size.
        pub fn open(parent: u64, log: &mut dyn FnMut(&str)) -> Result<(Window, u32, u32), String> {
            let x = xcb::Xcb::load()?;
            let parent32 = u32::try_from(parent).map_err(|_| format!("{parent:#x} is no X window id"))?;
            unsafe {
                // DISPLAY is Wine's own (the process's environment): the same server as the window.
                let conn = (x.connect)(std::ptr::null(), std::ptr::null_mut());
                if (x.has_error)(conn) != 0 {
                    (x.disconnect)(conn);
                    return Err("xcb_connect failed (DISPLAY?)".into());
                }
                let (w, h) = match x.size(conn, parent32) {
                    Ok(s) => s,
                    Err(code) => {
                        (x.disconnect)(conn);
                        return Err(format!("the game window cannot be read (X error {code})"));
                    }
                };
                // Size changes and unmaps (minimise) of the game window come to us as events.
                x.watch(conn, parent32);
                let child = x.child(conn, parent32, w, h);
                (x.map_window)(conn, child);
                (x.flush)(conn);
                log(&format!("vkback live: presenting into the game window {parent:#x} ({w}x{h}) through our child window {child:#x}"));
                Ok((Window { x, conn, parent: parent32, child }, w, h))
            }
        }

        pub unsafe fn surface(&self, entry: &ash::Entry, instance: &ash::Instance) -> Result<vk::SurfaceKHR, String> {
            let xs = ash::khr::xcb_surface::Instance::new(entry, instance);
            unsafe { xs.create_xcb_surface(&vk::XcbSurfaceCreateInfoKHR::default().connection(self.conn.cast()).window(self.child), None) }
                .map_err(|e| format!("xcb surface: {e}"))
        }

        pub fn drain(&mut self) -> Seen {
            let s = xcb::drain(self.x, self.conn, self.parent);
            Seen { size: s.size, destroyed: s.destroyed, mapped: s.mapped, errors: s.errors }
        }

        /// Our child follows the game window's new size.
        pub fn resize(&mut self, w: u32, h: u32) {
            self.x.resize(self.conn, self.child, w, h);
            // A round trip, so the server has applied the size before the swapchain is made for it.
            let _ = self.x.size(self.conn, self.child);
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            // Gone already if the game window was destroyed (an error event nobody reads then).
            unsafe {
                (self.x.destroy_window)(self.conn, self.child);
                (self.x.flush)(self.conn);
                (self.x.disconnect)(self.conn);
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::{vk, Seen};
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, IsIconic, IsWindow};

    pub struct Window {
        hwnd: HWND,
        size: (u32, u32),
        mapped: bool,
    }

    fn client_size(hwnd: HWND) -> Option<(u32, u32)> {
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: an out-parameter; a stale HWND only fails.
        (unsafe { GetClientRect(hwnd, &mut r) } != 0).then(|| ((r.right - r.left).max(0) as u32, (r.bottom - r.top).max(0) as u32))
    }

    impl Window {
        /// The title's window `parent` (its HWND).
        pub fn open(parent: u64, log: &mut dyn FnMut(&str)) -> Result<(Window, u32, u32), String> {
            let hwnd = parent as HWND;
            // SAFETY: IsWindow takes any value.
            if parent == 0 || unsafe { IsWindow(hwnd) } == 0 {
                return Err(format!("{parent:#x} is no window"));
            }
            let (w, h) = client_size(hwnd).ok_or_else(|| format!("the game window {parent:#x} cannot be read"))?;
            log(&format!("vkback live: presenting into the game window {parent:#x} ({w}x{h})"));
            // SAFETY: as above.
            let mapped = unsafe { IsIconic(hwnd) } == 0;
            Ok((Window { hwnd, size: (w, h), mapped }, w, h))
        }

        pub unsafe fn surface(&self, entry: &ash::Entry, instance: &ash::Instance) -> Result<vk::SurfaceKHR, String> {
            let ws = ash::khr::win32_surface::Instance::new(entry, instance);
            // SAFETY: our own module's handle.
            let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
            let ci = vk::Win32SurfaceCreateInfoKHR::default().hinstance(hinstance as vk::HINSTANCE).hwnd(self.hwnd as vk::HWND);
            unsafe { ws.create_win32_surface(&ci, None) }.map_err(|e| format!("win32 surface: {e}"))
        }

        /// Polled: no messages of the title's window come to us.
        pub fn drain(&mut self) -> Seen {
            let mut s = Seen::default();
            // SAFETY: IsWindow / IsIconic take any value.
            if unsafe { IsWindow(self.hwnd) } == 0 {
                s.destroyed = true;
                return s;
            }
            let mapped = unsafe { IsIconic(self.hwnd) } == 0;
            if mapped != self.mapped {
                self.mapped = mapped;
                s.mapped = Some(mapped);
            }
            if let Some(sz) = client_size(self.hwnd).filter(|&sz| sz != self.size && sz.0 != 0 && sz.1 != 0) {
                self.size = sz;
                s.size = Some(sz);
            }
            s
        }

        /// The surface is the title's window itself: nothing follows.
        pub fn resize(&mut self, _w: u32, _h: u32) {}
    }
}
