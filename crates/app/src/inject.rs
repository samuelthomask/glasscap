//! Process lookup and loading the hook DLL into a running process.

use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use glasscap_common::{has_old_hook, Mapping, HOOK_DLL_NAME, STATUS_FAILED, STATUS_HOOKED, STATUS_LOADING};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use windows_sys::Win32::System::SystemInformation::IMAGE_FILE_MACHINE_UNKNOWN;
use windows_sys::Win32::System::Threading::{
    CreateRemoteThread, IsWow64Process2, OpenProcess, WaitForSingleObject,
    PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_READ,
    PROCESS_VM_WRITE,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug)]
pub enum Error {
    MissingDll,
    AccessDenied,
    NotX64,
    Probe,
    Inject,
    Hook,
    OldHook,
}

impl Error {
    pub fn message(&self, czech: bool) -> &'static str {
        let (cs, en) = match self {
            Error::MissingDll => (
                "Chybí glasscap_hook.dll (antivirus?)",
                "glasscap_hook.dll is missing (antivirus?)",
            ),
            Error::AccessDenied => (
                "Přístup odepřen – spusťte jako správce",
                "Access denied - run as administrator",
            ),
            Error::NotX64 => ("32bitové hry nejsou podporované", "32-bit games are not supported"),
            Error::Probe => ("Nepodařilo se najít DXGI Present", "Could not locate DXGI Present"),
            Error::Inject => (
                "Vložení DLL selhalo (antivirus?)",
                "Injecting the DLL failed (antivirus?)",
            ),
            Error::Hook => (
                "Hook selhal – restartujte hru",
                "Hooking failed - restart the game",
            ),
            Error::OldHook => (
                "Restartujte hru (běží v ní starší verze)",
                "Restart the game (it runs an older version)",
            ),
        };
        if czech {
            cs
        } else {
            en
        }
    }
}

struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

pub fn pids_by_name(name: &str) -> Vec<u32> {
    let mut pids = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return pids;
        }
        let snapshot = Owned(snapshot);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot.0, &mut entry);
        while more != 0 {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            if String::from_utf16_lossy(&entry.szExeFile[..len]).eq_ignore_ascii_case(name) {
                pids.push(entry.th32ProcessID);
            }
            more = Process32NextW(snapshot.0, &mut entry);
        }
    }
    pids
}

/// Sets the limit for process `pid` (`fps_milli` = 0 turns it off), injecting
/// the hook first if the process does not have it yet.
pub fn apply(pid: u32, fps_milli: u32) -> Result<(), Error> {
    if has_old_hook(pid) {
        return Err(Error::OldHook);
    }
    if fps_milli == 0 {
        // Nothing to do for a process that was never hooked.
        if let Some(mapping) = Mapping::open(pid) {
            mapping.shared().fps_milli.store(0, Ordering::Release);
        }
        return Ok(());
    }

    let mapping = Mapping::create(pid).ok_or(Error::Inject)?;
    let shared = mapping.shared();
    shared.fps_milli.store(fps_milli, Ordering::Release);
    match shared.status.load(Ordering::Acquire) {
        STATUS_HOOKED => return Ok(()),
        STATUS_FAILED => return Err(Error::Hook),
        _ => {}
    }

    let exe = std::env::current_exe().map_err(|_| Error::Inject)?;
    let dll = exe.with_file_name(HOOK_DLL_NAME);
    if !dll.is_file() {
        return Err(Error::MissingDll);
    }

    let probed = std::process::Command::new(&exe)
        .args(["--probe", &pid.to_string()])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success());
    if !probed {
        return Err(Error::Probe);
    }

    let path: Vec<u16> = dll.as_os_str().encode_wide().chain([0]).collect();
    unsafe { load_library_in(pid, &path)? };

    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        match shared.status.load(Ordering::Acquire) {
            STATUS_LOADING => std::thread::sleep(Duration::from_millis(10)),
            STATUS_HOOKED => return Ok(()),
            _ => return Err(Error::Hook),
        }
    }
    Err(Error::Inject)
}

/// Runs `LoadLibraryW(path)` on a new thread of the target process.
unsafe fn load_library_in(pid: u32, path: &[u16]) -> Result<(), Error> {
    let process = OpenProcess(
        PROCESS_CREATE_THREAD
            | PROCESS_QUERY_INFORMATION
            | PROCESS_VM_OPERATION
            | PROCESS_VM_WRITE
            | PROCESS_VM_READ,
        0,
        pid,
    );
    if process.is_null() {
        return Err(Error::AccessDenied);
    }
    let process = Owned(process);

    let (mut machine, mut native) = (0, 0);
    if IsWow64Process2(process.0, &mut machine, &mut native) != 0
        && machine != IMAGE_FILE_MACHINE_UNKNOWN
    {
        return Err(Error::NotX64);
    }

    let kernel32: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
    // kernel32 is mapped at the same address in every process of the same bitness.
    let load_library = GetProcAddress(GetModuleHandleW(kernel32.as_ptr()), c"LoadLibraryW".as_ptr().cast())
        .ok_or(Error::Inject)?;

    let bytes = size_of_val(path);
    let remote = VirtualAllocEx(process.0, null(), bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if remote.is_null() {
        return Err(Error::Inject);
    }
    if WriteProcessMemory(process.0, remote, path.as_ptr().cast(), bytes, null_mut()) == 0 {
        VirtualFreeEx(process.0, remote, 0, MEM_RELEASE);
        return Err(Error::Inject);
    }

    let start: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32 =
        std::mem::transmute(load_library);
    let thread = CreateRemoteThread(process.0, null(), 0, Some(start), remote, 0, null_mut());
    if thread.is_null() {
        VirtualFreeEx(process.0, remote, 0, MEM_RELEASE);
        return Err(Error::Inject);
    }
    let thread = Owned(thread);
    // Only free the path once the thread is certainly done reading it.
    if WaitForSingleObject(thread.0, 10_000) == WAIT_OBJECT_0 {
        VirtualFreeEx(process.0, remote, 0, MEM_RELEASE);
    }
    Ok(())
}
