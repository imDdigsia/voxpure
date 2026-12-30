//! Command-line dispatch for `voxpure.exe`.

use std::path::PathBuf;

use crate::devices;
use crate::dsp::{PresetId, VoiceParams};
use crate::render;
use crate::selftest;

pub fn print_help() {
    println!(
        "VoxPure 0.1.0 - real-time voice cleaner (DeepFilterNet 3 embedded)\n\
         \n\
         Usage:\n\
           voxpure.exe                         Launch the GUI\n\
           voxpure.exe --selftest              Headless embedded-model check\n\
           voxpure.exe --render <in.wav> <out.wav> [--preset <name>] [--bypass]\n\
           voxpure.exe --list-devices          Print audio device ids and names\n\
           voxpure.exe --help                  Show this help\n\
         \n\
         Presets: Natural Clean, Clear Voice, Laptop Mic Rescue, USB/Headset Mic, Warm Podcast"
    );
}

pub fn run(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        None | Some("--help") | Some("-h") => {
            print_help();
            0
        }
        Some("--selftest") => {
            if args.len() > 1 {
                eprintln!("--selftest takes no arguments");
                return 2;
            }
            cmd_selftest()
        }
        Some("--list-devices") => {
            if args.len() > 1 {
                eprintln!("--list-devices takes no arguments");
                return 2;
            }
            cmd_list_devices()
        }
        Some("--render") => cmd_render(&args[1..]),
        Some(other) => {
            eprintln!("Unknown argument: {other}\n");
            print_help();
            2
        }
    }
}

fn cmd_selftest() -> i32 {
    match selftest::run() {
        Ok(r) => {
            println!("VoxPure selftest");
            println!("  format          : 48 kHz mono, 480-sample hops");
            println!(
                "  signal          : {:.2} s deterministic noisy speech (pauses + 9.5 kHz sibilants)",
                r.duration_s
            );
            println!(
                "  model lookahead : {} hop(s) ({} ms)",
                r.lookahead_frames,
                r.lookahead_frames * 10
            );
            println!(
                "  input           : RMS {:.1} dBFS, peak {:.1} dBFS",
                r.input_rms_db, r.input_peak_db
            );
            println!(
                "  output          : RMS {:.1} dBFS, peak {:.1} dBFS",
                r.output_rms_db, r.output_peak_db
            );
            println!("  changed input   : mean |out-in| = {:.4}", r.mean_abs_change);
            println!("SELFTEST PASS");
            0
        }
        Err(e) => {
            eprintln!("SELFTEST FAIL: {e}");
            1
        }
    }
}

fn cmd_list_devices() -> i32 {
    match devices::enumerate() {
        Ok(lists) => {
            print!("{}", devices::format_device_lists(&lists));
            0
        }
        Err(e) => {
            eprintln!("Failed to list audio devices: {e}");
            1
        }
    }
}

fn cmd_render(args: &[String]) -> i32 {
    let mut positionals: Vec<&str> = Vec::new();
    let mut preset = PresetId::ClearVoice;
    let mut bypass = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--bypass" => bypass = true,
            "--preset" => {
                i += 1;
                let Some(name) = args.get(i) else {
                    eprintln!("--preset requires a preset name");
                    return 2;
                };
                match PresetId::from_name(name) {
                    Some(id) => preset = id,
                    None => {
                        eprintln!(
                            "Unknown preset '{name}'. Valid presets: Natural Clean, Clear Voice, Laptop Mic Rescue, USB/Headset Mic, Warm Podcast"
                        );
                        return 2;
                    }
                }
            }
            other if other.starts_with("--") => {
                eprintln!("Unknown option for --render: {other}");
                return 2;
            }
            other => positionals.push(other),
        }
        i += 1;
    }
    if positionals.len() != 2 {
        eprintln!("Usage: voxpure.exe --render <in.wav> <out.wav> [--preset <name>] [--bypass]");
        return 2;
    }
    let input = PathBuf::from(positionals[0]);
    let output = PathBuf::from(positionals[1]);
    let voice = VoiceParams::from_preset(preset);
    match render::render_wav_file(&input, &output, &voice, bypass) {
        Ok(rep) => {
            println!(
                "Rendered {} ({} Hz, {} ch) -> {} (48000 Hz mono 16-bit WAV)",
                input.display(),
                rep.input_rate,
                rep.input_channels,
                output.display()
            );
            println!(
                "  preset: {}{} | frames: {} | output RMS {:.1} dBFS, peak {:.1} dBFS",
                preset.name(),
                if bypass { " (bypass)" } else { "" },
                rep.output_frames,
                rep.output_rms_db,
                rep.output_peak_db
            );
            0
        }
        Err(e) => {
            eprintln!("Render failed: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn help_returns_success() {
        assert_eq!(run(&args(&["--help"])), 0);
        assert_eq!(run(&[]), 0);
    }

    #[test]
    fn unknown_flag_returns_usage_error() {
        assert_eq!(run(&args(&["--nope"])), 2);
    }

    #[test]
    fn render_rejects_bad_arguments_with_exit_code_2() {
        assert_eq!(run(&args(&["--render"])), 2);
        assert_eq!(run(&args(&["--render", "in.wav"])), 2);
        assert_eq!(run(&args(&["--render", "in.wav", "out.wav", "--preset"])), 2);
        assert_eq!(run(&args(&["--render", "in.wav", "out.wav", "--preset", "nonsense"])), 2);
        assert_eq!(run(&args(&["--render", "in.wav", "out.wav", "--wat"])), 2);
        assert_eq!(run(&args(&["--render", "in.wav", "out.wav", "extra"])), 2);
    }

    #[test]
    fn render_missing_input_file_fails_with_exit_code_1() {
        let missing = std::env::temp_dir().join("voxpure-does-not-exist-12345.wav");
        let out = std::env::temp_dir().join("voxpure-should-not-exist-out.wav");
        let code = run(&args(&[
            "--render",
            missing.to_str().unwrap(),
            out.to_str().unwrap(),
            "--preset",
            "Laptop Mic Rescue",
        ]));
        assert_eq!(code, 1);
        assert!(!out.exists());
    }

    #[test]
    fn selftest_and_list_devices_reject_extra_arguments() {
        assert_eq!(run(&args(&["--selftest", "extra"])), 2);
        assert_eq!(run(&args(&["--list-devices", "extra"])), 2);
    }
}
