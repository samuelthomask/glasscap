//! What setup does to the computer. No window code here.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows::core::{Interface, GUID, HSTRING, PCWSTR};
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_LocalAppData, FOLDERID_Programs, FOLDERID_RoamingAppData,
    FileOpenDialog, IFileOpenDialog, IShellLinkW, SHGetKnownFolderPath, ShellLink,
    FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, KF_FLAG_DEFAULT, SIGDN_FILESYSPATH,
};
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, Sleep, CREATE_NO_WINDOW,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowThreadProcessId, PostMessageW, WM_APP,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
/// Versions 1.0 and 1.1 were installed with Inno Setup under this id.
const OLD_ID: &str = "{7B1D3C52-8E4A-4F0B-9C27-5A6E1D9F4B83}";

const FILES: [(&str, &[u8]); 5] = [
    ("glasscap.exe", include_bytes!(concat!(env!("GLASSCAP_PAYLOAD"), "/glasscap.exe"))),
    (
        "glasscap_hook.dll",
        include_bytes!(concat!(env!("GLASSCAP_PAYLOAD"), "/glasscap_hook.dll")),
    ),
    ("LICENSE.txt", include_bytes!("../../../LICENSE")),
    ("THIRD-PARTY.md", include_bytes!("../../../THIRD-PARTY.md")),
    ("README.md", include_bytes!("../../../README.md")),
];
const UNINSTALLER: &str = "uninstall.exe";

#[derive(Debug)]
pub enum Error {
    /// glasscap or a game it limits still has a file loaded.
    InUse,
    Failed(String),
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Failed(e.to_string())
    }
}

#[derive(Clone, Copy)]
pub struct Options {
    pub start_menu: bool,
    pub desktop: bool,
    /// Off for tests: no shortcuts and nothing in the registry.
    pub register: bool,
}

pub fn required_bytes() -> usize {
    let own = std::env::current_exe()
        .and_then(std::fs::metadata)
        .map_or(0, |m| m.len() as usize);
    FILES.iter().map(|f| f.1.len()).sum::<usize>() + own
}

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

fn from_wide(s: &[u16]) -> OsString {
    OsString::from_wide(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())])
}

fn known(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = PathBuf::from(OsString::from_wide(p.as_wide()));
        CoTaskMemFree(Some(p.0.cast()));
        Some(path)
    }
}

pub fn desktop_link() -> Option<PathBuf> {
    Some(known(&FOLDERID_Desktop)?.join("glasscap.lnk"))
}

fn start_link() -> Option<PathBuf> {
    Some(known(&FOLDERID_Programs)?.join("glasscap.lnk"))
}

fn same_path(a: &Path, b: &Path) -> bool {
    let key = |p: &Path| {
        p.to_string_lossy().trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase()
    };
    key(a) == key(b)
}

fn named_glasscap(dir: &Path) -> bool {
    dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("glasscap"))
}

/// Setup always installs into a folder of its own, because the uninstaller
/// removes that folder.
pub fn normalize(dir: &Path) -> PathBuf {
    let dir: PathBuf = dir.components().collect();
    if named_glasscap(&dir) {
        dir
    } else {
        dir.join("glasscap")
    }
}

// ----- registry ---------------------------------------------------------------

fn registry_string(subkey: &str, name: &str) -> Option<OsString> {
    let mut buffer = [0u16; 1024];
    let mut bytes = size_of_val(&buffer) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(subkey).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    (result == 0).then(|| from_wide(&buffer))
}

fn write_uninstall_entry(dir: &Path) -> Result<(), Error> {
    let key_name = format!(r"{UNINSTALL}\glasscap");
    let mut key: HKEY = null_mut();
    let failed = || Error::Failed("registry".into());
    unsafe {
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(&key_name).as_ptr(),
            0,
            null(),
            0,
            KEY_WRITE,
            null(),
            &mut key,
            null_mut(),
        ) != 0
        {
            return Err(failed());
        }
        let text = |name: &str, value: &std::ffi::OsStr| {
            let value = wide(value);
            RegSetValueExW(
                key,
                wide(name).as_ptr(),
                0,
                REG_SZ,
                value.as_ptr().cast(),
                (value.len() * 2) as u32,
            )
        };
        let number = |name: &str, value: u32| {
            RegSetValueExW(key, wide(name).as_ptr(), 0, REG_DWORD, (&raw const value).cast(), 4)
        };
        let uninstall = format!("\"{}\" /uninstall", dir.join(UNINSTALLER).display());
        text("DisplayName", "glasscap".as_ref());
        text("DisplayVersion", VERSION.as_ref());
        text("Publisher", "samuelthomask".as_ref());
        text("URLInfoAbout", "https://github.com/samuelthomask/glasscap".as_ref());
        text("InstallLocation", dir.as_os_str());
        text("DisplayIcon", dir.join("glasscap.exe").as_os_str());
        text("UninstallString", uninstall.as_ref());
        text("QuietUninstallString", format!("{uninstall} /S").as_ref());
        number("NoModify", 1);
        number("NoRepair", 1);
        number("EstimatedSize", (required_bytes() / 1024) as u32);
        RegCloseKey(key);
    }
    Ok(())
}

fn delete_key(subkey: &str) {
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(subkey).as_ptr()) };
}

// ----- shortcuts and the folder dialog ----------------------------------------

fn create_link(path: &Path, target: &Path, dir: &Path) -> windows::core::Result<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(target))?;
        link.SetWorkingDirectory(&HSTRING::from(dir))?;
        link.SetDescription(&HSTRING::from("glasscap"))?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(path), true)
    }
}

fn link_target(path: &Path) -> Option<PathBuf> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        link.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(path), STGM_READ).ok()?;
        let mut buffer = [0u16; 1024];
        link.GetPath(&mut buffer, std::ptr::null_mut(), 0).ok()?;
        let target = from_wide(&buffer);
        (!target.is_empty()).then(|| PathBuf::from(target))
    }
}

pub fn pick_folder(owner: HWND, title: &str) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        dialog.SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        dialog.SetTitle(PCWSTR(wide(title).as_ptr())).ok()?;
        dialog.Show(Some(windows::Win32::Foundation::HWND(owner))).ok()?;
        let path = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let result = PathBuf::from(OsString::from_wide(path.as_wide()));
        CoTaskMemFree(Some(path.0.cast()));
        Some(result)
    }
}

// ----- what is already there --------------------------------------------------

/// Where glasscap is installed now, so an update lands in the same folder.
pub fn installed_dir() -> Option<PathBuf> {
    let from_registry = ["glasscap".to_owned(), format!("{OLD_ID}_is1")]
        .iter()
        .find_map(|id| registry_string(&format!(r"{UNINSTALL}\{id}"), "InstallLocation"))
        .map(PathBuf::from);
    from_registry
        .or_else(|| link_target(&start_link()?)?.parent().map(Path::to_owned))
        .map(|dir| dir.components().collect::<PathBuf>())
        .filter(|dir| named_glasscap(dir) && dir.join("glasscap.exe").is_file())
}

pub fn default_dir() -> PathBuf {
    installed_dir().unwrap_or_else(|| {
        known(&FOLDERID_LocalAppData)
            .unwrap_or_default()
            .join(r"Programs\glasscap")
    })
}

/// A folder the uninstaller may delete from.
pub fn is_installation(dir: &Path) -> bool {
    named_glasscap(dir) && dir.join(UNINSTALLER).is_file()
}

// ----- install and uninstall --------------------------------------------------

/// Asks a glasscap running from `dir` to exit. A window hidden next to the
/// clock keeps its exe loaded.
fn quit_running(dir: &Path) {
    let class = wide("glasscap");
    let mut window = null_mut();
    let mut asked = false;
    unsafe {
        loop {
            window = FindWindowExW(null_mut(), window, class.as_ptr(), null());
            if window.is_null() {
                break;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(window, &mut pid);
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                continue;
            }
            let mut buffer = [0u16; 1024];
            let mut len = buffer.len() as u32;
            let ok = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut len);
            CloseHandle(process);
            let image = PathBuf::from(from_wide(&buffer));
            if ok != 0 && image.parent().is_some_and(|p| same_path(p, dir)) {
                // See WM_QUIT_APP in the app's window.rs.
                PostMessageW(window, WM_APP + 3, 0, 0);
                asked = true;
            }
        }
        if asked {
            Sleep(1500);
        }
    }
}

/// A loaded exe or DLL cannot be opened for writing.
fn locked(path: &Path) -> bool {
    path.is_file() && std::fs::OpenOptions::new().write(true).share_mode(0).open(path).is_err()
}

fn check_free(dir: &Path) -> Result<(), Error> {
    quit_running(dir);
    let busy = ["glasscap.exe", "glasscap_hook.dll"]
        .iter()
        .any(|name| locked(&dir.join(name)));
    if busy {
        Err(Error::InUse)
    } else {
        Ok(())
    }
}

/// Removes the uninstaller and the entry left by version 1.0 or 1.1.
fn remove_old_setup(dir: &Path) {
    let mark = OLD_ID.as_bytes();
    let ours = std::fs::read(dir.join("unins000.dat"))
        .is_ok_and(|data| data.windows(mark.len()).take(4096).any(|w| w == mark));
    if ours {
        for name in ["unins000.exe", "unins000.dat", "unins000.msg"] {
            let _ = std::fs::remove_file(dir.join(name));
        }
    }
    let key = format!(r"{UNINSTALL}\{OLD_ID}_is1");
    let there = registry_string(&key, "InstallLocation")
        .is_some_and(|old| same_path(Path::new(&old), dir));
    if there {
        delete_key(&key);
    }
}

pub fn install(dir: &Path, options: Options) -> Result<(), Error> {
    if FILES.iter().any(|f| f.1.is_empty()) {
        return Err(Error::Failed("this setup was built without the programs".into()));
    }
    check_free(dir)?;
    std::fs::create_dir_all(dir)?;
    for (name, data) in FILES {
        std::fs::write(dir.join(name), data)?;
    }
    // The uninstaller is this program.
    let own = std::env::current_exe()?;
    let uninstaller = dir.join(UNINSTALLER);
    if !same_path(&own, &uninstaller) {
        std::fs::copy(own, uninstaller)?;
    }
    if !options.register {
        return Ok(());
    }
    let exe = dir.join("glasscap.exe");
    for (wanted, link) in [(options.start_menu, start_link()), (options.desktop, desktop_link())] {
        if let (true, Some(link)) = (wanted, link) {
            create_link(&link, &exe, dir).map_err(|e| Error::Failed(e.message()))?;
        }
    }
    write_uninstall_entry(dir)?;
    remove_old_setup(dir);
    Ok(())
}

pub fn uninstall(dir: &Path, delete_settings: bool, register: bool) -> Result<(), Error> {
    if !is_installation(dir) {
        return Err(Error::Failed(format!("not a glasscap folder: {}", dir.display())));
    }
    check_free(dir)?;
    // Only the files setup put there; anything else stays.
    for (name, _) in FILES {
        match std::fs::remove_file(dir.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    if register {
        let exe = dir.join("glasscap.exe");
        for link in [start_link(), desktop_link()].into_iter().flatten() {
            // Leave a shortcut to another copy alone.
            if link_target(&link).is_some_and(|target| same_path(&target, &exe)) {
                let _ = std::fs::remove_file(link);
            }
        }
        let key = format!(r"{UNINSTALL}\glasscap");
        if registry_string(&key, "InstallLocation")
            .is_some_and(|there| same_path(Path::new(&there), dir))
        {
            delete_key(&key);
        }
    }
    if delete_settings {
        if let Some(data) = known(&FOLDERID_RoamingAppData) {
            let folder = data.join("glasscap");
            let _ = std::fs::remove_file(folder.join("settings.txt"));
            let _ = std::fs::remove_file(folder.join("update.txt"));
            let _ = std::fs::remove_dir(folder);
        }
    }
    Ok(())
}

/// The uninstaller cannot delete itself while it runs: leave that to a command
/// that waits a moment. `rmdir` without `/s` removes only an empty folder.
pub fn remove_uninstaller(dir: &Path) {
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let cmd = Path::new(&system).join(r"System32\cmd.exe");
    let (file, folder) = (dir.join(UNINSTALLER), dir.display());
    let _ = std::process::Command::new(cmd)
        .raw_arg(format!(
            "/d /c \"ping -n 3 127.0.0.1 >nul & del /f /q \"{}\" & rmdir \"{folder}\"\"",
            file.display()
        ))
        .current_dir(std::env::temp_dir())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}
