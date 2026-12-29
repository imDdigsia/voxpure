# VoxPure — Rust real-time voice cleaner (design spec)

Date: 2026-12-30
Status: approved design (brainstorming complete)

## 1. Overview

VoxPure is a single-portable-exe Windows desktop app that denoises and clarifies a
microphone in real time using DeepFilterNet 3 (full-band 48 kHz) and routes the
processed voice to a virtual microphone cable (VB-Audio Virtual Cable) for use in
Discord, Zoom, Teams, OBS, and games.

It replaces the Python `fast-dpdfnet-mic` app (archived at `E:\fast-dpdfnet-mic`)
whose 16 kHz model made voices sound muffled. VoxPure rebuilds the concept in Rust
with a full-band model, a cheap-microphone voice chain, and one embedded model.

## 2. Goals

- Clearer voice than the old 16 kHz app: full-band 48 kHz output, presence and air
  preserved, no muffled top end.
- Real-time: ~50–60 ms end-to-end latency on a normal Windows PC.
- Good sound from cheap microphones (laptop built-in, cheap USB, headset) without
  manual tuning: 5 curated presets + light auto-calibration on Start.
- One self-contained `voxpure.exe`: model embedded, CRT statically linked, no
  Python, no runtime data files, no installer. Portable (settings in `%APPDATA%`).
- Simple dark GUI with device selection, Start/Stop, Bypass A/B, meters, presets,
  5 sliders, monitor output.

## 3. Non-goals (v1)

- Clear (Desert Ant) model — licensed only for use through their SDK/CLI, batch
  oriented (2 s stateless chunks). Not used.
- Adaptive room EQ / spectrum analysis (approach C) — possible future addition.
- Second neural stage, voice conversion, music/source separation.
- Linux/macOS builds, installer, auto-update.
- Creating a virtual audio driver. VB-Audio Virtual Cable remains a user-installed
  free prerequisite (same as the old app).

## 4. Deliverable

- Project at `E:\voxpure`, Rust binary crate, `cargo build --release` produces
  `voxpure.exe` (target ~25–40 MB) that runs standalone from any folder.
- Model: DeepFilterNet 3 (48 kHz, DFN3 full model, 8 MB ONNX tarball) embedded into
  the binary via `deep_filter`'s `default-model` feature (`include_bytes!`).
- Windows x64 MSVC target, static CRT (`-C target-feature=+crt-static`), egui GUI.
- Acceptance: copy `voxpure.exe` alone into an empty folder → `voxpure.exe
  --selftest` passes, GUI starts, live mic → VB-Cable works, bypass vs processed is
  audibly different and measured cleaner.

## 5. Technology stack

| Area | Choice |
|---|---|
| GUI | `eframe` / `egui` (pure Rust, single exe, no WebView2) |
| Audio I/O | `cpal` (WASAPI shared mode) |
| Model | `deep_filter` (libDF, DeepFilterNet repo, pinned git rev) with `default-features = false`, features `tract` + `default-model`; pure-Rust `tract` inference, no external ONNX Runtime |
| Resampling | `rubato` (stateful float resampler, only when a device's rate is not 48 kHz) |
| Settings | `serde` + `serde_json` |
| Windows helpers | `windows-sys` (AttachConsole for CLI flags from a GUI-subsystem exe); open URLs with `cmd /C start "" <url>` (no extra crate) |

No C/C++ build dependencies in the default build path.

## 6. Architecture

### 6.1 Threads and data flow

```
cpal input callback (device rate, mono)
   -> input ring buffer (lock-free, ~8 blocks)
   -> processing thread:
        [optional resample -> 48 kHz]
        -> pre HPF + DC blocker
        -> smart input gain
        -> DFN3 frame step (480 samples / 10 ms hop, stateful DfTract)
        -> post chain (EQ, de-esser, compressor, expander, limiter, output gain)
        [optional resample -> output device rate]
   -> output ring buffer
   -> cpal output callback (CABLE Input, 48 kHz)
   -> optional monitor: second output stream fed from a copy ring buffer (headphones)

UI thread (egui) <-> engine via atomics / short mutex (telemetry, parameters)
```

- The processing thread owns all DSP/model state; no allocation in the audio path.
- Output callback writes silence on underflow (never stale garbage), counts drops.
- Processing runs frame-by-frame (480 samples) to keep latency low; partial input
  blocks are buffered until a full frame is available.
- Device sample rates: engine requests 48 kHz when the device supports it; otherwise
  uses the device default and resamples with `rubato` (stateful, no drift). VB-Cable
  is 48 kHz by default.

### 6.2 Latency budget

- DFN3: FFT 960 (20 ms), hop 480 (10 ms), 2-frame lookahead → ~30 ms algorithmic.
- Input callback buffer ~10 ms, output ~10–20 ms → **~50–60 ms** total.
- Display measured latency and processing load (process time per hop) in the UI.

## 7. Audio pipeline

### 7.1 Pre-model

1. **DC blocker + high-pass** (biquad, Butterworth 2nd order), frequency = preset
   `hpf_hz` (70–100 Hz). Stateful, sample-accurate.
2. **Smart input gain** (from auto-calibration): smooth gain applied before the
   model so quiet microphones feed DFN3 a healthy level. Max boost +12 dB, peak guard
   keeps output below −3 dBFS. Gain changes are ramped (≥ 200 ms), never stepped.
3. **DFN3 model** at 48 kHz mono, stateful, 480-sample frames. Noise Reduction
   slider maps to the model's maximum attenuation:
   - slider 0 → 8 dB max attenuation (very gentle)
   - slider 50 → 20 dB
   - slider 100 → full suppression (model default, unlimited)
   Interpolate monotonically between these points. Exact libDF parameter name must be
   checked against the pinned libDF source (`RuntimeParams` attenuation limit).

### 7.2 Post-model chain (48 kHz, order fixed)

All stages stateful; each stage can be disabled; changing parameters must not reset
filter state (coeffs recomputed on change; gains ramped).

1. **De-honk**: peaking EQ, 300 Hz, Q 1.0, gain = −`dehonk_db` (0…−4 dB).
2. **Clarity**: peaking EQ, 3200 Hz, Q 1.1, gain = +`clarity_db` × clarity slider.
3. **Air**: high shelf, 9000 Hz, gain = +`air_db` × clarity slider.
4. **Warmth**: low shelf, 180 Hz, gain = preset `warmth_db` + slider offset
   (offset range −3…+3 dB, default 0).
5. **De-esser** (skip when `deess == 0`): Linkwitz-Riley 4th-order split at 5.5 kHz;
   sidechain envelope on the high band (attack 1 ms, release 40 ms); when envelope
   exceeds threshold (preset, ~−30 dBFS), apply up to `deess_max_db` reduction
   (preset ~−6 dB) on the high band; sum low + high. Amount slider 0–100 scales the
   threshold-to-reduction response.
6. **Compressor** (skip when compression slider = 0): soft knee 4 dB, preset
   threshold/ratio, attack 10 ms, release 120 ms. Compression slider 0–100 scales
   the amount: 0 = dry, 100 = full preset threshold/ratio/makeup (gain computed as
   interpolation between dry and compressed, zero-crossfade not needed since gain
   curve is continuous).
7. **Downward expander**: threshold = calibrated noise floor + 8 dB (fallback
   −55 dBFS if no calibration), ratio 2:1 below threshold, range = preset max
   attenuation (6–15 dB), attack 5 ms, release 120 ms, hold 120 ms, smooth gain.
   Never hard-mute (minimum gain = −range dB).
8. **Soft limiter**: lookahead 1.5 ms, ceiling **−1.0 dBFS** (0.891 linear), release
   50 ms. Guarantee: |output| ≤ ceiling for all inputs (tested).
9. **Output gain**: slider −12…+12 dB, ramped.

### 7.3 Presets (starting values; tune during implementation with measurements)

| Preset | hpf_hz | dehonk_db | clarity_db | air_db | warmth_db | deess | comp thresh / ratio / makeup | expander range | NR default |
|---|---|---|---|---|---|---|---|---|---|
| Natural Clean | 70 | 0.0 | 0.0 | 0.0 | 0.0 | 0 | off | 6 dB | 50 |
| **Clear Voice** (default) | 90 | 2.0 | 3.0 | 3.0 | 0.0 | 50 | −20 / 3.0 / +3.0 | 12 dB | 65 |
| Laptop Mic Rescue | 100 | 3.5 | 4.0 | 4.5 | −1.0 | 65 | −22 / 3.5 / +4.0 | 15 dB | 75 |
| USB/Headset Mic | 90 | 2.5 | 2.5 | 2.5 | 0.0 | 75 | −20 / 3.0 / +3.0 | 12 dB | 65 |
| Warm Podcast | 70 | 1.0 | 2.0 | 2.0 | +2.5 | 40 | −20 / 3.0 / +3.0 | 10 dB | 55 |

Slider ranges (UI):
- Noise Reduction 0–100 (integer)
- Clarity 0–100 → 0–100% of preset clarity_db/air_db
- Warmth −30…+30 (display −3.0…+3.0 dB in 0.1 steps) → offset added to preset warmth
- Compression 0–100
- Output Gain −12…+12 dB (0.5 steps)

Moving any slider switches the state to "Custom (from <preset>)"; "Reset to preset"
restores values. Preset switch resets sliders to that preset's values.

## 8. Auto-calibration (on Start)

Runs for ~1.5 s before the output goes live:
- Input: raw microphone (pre-HPF) mono 48 kHz, 10 ms RMS blocks.
- Noise floor = 20th percentile block RMS (dBFS); speech level = 90th percentile.
- Expander threshold = clamp(noise_floor + 8 dB, −65, −25 dBFS).
- Smart pre-gain: target speech RMS ≈ −18 dBFS → gain = clamp(−18 − speech_rms,
  0, +12 dB); cap gain so peak × gain ≤ −3 dBFS. Apply ramped over ≥ 200 ms.
- While calibrating, output is silence; UI status shows "Calibrating room…".
- "Recalibrate" button reruns calibration. Calibration values are telemetry, not
  persisted (recomputed each Start).

## 9. GUI

One resizable dark window (~760×560 default), eframe/egui:
- Header: "VoxPure" + status chip: Stopped / Calibrating… / Running · 48 kHz · 52 ms
  · load 3%.
- Devices: Microphone combo, Output combo (auto-select device whose name contains
  "CABLE Input" when present), Monitor checkbox + combo (headphones).
- "Setup Virtual Mic" button: if a VB-Cable device is detected, show instructions
  ("Select 'CABLE Output (VB-Audio Virtual Cable)' as microphone in Discord/Zoom");
  else open https://vb-audio.com/Cable/ in the browser.
- Controls: big Start/Stop button; Bypass toggle (A/B); Recalibrate button.
- Meters: input and output level bars with dBFS ticks + peak hold; processing load.
- Voice panel: preset dropdown, 5 sliders with numeric values, "Custom" marker and
  "Reset to preset".
- Saved automatically (device names, preset, custom slider values, monitor flag).
- UI updates ~30 fps via telemetry atomics; never blocks the audio thread.

## 10. Settings & errors

- Settings path: `%APPDATA%\VoxPure\settings.json`; atomic write (temp + rename).
  Unknown fields ignored; corrupt/missing file → defaults.
- Error handling:
  - No input/output device: Start disabled with message; if a device disappears while
    running, engine stops, UI shows the error, Start re-enabled, devices refreshed.
  - Stream config failure: fall back to default sample rate + resampler; if still
    failing, show cpal error text.
  - Underrun/overflow: silence on output, counters in status tooltip.
  - Model init failure (should never happen with embedded weights): error message,
    app remains open.
  - Double Start/Stop or rapid device changes: idempotent, old streams joined before
    new ones start.

## 11. CLI modes (in the same exe)

- `voxpure.exe` — GUI.
- `voxpure.exe --selftest` — headless: process a deterministic synthetic noisy
  speech-like signal (generated in code, ~3 s, 48 kHz) through DFN3 + Clear Voice
  chain; assert output non-silent, peak ≤ −1 dBFS ceiling (tolerance 1e-3), finite
  samples, model produced change; print metrics; exit 0/1. Must work from an empty
  folder with only the exe.
- `voxpure.exe --render <in.wav> <out.wav> [--preset <name>] [--bypass]` —
  offline WAV (16-bit or f32 PCM, 48 kHz mono; other rates resampled) through the
  same pipeline, for A/B listening and spectrogram checks.
- `voxpure.exe --list-devices` — prints input/output device names and exits.

## 12. Testing & verification

Unit tests:
- Biquad/peaking/shelf responses at key frequencies (within 0.5 dB of expected).
- Limiter: worst-case sine/impulse never exceeds ceiling; release behaves.
- Compressor static curve (soft knee) and makeup math.
- Expander: signal below threshold reduced by at most range, never muted; above
  threshold unchanged.
- De-esser reduces a 6–8 kHz burst but not a 1 kHz tone.
- Slider mappings (NR piecewise map, clarity scaling, preset reset).
- Settings serialization round-trip and corrupt-file fallback.
- Calibration math on synthetic noise/speech levels.

Integration:
- `cargo test` (no audio hardware required).
- `--selftest` from an empty directory after copying the single exe.
- `--render` noisy sample → verify noise-only segments dropped ≥ preset range,
  peak ceiling, and 48 kHz bandwidth preserved (for a test signal containing HF
  content, spectral energy above 8 kHz is still present after processing, unlike
  the old 16 kHz pipeline).
- Live test: GUI Start with real mic → VB-Cable; record `CABLE Output` via ffmpeg
  dshow; compare bypass vs Clear Voice; check dropouts = 0 and CPU load.

## 13. Build & packaging

- `Cargo.toml` `[profile.release]`: `opt-level = 3`, `lto = "thin"` (or fat if size
  allows), `codegen-units = 1`, `strip = true`, `panic = "abort"` optional.
- `.cargo/config.toml`: target `x86_64-pc-windows-msvc`, rustflags
  `["-C", "target-feature=+crt-static"]` for a CRT-independent exe.
- GUI subsystem (`#![windows_subsystem = "windows"]`). When CLI args are present,
  `main` attaches to the parent console (`AttachConsole(ATTACH_PARENT_PROCESS)` via
  `windows-sys`, reopening stdout/stderr); if there is no parent console (launched
  from Explorer), it allocates one. `--selftest` / `--render` / `--list-devices`
  must print to stdout and return proper exit codes.
- Deliverable check: copy exe alone to empty temp dir, run `--selftest`.

## 14. Risks

- `deep_filter` pinned git dependency + tract compile time (several minutes, one
  time) and MSVC build of pure-Rust deps — verified to compile before UI work.
- `atten_lim` semantics in libDF must be confirmed from source (unlimited vs dB).
- WASAPI shared-mode device rates (44.1 kHz mics) — resampler fallback required.
- De-esser/EQ tuning by ear: presets in section 7.3 are starting points; final
  values tuned with rendered test audio.

## 15. File layout

```
E:\voxpure\
  Cargo.toml  Cargo.lock  .cargo\config.toml  .gitignore  README.md
  src\main.rs        entry, CLI (--selftest, --render, --list-devices), GUI launch
  src\model.rs       DFN3 wrapper (DfTract), 480-sample frame stepping, NR mapping
  src\dsp.rs         biquads, de-esser, compressor, expander, limiter, presets
  src\calibrate.rs   noise-floor / speech-level / gain / expander threshold math
  src\resample.rs    rubato wrapper for non-48k devices
  src\engine.rs      cpal streams, ring buffers, processing thread, monitor, telemetry
  src\settings.rs    settings struct, load/save, defaults
  src\virtual_mic.rs VB-Cable detection + help URL
  src\ui.rs          egui app
  src\selftest.rs    synthetic signal generation + headless checks
  tests\             integration tests
  docs\superpowers\specs\2026-12-30-voxpure-design.md
```
