<div align="center">

# VoxPure

**Real-time microphone cleanup for Windows — one portable exe, embedded DeepFilterNet 3, no cloud.**

[![CI](https://github.com/imDdigsia/voxpure/actions/workflows/ci.yml/badge.svg)](https://github.com/imDdigsia/voxpure/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/imDdigsia/voxpure)](https://github.com/imDdigsia/voxpure/releases/latest)
[![License: MIT](https://img.shields.io/github/license/imDdigsia/voxpure)](LICENSE)
![Platform: Windows x64](https://img.shields.io/badge/platform-Windows%20x64-2dd4bf)

[English](README.md) | [فارسی](README.fa.md)

</div>

VoxPure turns a noisy microphone into clean voice audio in real time on Windows. It is a single portable `voxpure.exe` with the **DeepFilterNet 3** neural denoiser embedded inside the executable: no model downloads, no Python, no ONNX Runtime, no cloud service.

## Screenshots

![Voice tuning](docs/screenshots/tuning.png)

Click the microphone orb to start or stop cleanup. The Tuning tab holds presets and sliders; the Simple tab keeps just the essentials.

## Features

- **Embedded DeepFilterNet 3** neural noise suppression at 48 kHz (mono, 480-sample / 10 ms hops).
- **Cheap-microphone rescue chain**: pre high-pass filter, auto-calibrated input gain, de-honk EQ, clarity/presence and air shelves, warmth shelf, de-esser, compressor, downward expander, look-ahead limiter and output gain.
- **Automatic room calibration**: the first ~1.5 seconds after Start are used to measure room noise and speech level. The threshold, expander and pre-gain adapt to the microphone instead of relying on a single fixed setting.
- **Five presets** plus live sliders: Noise Reduction, Clarity, Warmth, Compression, Output Gain.
- **Live editing** while running: presets, sliders and Bypass apply without stopping audio.
- **Optional monitoring** on a second output device (for example, feed a virtual cable while listening on headphones).
- **Virtual microphone helper**: detects VB-Audio Virtual Cable, shows setup hints, can open the download page, and offers one-click virtual-microphone setup.
- **Offline renderer** (`--render`) and **headless self-test** (`--selftest`) in the same executable.
- **Local and private**: audio never leaves the machine. Settings live in `%APPDATA%\VoxPure\settings.json`.

## Requirements

- Windows 10 or 11, x64.
- A microphone and an output device.
- For using VoxPure as a microphone in Discord, Zoom, OBS, a browser, etc.: install [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) (free, donationware). VoxPure is not affiliated with VB-Audio.
- Nothing else: the executable is self-contained (embedded model, static C runtime, no external DLLs beyond Windows system components).

## Quick start

1. Copy `dist\voxpure.exe` anywhere (for example your Desktop) and double-click it.
2. **Microphone (input)**: select your real microphone.
3. **Output**: choose where the processed voice should go.
   - For a **virtual microphone**: select `CABLE Input (VB-Audio Virtual Cable)`. Then select `CABLE Output (VB-Audio Virtual Cable)` as the microphone inside the other application.
   - Or click **Use as virtual microphone (one-click VB-Cable setup)** at the bottom of the window: VoxPure selects your real microphone and `CABLE Input`, and sets `CABLE Output` as the Windows default recording device (console, multimedia and communications roles), so call apps set to "Default" microphone just work. Stop processing before using the button.
   - To simply **listen through speakers/headphones** with no virtual cable: select those speakers/headphones.
4. Optional: enable **Monitor** and pick headphones to hear the processed voice on a second device while the main Output feeds the virtual cable. Use headphones to avoid feedback. If Monitor is left off, the main Output already plays the processed voice.
5. Click **Start** and stay quiet for about 1.5 seconds while VoxPure measures the room. The state moves from `Calibrating room...` to `Running`.
6. Speak. Pick a preset and adjust sliders to taste. Changes are applied live. Click **Stop** before changing audio devices.

Useful things to know:

- **Bypass processing** passes the raw microphone through the same stream so you can compare A/B.
- **Recalibrate noise floor** repeats the 1.5 second measurement (stay quiet at first). Use it when the room or microphone changes.
- If `CABLE Input` is missing from the Output list, install VB-Audio Virtual Cable, then click **Refresh device list**.
- Settings (devices, monitor choice and voice controls) are saved automatically.

## Presets and controls

| Preset | Intended use |
| --- | --- |
| Natural Clean | Mild cleanup; keeps a natural room/voice character. |
| Clear Voice (default) | Balanced noise reduction and clarity for most desktop mics. |
| Laptop Mic Rescue | Aggressive cleanup, de-honk, compression and gating for noisy built-in laptop mics. |
| USB/Headset Mic | Tames hiss and sibilance on small USB/headset microphones. |
| Warm Podcast | Smoother, fuller tone with gentle noise reduction. |

| Control | Range | Effect |
| --- | --- | --- |
| Noise Reduction | 0-100 | DeepFilterNet attenuation limit (0 = almost off, 100 = maximum suppression). |
| Clarity | 0-100 | Scales the presence (~3.2 kHz) and air (~9 kHz) boost. |
| Warmth | -30..+30 tenths of dB | Low-shelf gain at ~180 Hz (-3.0..+3.0 dB in 0.1 dB steps). |
| Compression | 0-100 | Scales the compressor amount; 0 disables compression. |
| Output Gain | -12..+12 dB, 0.5 steps | Final gain applied after the limiter. |

The limiter holds the processed signal to -1 dBFS at unity output gain. Positive output gain is applied after the limiter, so the real-time output stage clips safely at full scale.

Changing a slider shows `Custom (from <preset>)`; **Reset to <preset>** restores the preset values. Choosing a preset resets all five controls to that preset.

## How the quality boost works

Cheap microphones usually suffer from several problems at once: weak or boomy voice, harsh 200-400 Hz "honk", hiss and hum, uneven loudness, sibilance, and high room noise when nobody is talking. VoxPure addresses these in order:

1. **Pre high-pass filter** removes rumble and handling noise below ~70-100 Hz before the neural model.
2. **Calibrated input gain** lifts quiet microphones toward a healthy level before DeepFilterNet 3; the calibration also measures steady room noise (20th percentile of 10 ms block levels) and speech level (90th percentile).
3. **Embedded DeepFilterNet 3** does the heavy neural noise suppression and dereverberation; the Noise Reduction slider maps to its attenuation limit.
4. **Adaptive expander** derived from the measured noise floor (noise floor + 8 dB, clamped to -65..-25 dBFS) quiets residual noise between phrases.
5. **Voice shaping**: de-honk cut around 300 Hz, presence boost around 3.2 kHz, air shelf around 9 kHz, warmth low shelf around 180 Hz.
6. **De-esser** split-band compressor around 5.5 kHz reduces harsh "s" sounds.
7. **Compressor** evens out loudness; **look-ahead limiter** (72-sample look-ahead, -1 dBFS ceiling) prevents clipping; **output gain** sets final loudness.

All samples are sanitized for finiteness inside the chain, and the real-time engine reports peaks, processing load, underruns, dropped samples and estimated latency in the Status panel.

## Command line

```text
voxpure.exe                         Launch the GUI
voxpure.exe --selftest              Headless embedded-model acceptance test
voxpure.exe --render <in.wav> <out.wav> [--preset <name>] [--bypass]
voxpure.exe --list-devices          Print device ids, names and defaults
voxpure.exe --help                  Show help
```

Preset names for `--preset`: `Natural Clean`, `Clear Voice`, `Laptop Mic Rescue`, `USB/Headset Mic`, `Warm Podcast`.

`--selftest` runs a deterministic 3 second noisy speech-like signal through the embedded model and full chain, prints input/output levels and look-ahead, and ends with `SELFTEST PASS` (exit code 0) or `SELFTEST FAIL: <reason>` (exit code 1). It needs no audio hardware.

`--render` accepts 16-bit PCM or 32-bit float WAV (any channel count and sample rate), downmixes to mono, resamples to 48 kHz, processes through the same pipeline, and writes a 48 kHz mono 16-bit PCM WAV. Offline rendering uses the neutral fallback calibration (expander threshold -55 dBFS, input gain 0 dB) because there is no live room to measure.

## Build from source

Prerequisites: Rust toolchain (stable MSVC, tested with 1.101 `x86_64-pc-windows-msvc`) and the Visual Studio C++ build tools linker. No CMake or C compiler is needed.

```powershell
cargo test --manifest-path E:\voxpure\Cargo.toml
cargo build --release --manifest-path E:\voxpure\Cargo.toml
New-Item -ItemType Directory -Force E:\voxpure\dist | Out-Null
Copy-Item E:\voxpure\target\release\voxpure.exe E:\voxpure\dist\voxpure.exe -Force
```

The crate uses `-C target-feature=+crt-static` (`.cargo/config.toml`), embeds DeepFilterNet 3 through the `deep_filter` crate's `default-model` feature, and uses pure-Rust ONNX inference (`tract`) so the release output is one self-contained executable. The first build compiles many dependencies and can take several minutes.

## Project layout

```text
src\main.rs         entry point: GUI by default, CLI when arguments are present
src\ui.rs           egui window, live controls, meters, settings save
src\engine.rs       cpal streams, lock-free rings, worker thread, calibration, telemetry
src\pipeline.rs     per-hop chain: pre-HPF -> input gain -> DeepFilterNet 3 -> post chain
src\dsp.rs          biquads, gain ramps, compressor, expander, de-esser, limiter, presets
src\model.rs        wrapper around the embedded DeepFilterNet 3 tract model
src\calibrate.rs    room noise/speech level measurement and derived parameters
src\resample.rs     fixed-chunk FFT stream resampler (rubato)
src\render.rs       offline WAV rendering
src\selftest.rs     deterministic synthetic mic signal and acceptance test
src\settings.rs     atomic JSON settings persistence
src\devices.rs      device enumeration and fallback selection
src\virtual_mic.rs  VB-Cable detection and download-page helper
src\cli.rs          command-line dispatch
tests\              end-to-end integration tests
```

## Troubleshooting

- **No devices listed**: click **Refresh device list**; check Windows Settings > Privacy & security > Microphone, and close apps using the device in exclusive mode.
- **No sound / wrong destination**: confirm Output is the device you expect. For a virtual microphone, Output must be `CABLE Input (VB-Audio Virtual Cable)` and the other app must listen to `CABLE Output`.
- **Echo or feedback**: use headphones, or disable Monitor and only send Output to the virtual cable.
- **Crackles, underruns, or load near/above 100%**: close CPU-heavy applications. The neural model runs on the CPU; 48 kHz devices need less resampling work than 44.1 kHz devices.
- **Latency**: the Status panel shows an estimate (device chunk + hop + model look-ahead + limiter + resampling + buffering). Bluetooth devices add their own latency that VoxPure cannot remove.
- **Reset settings**: delete `%APPDATA%\VoxPure\settings.json`.
- **Uninstall**: delete `voxpure.exe` and, if desired, `%APPDATA%\VoxPure`.

## Scope and limitations (v0.1)

- Windows x64 only.
- One embedded model (DeepFilterNet 3); no model picker or external model files.
- Mono processing at 48 kHz internal rate; stereo inputs are downmixed; output is mono (most call apps expect mono microphones).
- No live device switching while running; stop, change device, start again.
- Automatic calibration is skipped for offline `--render` and `--selftest`, which use the fallback calibration.
- VB-Audio Virtual Cable is a separate third-party product and must be installed by the user.

## Samples

Short before/after demos (synthetic speech-like signal with fan noise and hum, 8 s, 48 kHz mono):

- [Input (noisy)](samples/input_noisy.wav)
- [Output - Clear Voice](samples/output_clear_voice.wav)
- [Output - Laptop Mic Rescue](samples/output_laptop_mic_rescue.wav)
- [A/B stereo (left = input, right = output)](samples/ab_stereo_left-input_right-output.wav)

Play the A/B file with headphones and compare left vs right, or play input then output back to back. The voice in these samples is a generated test signal, not a recording of a person.

## License

VoxPure is released under the MIT License (see `LICENSE`; embedded-component notices are in `NOTICE`).

### Acknowledgements

VoxPure embeds the **DeepFilterNet 3** model and uses the `libDF` inference code from [Rikorose/DeepFilterNet](https://github.com/Rikorose/DeepFilterNet) by Hendrik Schröter and contributors, under that project's MIT / Apache-2.0 license terms (see the `LICENSE` file for the full notices). The model runs locally via pure-Rust `tract` inference; no model files are downloaded at runtime.

VB-Audio Virtual Cable is a separate product by VB-Audio Software; it is not bundled with VoxPure. VoxPure is not affiliated with VB-Audio.
