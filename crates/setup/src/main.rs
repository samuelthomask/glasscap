//! glasscap setup and uninstaller in one program, drawn with the same renderer
//! as the app.
//!
//! Arguments: `/S` silent, `/D=<folder>` target, `/NOSHORTCUTS` no shortcuts and
//! nothing in the registry (tests), `/uninstall`, `/update` (from the app: show
//! the progress only, then start glasscap again). Exit code 2: files in use.

#![windows_subsystem = "windows"]

#[path = "../../app/src/anim.rs"]
#[allow(dead_code)]
mod anim;
mod install;
#[path = "../../app/src/render.rs"]
#[allow(dead_code)]
mod render;
mod view;
mod window;

use std::path::PathBuf;

use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

fn main() {
    let mut silent = false;
    let mut uninstall = false;
    let mut register = true;
    let mut update = false;
    let mut target = None;
    for arg in std::env::args().skip(1) {
        let lower = arg.to_ascii_lowercase();
        match lower.as_str() {
            "/s" => silent = true,
            "/uninstall" => uninstall = true,
            "/update" => update = true,
            "/noshortcuts" => register = false,
            _ if lower.starts_with("/d=") => {
                let path = arg[3..].trim_matches('"');
                if !path.is_empty() {
                    target = Some(install::normalize(&PathBuf::from(path)));
                }
            }
            // A mistyped switch must not turn into an installation.
            _ => std::process::exit(1),
        }
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    // The uninstaller removes the folder it is in.
    let dir = target.unwrap_or_else(|| {
        if uninstall {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|p| p.to_path_buf()))
                .unwrap_or_default()
        } else {
            install::default_dir()
        }
    });

    if !silent {
        let mode = match (uninstall, update) {
            (true, _) => window::Mode::Uninstall,
            (false, true) => window::Mode::Update,
            (false, false) => window::Mode::Install,
        };
        window::run(dir, mode, register);
        return;
    }
    let result = if uninstall {
        install::uninstall(&dir, false, register).map(|()| window::finish_uninstall(&dir))
    } else {
        let options = install::Options {
            start_menu: true,
            desktop: install::desktop_link().is_some_and(|link| link.exists()),
            register,
        };
        install::install(&dir, options)
    };
    std::process::exit(match result {
        Ok(()) => 0,
        Err(install::Error::InUse) => 2,
        Err(install::Error::Failed(_)) => 1,
    });
}
