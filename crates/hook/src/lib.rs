//! DLL loaded into the target process. Detours the DXGI present functions and
//! delays each present until the frame is due.

mod limiter;

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Mutex, OnceLock};

use glasscap_common::{Mapping, Shared, HISTORY, STATUS_FAILED, STATUS_HOOKED};
use limiter::Limiter;
use minhook::MinHook;
use windows_sys::Win32::Foundation::{CloseHandle, HINSTANCE};
use windows_sys::Win32::System::LibraryLoader::{
    DisableThreadLibraryCalls, GetModuleHandleExW, LoadLibraryW,
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows_sys::Win32::System::Threading::{CreateThread, GetCurrentProcessId};

type PresentFn = unsafe extern "system" fn(*mut c_void, u32, u32) -> i32;
type Present1Fn = unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void) -> i32;

/// Present call that only checks occlusion and shows nothing.
const DXGI_PRESENT_TEST: u32 = 0x1;

static PRESENT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PRESENT1: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SHARED: OnceLock<SharedRef> = OnceLock::new();
static LIMITER: Mutex<Option<Limiter>> = Mutex::new(None);
static CHAINS: [AtomicPtr<c_void>; 4] = [const { AtomicPtr::new(std::ptr::null_mut()) }; 4];

struct SharedRef(Mapping);
// `Shared` consists of atomics only and the mapping is never unmapped.
unsafe impl Send for SharedRef {}
unsafe impl Sync for SharedRef {}

thread_local! {
    /// dxgi may implement one present function with the other; limit only the outer call.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

fn on_present(chain: *mut c_void, flags: u32, original: impl FnOnce() -> i32) -> i32 {
    let outer = DEPTH.get() == 0;
    DEPTH.set(DEPTH.get() + 1);
    if outer && flags & DXGI_PRESENT_TEST == 0 {
        if let Some(shared) = SHARED.get().map(|s| s.0.shared()) {
            count_chain(shared, chain);
            limit(shared);
        }
    }
    let result = original();
    DEPTH.set(DEPTH.get() - 1);
    result
}

fn count_chain(shared: &Shared, chain: *mut c_void) {
    for (i, slot) in CHAINS.iter().enumerate() {
        match slot.compare_exchange(
            std::ptr::null_mut(),
            chain,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return shared.chains.store(i as u32 + 1, Ordering::Relaxed),
            Err(seen) if seen == chain => return,
            Err(_) => {}
        }
    }
}

fn limit(shared: &Shared) {
    // A second thread presenting at the same time is not queued behind the wait.
    if let Ok(mut limiter) = LIMITER.try_lock() {
        let limiter = limiter.get_or_insert_with(Limiter::new);
        limiter.wait(shared.fps_milli.load(Ordering::Relaxed));
        // Only this thread writes while the lock is held.
        let frame = shared.frames.load(Ordering::Relaxed);
        shared
            .qpc_freq
            .store(limiter.frequency() as u64, Ordering::Relaxed);
        shared.times[frame as usize % HISTORY].store(limiter::now() as u64, Ordering::Relaxed);
        shared.frames.store(frame + 1, Ordering::Release);
    }
}

unsafe extern "system" fn present_detour(this: *mut c_void, sync: u32, flags: u32) -> i32 {
    let original: PresentFn = std::mem::transmute(PRESENT.load(Ordering::Acquire));
    on_present(this, flags, || original(this, sync, flags))
}

unsafe extern "system" fn present1_detour(
    this: *mut c_void,
    sync: u32,
    flags: u32,
    params: *const c_void,
) -> i32 {
    let original: Present1Fn = std::mem::transmute(PRESENT1.load(Ordering::Acquire));
    on_present(this, flags, || original(this, sync, flags, params))
}

/// Loads the system dxgi.dll by full path, so a proxy DLL in the game folder
/// cannot shift the offsets measured by the app.
unsafe fn system_dxgi() -> *mut u8 {
    let mut path = [0u16; 300];
    let len = GetSystemDirectoryW(path.as_mut_ptr(), 260) as usize;
    if len == 0 || len >= 260 {
        return std::ptr::null_mut();
    }
    for (dst, src) in path[len..].iter_mut().zip("\\dxgi.dll\0".encode_utf16()) {
        *dst = src;
    }
    LoadLibraryW(path.as_ptr()) as *mut u8
}

unsafe fn hook(base: *mut u8, rva: u32, detour: *mut c_void, original: &AtomicPtr<c_void>) -> bool {
    let target = base.add(rva as usize) as *mut c_void;
    match MinHook::create_hook(target, detour) {
        Ok(trampoline) => {
            // Stored before the hook is enabled, so the detour always sees it.
            original.store(trampoline, Ordering::Release);
            MinHook::enable_hook(target).is_ok()
        }
        Err(_) => false,
    }
}

unsafe extern "system" fn install(_: *mut c_void) -> u32 {
    let Some(mapping) = Mapping::open(GetCurrentProcessId()) else {
        return 1;
    };
    let shared = SHARED.get_or_init(|| SharedRef(mapping)).0.shared();

    let base = system_dxgi();
    let present_rva = shared.present_rva.load(Ordering::Acquire);
    let present1_rva = shared.present1_rva.load(Ordering::Acquire);
    let mut ok = !base.is_null() && present_rva != 0;
    if ok {
        ok = hook(base, present_rva, present_detour as *mut c_void, &PRESENT);
    }
    if ok && present1_rva != 0 {
        ok = hook(base, present1_rva, present1_detour as *mut c_void, &PRESENT1);
    }
    shared
        .status
        .store(if ok { STATUS_HOOKED } else { STATUS_FAILED }, Ordering::Release);
    0
}

/// # Safety
/// Called by the Windows loader.
#[no_mangle]
pub unsafe extern "system" fn DllMain(module: HINSTANCE, reason: u32, _: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        DisableThreadLibraryCalls(module);
        // The detours must stay valid for the life of the process: never unload.
        let mut pinned = std::ptr::null_mut();
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
            DllMain as *const u16,
            &mut pinned,
        );
        // Hooking is not safe under the loader lock, so do it on a new thread.
        let thread = CreateThread(
            std::ptr::null(),
            0,
            Some(install),
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
        );
        if !thread.is_null() {
            CloseHandle(thread);
        }
    }
    1
}
