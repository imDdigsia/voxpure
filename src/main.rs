#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use voxpure::{cli, ui};

#[cfg(target_os = "windows")]
fn attach_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
        fn AllocConsole() -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            AllocConsole();
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn attach_console() {}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        if let Err(e) = ui::run() {
            attach_console();
            eprintln!("VoxPure failed to start: {e}");
            std::process::exit(1);
        }
    } else {
        attach_console();
        std::process::exit(cli::run(&args));
    }
}
