//! Finds `IDXGISwapChain::Present` and `Present1` by creating a throwaway swap
//! chain and reading its vtable. Runs in a separate short lived process so the
//! window never loads Direct3D (and its memory cost).
//!
//! The results are offsets inside the system dxgi.dll, valid for any process on
//! the same machine that loads that file.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;

use glasscap_common::Mapping;
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{HMODULE, HWND};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleExW, GetModuleHandleW, GetProcAddress, LoadLibraryExW,
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};

/// `DXGI_SWAP_CHAIN_DESC`, declared here because windows-sys has no DXGI types.
#[repr(C)]
struct SwapChainDesc {
    // DXGI_MODE_DESC
    width: u32,
    height: u32,
    refresh_numerator: u32,
    refresh_denominator: u32,
    format: u32,
    scanline_ordering: u32,
    scaling: u32,
    // DXGI_SAMPLE_DESC
    sample_count: u32,
    sample_quality: u32,
    buffer_usage: u32,
    buffer_count: u32,
    output_window: HWND,
    windowed: i32,
    swap_effect: u32,
    flags: u32,
}

const DXGI_FORMAT_R8G8B8A8_UNORM: u32 = 28;
const DXGI_USAGE_RENDER_TARGET_OUTPUT: u32 = 0x20;

type CreateFn = unsafe extern "system" fn(
    *mut c_void,                 // adapter
    i32,                         // driver type
    HMODULE,                     // software
    u32,                         // flags
    *const i32,                  // feature levels
    u32,                         // feature level count
    u32,                         // SDK version
    *const SwapChainDesc,        // swap chain desc
    *mut *mut c_void,            // swap chain
    *mut *mut c_void,            // device
    *mut i32,                    // feature level
    *mut *mut c_void,            // context
) -> i32;

type QueryInterfaceFn =
    unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;
type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;

const D3D_DRIVER_TYPE_HARDWARE: i32 = 1;
const D3D_DRIVER_TYPE_WARP: i32 = 5;
const D3D11_SDK_VERSION: u32 = 7;
const IID_IDXGISWAPCHAIN1: GUID = GUID::from_u128(0x790a45f7_0d42_4876_983a_0a55cfe6f4aa);
const VTABLE_PRESENT: usize = 8;
const VTABLE_PRESENT1: usize = 22;

unsafe fn method(object: *mut c_void, index: usize) -> *const c_void {
    *(*(object as *const *const *const c_void)).add(index)
}

unsafe fn release(object: *mut c_void) {
    if !object.is_null() {
        let f: ReleaseFn = std::mem::transmute(method(object, 2));
        f(object);
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Offset of `address` inside dxgi.dll, if it points into that module.
unsafe fn dxgi_offset(address: *const c_void) -> Option<u32> {
    let dxgi = GetModuleHandleW(wide("dxgi.dll").as_ptr());
    let mut owner: HMODULE = null_mut();
    let found = GetModuleHandleExW(
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        address as *const u16,
        &mut owner,
    ) != 0;
    (found && !dxgi.is_null() && owner == dxgi).then(|| (address as usize - dxgi as usize) as u32)
}

unsafe fn offsets() -> Option<(u32, u32)> {
    let d3d11 = LoadLibraryExW(wide("d3d11.dll").as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
    if d3d11.is_null() {
        return None;
    }
    let create: CreateFn = std::mem::transmute(GetProcAddress(
        d3d11,
        c"D3D11CreateDeviceAndSwapChain".as_ptr().cast(),
    )?);

    let window = CreateWindowExW(
        0,
        wide("STATIC").as_ptr(),
        null(),
        WS_POPUP,
        0,
        0,
        8,
        8,
        null_mut(),
        null_mut(),
        null_mut(),
        null(),
    );
    let desc = SwapChainDesc {
        width: 8,
        height: 8,
        refresh_numerator: 0,
        refresh_denominator: 0,
        format: DXGI_FORMAT_R8G8B8A8_UNORM,
        scanline_ordering: 0,
        scaling: 0,
        sample_count: 1,
        sample_quality: 0,
        buffer_usage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        buffer_count: 1,
        output_window: window,
        windowed: 1,
        swap_effect: 0,
        flags: 0,
    };

    let mut result = None;
    // WARP first: it needs no GPU driver, and the swap chain code is the same.
    for driver in [D3D_DRIVER_TYPE_WARP, D3D_DRIVER_TYPE_HARDWARE] {
        let (mut chain, mut device, mut context) = (null_mut(), null_mut(), null_mut());
        let hr = create(
            null_mut(),
            driver,
            null_mut(),
            0,
            null(),
            0,
            D3D11_SDK_VERSION,
            &desc,
            &mut chain,
            &mut device,
            null_mut(),
            &mut context,
        );
        if hr >= 0 && !chain.is_null() {
            let present = dxgi_offset(method(chain, VTABLE_PRESENT));
            let mut chain1 = null_mut();
            let query: QueryInterfaceFn = std::mem::transmute(method(chain, 0));
            let mut present1 = 0;
            if query(chain, &IID_IDXGISWAPCHAIN1, &mut chain1) >= 0 && !chain1.is_null() {
                present1 = dxgi_offset(method(chain1, VTABLE_PRESENT1)).unwrap_or(0);
                release(chain1);
            }
            result = present.map(|p| (p, present1));
        }
        release(chain);
        release(context);
        release(device);
        if result.is_some() {
            break;
        }
    }
    DestroyWindow(window);
    result
}

/// Writes the offsets into the mapping of process `pid`.
pub fn run(pid: u32) -> bool {
    let Some(mapping) = Mapping::open(pid) else {
        return false;
    };
    let Some((present, present1)) = (unsafe { offsets() }) else {
        return false;
    };
    mapping.shared().present1_rva.store(present1, Ordering::Release);
    mapping.shared().present_rva.store(present, Ordering::Release);
    true
}
