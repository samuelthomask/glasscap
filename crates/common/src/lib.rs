//! State shared between the app and the hook DLL through a named file mapping,
//! one mapping per target process.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};

pub const HOOK_DLL_NAME: &str = "glasscap_hook.dll";

pub const STATUS_LOADING: u32 = 0;
pub const STATUS_HOOKED: u32 = 1;
pub const STATUS_FAILED: u32 = 2;

/// Number of present timestamps kept for the frame time graph.
pub const HISTORY: usize = 512;

/// All fields are atomics: both processes access them without further locking.
/// A fresh mapping is zero filled, which means "no limit, not hooked yet".
#[repr(C)]
pub struct Shared {
    /// Target frame rate in 1/1000 FPS. 0 disables the limiter.
    pub fps_milli: AtomicU32,
    /// One of the `STATUS_*` values, written by the hook.
    pub status: AtomicU32,
    /// Offsets of `IDXGISwapChain::Present` / `Present1` inside the system dxgi.dll.
    pub present_rva: AtomicU32,
    pub present1_rva: AtomicU32,
    /// Number of frames presented, written by the hook.
    pub frames: AtomicU64,
    /// QueryPerformanceFrequency, so timestamps can be converted to time.
    pub qpc_freq: AtomicU64,
    /// Number of distinct swap chains seen presenting (diagnostic, counts up to 4).
    pub chains: AtomicU32,
    /// QueryPerformanceCounter of frame `n` at index `n % HISTORY`, taken after the wait.
    pub times: [AtomicU64; HISTORY],
}

pub struct Mapping {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

fn name(pid: u32) -> Vec<u16> {
    format!("Local\\glasscap-v2-{pid}\0").encode_utf16().collect()
}

/// True if the process still has the hook of an earlier, incompatible version.
pub fn has_old_hook(pid: u32) -> bool {
    let name: Vec<u16> = format!("Local\\glasscap-v1-{pid}\0")
        .encode_utf16()
        .collect();
    let handle = unsafe { OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, name.as_ptr()) };
    if handle.is_null() {
        return false;
    }
    unsafe { CloseHandle(handle) };
    true
}

impl Mapping {
    /// Creates the mapping, or opens it if it already exists.
    pub fn create(pid: u32) -> Option<Mapping> {
        let name = name(pid);
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                size_of::<Shared>() as u32,
                name.as_ptr(),
            )
        };
        Self::map(handle)
    }

    /// Opens an existing mapping only.
    pub fn open(pid: u32) -> Option<Mapping> {
        let name = name(pid);
        let handle = unsafe { OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, name.as_ptr()) };
        Self::map(handle)
    }

    fn map(handle: HANDLE) -> Option<Mapping> {
        if handle.is_null() {
            return None;
        }
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, size_of::<Shared>()) };
        if view.Value.is_null() {
            unsafe { CloseHandle(handle) };
            return None;
        }
        Some(Mapping { handle, view })
    }

    pub fn shared(&self) -> &Shared {
        // The view is page aligned, large enough, and lives as long as `self`.
        unsafe { &*(self.view.Value as *const Shared) }
    }

    pub fn fps_milli(&self) -> u32 {
        self.shared().fps_milli.load(Ordering::Relaxed)
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(self.view);
            CloseHandle(self.handle);
        }
    }
}
