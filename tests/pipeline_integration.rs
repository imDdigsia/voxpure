//! End-to-end tests across the public VoxPure API and the built binary.

use std::f32::consts::TAU;
use std::path::PathBuf;
use std::process::Command;

use voxpure::calibrate::{block_levels, CalBlock, Calibration, CAL_BLOCKS};
use voxpure::dsp::{db_to_lin, lin_to_db, PresetId, VoiceParams, HOP, POST_CEILING_DB};
use voxpure::pipeline::Pipeline;
use voxpure::render::{render_wav_file, OUT_RATE};
use voxpure::selftest::{synthetic_mic_signal, SELFTEST_SECONDS};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "voxpure-it-{}-{tag}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn embedded_selftest_passes_end_to_end() {
    let report = voxpure::selftest::run().expect("embedded-model selftest");
    assert!((report.duration_s - SELFTEST_SECONDS).abs() < 0.02);
    assert!(report.input_rms_db > -45.0);
    assert!(report.output_rms_db > -60.0);
    assert!(
        report.output_peak_db <= -0.8,
        "peak {:.2} dBFS",
        report.output_peak_db
    );
    assert!(report.mean_abs_change > 1e-4);
}

#[test]
fn calibrated_pipeline_stays_finite_and_bounded_across_live_updates() {
    let signal = synthetic_mic_signal(2.0);
    let blocks: Vec<CalBlock> = signal
        .chunks_exact(HOP)
        .take(CAL_BLOCKS)
        .map(block_levels)
        .collect();
    assert_eq!(blocks.len(), CAL_BLOCKS);
    let cal = Calibration::from_blocks(&blocks);
    assert!(cal.input_gain_db >= 0.0 && cal.input_gain_db <= 12.0);
    assert!(
        cal.expander_threshold_db >= -65.0 && cal.expander_threshold_db <= -25.0
    );
    assert!(cal.noise_floor_db < cal.speech_level_db);

    let mut voice = VoiceParams::from_preset(PresetId::ClearVoice);
    let mut pipeline = Pipeline::new(voice.clone(), Calibration::fallback(), false).unwrap();
    pipeline.update(&voice, &cal);
    let ceiling = db_to_lin(POST_CEILING_DB);
    let mut out = [0.0f32; HOP];
    for hop in 0..150 {
        let start = hop * HOP;
        pipeline
            .process_hop(&signal[start..start + HOP], &mut out)
            .unwrap();
        assert!(out.iter().all(|x| x.is_finite()));
        if hop >= 100 {
            let peak = out.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
            assert!(
                peak <= ceiling + 1e-3,
                "peak {peak:.5} > ceiling {ceiling:.5}"
            );
        }
    }

    // Live settings update with boosted output gain: must remain finite.
    voice.output_gain_db = 6.0;
    pipeline.update(&voice, &cal);
    for hop in 0..80 {
        let start = hop * HOP;
        let mut input = [0.0f32; HOP];
        input.copy_from_slice(&signal[start..start + HOP]);
        for x in &mut input {
            *x *= 0.2;
        }
        pipeline.process_hop(&input, &mut out).unwrap();
        assert!(out.iter().all(|x| x.is_finite()));
    }
}

#[test]
fn renders_44100_stereo_noisy_capture_and_bypass_differs() {
    let dir = temp_dir("render");
    let input = dir.join("mic-44100-stereo.wav");
    let processed = dir.join("processed.wav");
    let bypassed = dir.join("bypass.wav");
    let frames = 44_100 * 2;
    {
        let mut w = hound::WavWriter::create(
            &input,
            hound::WavSpec {
                channels: 2,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        let mut rng = 0x1234_5678u32;
        for i in 0..frames {
            let t = i as f32 / 44_100.0;
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            let white = (rng >> 8) as f32 / 16_777_216.0 - 0.5;
            // Speech-like signal (gliding f0, formant movement, syllabic pauses):
            // steady pure tones are classified as stationary noise by DeepFilterNet.
            let cyc = t % 0.4;
            let env = if cyc < 0.02 {
                cyc / 0.02
            } else if cyc < 0.22 {
                1.0
            } else if cyc < 0.24 {
                1.0 - (cyc - 0.22) / 0.02
            } else {
                0.0
            };
            let phase =
                TAU * (115.0 * t + (25.0 / (TAU * 0.9)) * (1.0 - (TAU * 0.9 * t).cos()));
            let a1 = 0.20 * (1.0 + 0.4 * (TAU * 1.7 * t).sin());
            let a2 = 0.10 * (1.0 + 0.5 * (TAU * 2.3 * t + 1.3).sin());
            let a3 = 0.06 * (1.0 + 0.6 * (TAU * 3.1 * t + 2.1).sin());
            let a4 = 0.03 * (1.0 + 0.5 * (TAU * 4.3 * t + 0.7).sin());
            let s = env
                * (a1 * phase.sin()
                    + a2 * (2.0 * phase).sin()
                    + a3 * (3.0 * phase).sin()
                    + a4 * (4.0 * phase).sin())
                + 0.04 * white;
            let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            w.write_sample(v).unwrap();
            w.write_sample(v).unwrap();
        }
        w.finalize().unwrap();
    }

    let voice = VoiceParams::from_preset(PresetId::ClearVoice);
    let a = render_wav_file(&input, &processed, &voice, false).unwrap();
    let b = render_wav_file(&input, &bypassed, &voice, true).unwrap();
    assert_eq!(a.input_rate, 44_100);
    assert_eq!(a.input_channels, 2);
    assert!(
        a.output_frames >= 95_000 && a.output_frames <= 97_000,
        "frames {}",
        a.output_frames
    );
    assert_eq!(a.output_frames, b.output_frames);

    let read = |path: &std::path::Path| -> Vec<f32> {
        let mut r = hound::WavReader::open(path).unwrap();
        let spec = r.spec();
        assert_eq!(spec.channels, 1);
        assert_eq!(spec.sample_rate, OUT_RATE);
        assert_eq!(spec.bits_per_sample, 16);
        r.samples::<i16>()
            .map(|s| s.unwrap() as f32 / 32768.0)
            .collect()
    };
    let proc = read(&processed);
    let raw = read(&bypassed);
    assert!(proc.iter().all(|x| x.is_finite()));
    let peak = proc.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    assert!(
        peak <= db_to_lin(POST_CEILING_DB) + 2e-3,
        "peak {peak:.5}"
    );
    assert!(peak > 0.01);

    let rms_db = |xs: &[f32]| {
        let rms = (xs.iter().map(|x| x * x).sum::<f32>() / xs.len().max(1) as f32).sqrt();
        lin_to_db(rms)
    };
    let raw_rms = rms_db(&raw);
    assert!(raw_rms > -35.0 && raw_rms < -15.0, "raw rms {raw_rms:.1}");
    let n = proc.len().min(raw.len());
    let mean_diff = proc[..n]
        .iter()
        .zip(&raw[..n])
        .map(|(a, b)| (a - b).abs())
        .sum::<f32>()
        / n as f32;
    assert!(
        mean_diff > 1e-3,
        "processed and bypassed outputs should differ (diff {mean_diff:.5})"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn built_binary_selftest_and_help_exit_zero() {
    let bin = env!("CARGO_BIN_EXE_voxpure");
    let help = Command::new(bin).arg("--help").output().expect("run --help");
    assert_eq!(help.status.code(), Some(0));
    let selftest = Command::new(bin)
        .arg("--selftest")
        .output()
        .expect("run --selftest");
    assert_eq!(
        selftest.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&selftest.stderr)
    );
    let stdout = String::from_utf8_lossy(&selftest.stdout);
    assert!(
        stdout.contains("SELFTEST PASS"),
        "unexpected stdout: {stdout}"
    );
}
