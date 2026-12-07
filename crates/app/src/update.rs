//! Looking for a newer release on GitHub and fetching its setup.
//!
//! The network part runs in short-lived helper processes (`--check-update`,
//! `--download-update`), so the window never loads the HTTP stack and nothing
//! of it stays in memory.

use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const REPOSITORY: &str = "/samuelthomask/glasscap";
pub const PAGE: &str = "https://github.com/samuelthomask/glasscap/releases/latest";
const DAY: u64 = 24 * 60 * 60;
const MOST_BYTES: usize = 32 << 20;

// ----- versions ---------------------------------------------------------------

/// "1.10.2" as numbers. Anything else is refused: the text ends up in paths.
fn parse(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.');
    let mut out = [0; 3];
    for slot in &mut out {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 6 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

pub fn newer(version: &str) -> bool {
    matches!((parse(version), parse(CURRENT)), (Some(a), Some(b)) if a > b)
}

// ----- what is remembered -----------------------------------------------------

/// `%APPDATA%\glasscap\update.txt`: time of the last check and what it found,
/// or "off".
fn memory() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(base).join("glasscap").join("update.txt"))
}

fn recall() -> String {
    memory()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default()
}

fn store(text: &str) {
    if let Some(path) = memory() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, text);
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn enabled() -> bool {
    recall().trim() != "off"
}

pub fn set_enabled(on: bool) {
    store(if on { "" } else { "off" });
}

/// The newer version already known about, and whether it is time to ask again.
pub fn known() -> (Option<String>, bool) {
    if !enabled() {
        return (None, false);
    }
    let text = recall();
    let mut words = text.split_whitespace();
    let then: u64 = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
    let found = words.next().filter(|v| newer(v)).map(str::to_owned);
    // A clock set back must not stop the checks for ever.
    let due = now().abs_diff(then) >= DAY;
    (found, due)
}

pub fn remember(found: Option<&str>) {
    if enabled() {
        store(&format!("{} {}", now(), found.unwrap_or("-")));
    }
}

// ----- this copy --------------------------------------------------------------

fn folder() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_owned)
}

/// Put there by setup (ours, or the one of versions 1.0 and 1.1). A portable
/// copy is not updated in place.
pub fn installed() -> Option<PathBuf> {
    let dir = folder()?;
    let named = dir
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("glasscap"));
    let has = |name: &str| dir.join(name).is_file();
    (named && (has("uninstall.exe") || has("unins000.exe"))).then_some(dir)
}

/// A game that was ever limited keeps the DLL loaded until it exits.
pub fn hook_in_use(dir: &Path) -> bool {
    let dll = dir.join("glasscap_hook.dll");
    dll.is_file()
        && std::fs::OpenOptions::new()
            .write(true)
            .share_mode(0)
            .open(dll)
            .is_err()
}

// ----- helper processes -------------------------------------------------------

/// Runs this program again and returns what it printed, if it succeeded.
fn helper(args: &[&str]) -> Option<String> {
    let output = Command::new(std::env::current_exe().ok()?)
        .args(args)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// `Ok(None)`: up to date. `Err`: could not tell. Blocks.
pub fn check() -> Result<Option<String>, ()> {
    let answer = helper(&["--check-update"]).ok_or(())?;
    Ok(newer(&answer).then_some(answer))
}

/// Downloads and verifies the setup of `version`. Blocks.
pub fn fetch(version: &str) -> Option<PathBuf> {
    let path = PathBuf::from(helper(&["--download-update", version])?);
    path.is_file().then_some(path)
}

/// Starts the setup, which closes this program, replaces it and starts it again.
pub fn run_setup(setup: &Path, dir: &Path) -> bool {
    let mut target = std::ffi::OsString::from("/D=");
    target.push(dir);
    Command::new(setup).arg("/update").arg(target).spawn().is_ok()
}

// ----- inside the helper ------------------------------------------------------

/// `--check-update`: prints the newest released version.
pub fn print_latest() -> bool {
    use std::io::Write;
    match latest() {
        Some(version) => writeln!(std::io::stdout(), "{version}").is_ok(),
        None => false,
    }
}

/// `--download-update <version>`: prints where the verified setup is.
pub fn print_download(version: &str) -> bool {
    use std::io::Write;
    match download(version) {
        Some(path) => writeln!(std::io::stdout(), "{}", path.display()).is_ok(),
        None => false,
    }
}

/// GitHub answers `releases/latest` with a redirect to `releases/tag/v1.2.3`:
/// no API, no JSON.
fn latest() -> Option<String> {
    let reply = get(&format!("{REPOSITORY}/releases/latest"), false)?;
    let location = reply.location?;
    let version = location.rsplit_once("/releases/tag/v")?.1;
    parse(version).map(|_| version.to_owned())
}

fn download(version: &str) -> Option<PathBuf> {
    parse(version)?;
    let name = format!("glasscap-{version}-setup.exe");
    let file = |name: &str| {
        let reply = get(&format!("{REPOSITORY}/releases/download/v{version}/{name}"), true)?;
        (reply.status == 200).then_some(reply.body)
    };
    let sums = String::from_utf8(file("SHA256SUMS.txt")?).ok()?;
    let wanted = sums.lines().find_map(|line| {
        let (sum, of) = line.split_once("  ")?;
        (of.trim() == name).then(|| sum.to_ascii_lowercase())
    })?;
    let setup = file(&name)?;
    // Catches a broken or mixed up download. It is no signature.
    if sha256(&setup)? != wanted {
        return None;
    }
    let dir = std::env::temp_dir().join("glasscap-update");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(name);
    std::fs::write(&path, setup).ok()?;
    Some(path)
}

fn sha256(data: &[u8]) -> Option<String> {
    let mut hash = [0u8; 32];
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            null(),
            0,
            data.as_ptr(),
            u32::try_from(data.len()).ok()?,
            hash.as_mut_ptr(),
            hash.len() as u32,
        )
    };
    (status == 0).then(|| hash.iter().map(|b| format!("{b:02x}")).collect())
}

// ----- HTTP -------------------------------------------------------------------

struct Reply {
    status: u32,
    location: Option<String>,
    body: Vec<u8>,
}

struct Handle(*mut core::ffi::c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn handle(raw: *mut core::ffi::c_void) -> Option<Handle> {
    (!raw.is_null()).then(|| Handle(raw))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// HTTPS to github.com. For tests, `GLASSCAP_UPDATE_PORT` points at a plain
/// HTTP server on this computer instead.
fn server() -> (&'static str, u16, u32) {
    match std::env::var("GLASSCAP_UPDATE_PORT").ok().and_then(|p| p.parse().ok()) {
        Some(port) => ("127.0.0.1", port, 0),
        None => ("github.com", 443, WINHTTP_FLAG_SECURE),
    }
}

fn get(path: &str, follow: bool) -> Option<Reply> {
    let (host, port, flags) = server();
    unsafe {
        let session = handle(WinHttpOpen(
            wide(concat!("glasscap/", env!("CARGO_PKG_VERSION"))).as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 30_000);
        let connection = handle(WinHttpConnect(session.0, wide(host).as_ptr(), port, 0))?;
        let request = handle(WinHttpOpenRequest(
            connection.0,
            wide("GET").as_ptr(),
            wide(path).as_ptr(),
            null(),
            null(),
            null(),
            flags,
        ))?;
        if !follow {
            let off = WINHTTP_DISABLE_REDIRECTS;
            WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_DISABLE_FEATURE,
                (&raw const off).cast(),
                4,
            );
        }
        if WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(request.0, null_mut()) == 0
        {
            return None;
        }
        let mut status = 0u32;
        let mut size = 4;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&raw mut status).cast(),
            &mut size,
            null_mut(),
        ) == 0
        {
            return None;
        }
        let mut text = [0u16; 1024];
        let mut size = size_of_val(&text) as u32;
        let location = (WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_LOCATION,
            null(),
            text.as_mut_ptr().cast(),
            &mut size,
            null_mut(),
        ) != 0)
            .then(|| String::from_utf16_lossy(&text[..size as usize / 2]));

        let mut body = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let mut read = 0;
            if WinHttpReadData(request.0, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut read)
                == 0
            {
                return None;
            }
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read as usize]);
            if body.len() > MOST_BYTES {
                return None;
            }
        }
        Some(Reply { status, location, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(parse("1.10.0") > parse("1.9.3"));
        for bad in ["1.2", "1.2.3.4", "1.2.x", "1..2", "../1.2.3", "v1.2.3"] {
            assert!(parse(bad).is_none(), "{bad}");
        }
        assert!(!newer(CURRENT));
        assert!(newer("999.0.0"));
    }

    #[test]
    fn hashing() {
        assert_eq!(
            sha256(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
