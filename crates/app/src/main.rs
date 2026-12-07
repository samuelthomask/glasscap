#![windows_subsystem = "windows"]

mod anim;
mod inject;
mod probe;
mod render;
mod ui;
mod update;
mod view;
mod window;

use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};

const USAGE: &str = "usage:
  glasscap                                  open the window
  glasscap (--name game.exe | --pid N) --fps 30
  glasscap (--name game.exe | --pid N) --off";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        None => {
            window::run();
            0
        }
        // Internal: short lived helper process that measures the dxgi offsets.
        Some("--probe") => args
            .get(1)
            .and_then(|a| a.parse().ok())
            .map_or(2, |pid| i32::from(!probe::run(pid))),
        // Internal: the helpers that talk to GitHub.
        Some("--check-update") => i32::from(!update::print_latest()),
        Some("--download-update") => args
            .get(1)
            .map_or(2, |version| i32::from(!update::print_download(version))),
        _ => {
            unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
            command_line(&args)
        }
    };
    std::process::exit(code);
}

fn command_line(args: &[String]) -> i32 {
    use std::io::Write;
    let mut out = std::io::stdout();
    let mut pids = Vec::new();
    let mut fps = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--pid" => pids.extend(it.next().and_then(|v| v.parse::<u32>().ok())),
            "--name" => {
                if let Some(name) = it.next() {
                    pids.extend(inject::pids_by_name(name));
                }
            }
            "--fps" => fps = it.next().and_then(|v| ui::parse_fps(v)),
            "--off" => fps = Some(0),
            _ => {
                let _ = writeln!(out, "{USAGE}");
                return 2;
            }
        }
    }
    let Some(fps) = fps else {
        let _ = writeln!(out, "{USAGE}");
        return 2;
    };
    if pids.is_empty() {
        let _ = writeln!(out, "no matching process");
        return 1;
    }
    let mut code = 0;
    for pid in pids {
        match inject::apply(pid, fps) {
            Ok(()) => {
                let _ = writeln!(out, "pid {pid}: limit {}", ui::format_fps(fps));
            }
            Err(e) => {
                let _ = writeln!(out, "pid {pid}: {}", e.message(false));
                code = 1;
            }
        }
    }
    code
}
