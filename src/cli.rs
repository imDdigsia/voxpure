//! Command-line dispatch for `voxpure.exe`.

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
        Some("--help") | Some("-h") | None => {
            print_help();
            0
        }
        Some(other) => {
            eprintln!("Unknown argument: {other}\n");
            print_help();
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_returns_success() {
        assert_eq!(run(&["--help".to_string()]), 0);
    }

    #[test]
    fn unknown_flag_returns_usage_error() {
        assert_eq!(run(&["--nope".to_string()]), 2);
    }
}
