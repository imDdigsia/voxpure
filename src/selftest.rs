//! Deterministic headless acceptance check that exercises the embedded model end to end.

use crate::calibrate::Calibration;
use crate::dsp::{db_to_lin, lin_to_db, VoiceParams, HOP, POST_CEILING_DB, SR_F};
use crate::pipeline::Pipeline;

pub const SELFTEST_SECONDS: f32 = 3.0;

#[derive(Clone, Debug)]
pub struct SelftestReport {
    pub duration_s: f32,
    pub input_rms_db: f32,
    pub input_peak_db: f32,
    pub output_rms_db: f32,
    pub output_peak_db: f32,
    pub mean_abs_change: f32,
    pub lookahead_frames: usize,
}

fn levels_db(samples: &[f32]) -> (f32, f32) {
    if samples.is_empty() {
        return (-180.0, -180.0);
    }
    let rms = (samples.iter().map(|x| x * x).sum::<f32>() / samples.len() as f32).sqrt();
    let peak = samples.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    (lin_to_db(rms), lin_to_db(peak))
}

/// Deterministic 48 kHz noisy speech-like signal with pauses, formants and > 8 kHz sibilants.
/// Normalized to ~0.35 peak (-9 dBFS).
pub fn synthetic_mic_signal(seconds: f32) -> Vec<f32> {
    let n = ((seconds.max(0.1) * SR_F).round() as usize).max(HOP);
    let mut out = Vec::with_capacity(n);
    let mut rng = 0x9E37_79B9u32;
    for i in 0..n {
        let t = i as f32 / SR_F;
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        let white = (rng >> 8) as f32 / 16_777_216.0 - 0.5;
        let cycle = t % 0.5;
        let env = if cycle < 0.32 {
            let edge = 0.04;
            let a = (cycle / edge).clamp(0.0, 1.0);
            let b = ((0.32 - cycle) / edge).clamp(0.0, 1.0);
            a.min(b)
        } else {
            0.0
        };
        let f0 = 140.0 + 25.0 * (std::f32::consts::TAU * 0.6 * t).sin();
        let mut voiced = 0.0f32;
        for h in 1..=12 {
            voiced += (std::f32::consts::TAU * f0 * h as f32 * t).sin() / h as f32;
        }
        let vowel = 0.18 * (std::f32::consts::TAU * 700.0 * t).sin()
            + 0.08 * (std::f32::consts::TAU * 1200.0 * t).sin();
        let sib_env = if (0.20..0.32).contains(&cycle) {
            ((cycle - 0.20) / 0.02).clamp(0.0, 1.0) * ((0.32 - cycle) / 0.02).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let sibilant =
            0.07 * (std::f32::consts::TAU * 9500.0 * t).sin() + 0.05 * white;
        let room = 0.035 * white;
        out.push(room + env * (0.13 * voiced + vowel) + sib_env * sibilant);
    }
    let peak = out.iter().fold(0.0f32, |m, &x| m.max(x.abs())).max(1e-6);
    let scale = 0.35 / peak;
    for s in &mut out {
        *s *= scale;
    }
    out
}

/// Run the embedded model + default voice over the synthetic signal and assert acceptance bounds.
pub fn run() -> Result<SelftestReport, String> {
    let input = synthetic_mic_signal(SELFTEST_SECONDS);
    let voice = VoiceParams::default();
    let mut pipeline = Pipeline::new(voice, Calibration::fallback(), false)?;
    let lookahead_frames = pipeline.lookahead_frames();
    let hops = input.len() / HOP;
    let mut output = Vec::with_capacity(hops * HOP);
    let mut hop_out = [0.0f32; HOP];
    for h in 0..hops {
        pipeline.process_hop(&input[h * HOP..(h + 1) * HOP], &mut hop_out)?;
        output.extend_from_slice(&hop_out);
    }
    let input = &input[..hops * HOP];
    if !output.iter().all(|x| x.is_finite()) {
        return Err("output contains non-finite samples".to_string());
    }
    let (in_rms, in_peak) = levels_db(input);
    let (out_rms, out_peak) = levels_db(&output);
    let mean_abs_change = input
        .iter()
        .zip(&output)
        .map(|(a, b)| (a - b).abs())
        .sum::<f32>()
        / output.len().max(1) as f32;
    let ceiling_db = lin_to_db(db_to_lin(POST_CEILING_DB));

    if in_rms < -45.0 || in_peak < -25.0 {
        return Err(format!(
            "synthetic input too quiet (rms {in_rms:.1} dBFS, peak {in_peak:.1} dBFS)"
        ));
    }
    if out_rms < -60.0 {
        return Err(format!("output is silent (rms {out_rms:.1} dBFS)"));
    }
    if out_peak > ceiling_db + 0.1 {
        return Err(format!(
            "output peak {out_peak:.2} dBFS exceeds limiter ceiling {ceiling_db:.2} dBFS"
        ));
    }
    if mean_abs_change < 1e-4 {
        return Err(format!(
            "output is identical to input (mean abs change {mean_abs_change:.6})"
        ));
    }
    Ok(SelftestReport {
        duration_s: input.len() as f32 / SR_F,
        input_rms_db: in_rms,
        input_peak_db: in_peak,
        output_rms_db: out_rms,
        output_peak_db: out_peak,
        mean_abs_change,
        lookahead_frames,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_signal_is_deterministic_and_has_high_frequency_content() {
        let a = synthetic_mic_signal(1.0);
        let b = synthetic_mic_signal(1.0);
        assert_eq!(a, b);
        assert_eq!(a.len(), 48_000);
        let peak = a.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
        assert!((peak - 0.35).abs() < 1e-3, "peak {peak}");
        // Goertzel-style DFT probe at the 9.5 kHz sibilant frequency.
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (n, &x) in a.iter().enumerate() {
            let phase = std::f64::consts::TAU * 9500.0 * n as f64 / 48_000.0;
            re += x as f64 * phase.cos();
            im -= x as f64 * phase.sin();
        }
        let mag = (re * re + im * im).sqrt();
        assert!(mag > 10.0, "9.5 kHz sibilant energy missing (mag {mag:.2})");
    }

    #[test]
    fn embedded_model_selftest_passes_all_acceptance_bounds() {
        let r = run().expect("selftest must pass");
        assert!((r.duration_s - 3.0).abs() < 0.02);
        assert!(r.output_rms_db > -60.0);
        assert!(r.output_peak_db <= -0.9, "output peak {:.2} dBFS", r.output_peak_db);
        assert!(r.mean_abs_change > 1e-4);
        assert!((1..=8).contains(&r.lookahead_frames));
    }
}
