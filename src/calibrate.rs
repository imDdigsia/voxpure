//! 1.5 s room calibration: noise floor, speech level, pre-gain, expander threshold.

use crate::dsp::{lin_to_db, SR};

pub const CAL_BLOCK: usize = 480;
pub const CAL_BLOCKS: usize = 150; // 1.5 s at 48 kHz

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CalBlock {
    pub rms_db: f32,
    pub peak_db: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Calibration {
    pub noise_floor_db: f32,
    pub peak_db: f32,
    pub speech_level_db: f32,
    pub input_gain_db: f32,
    pub expander_threshold_db: f32,
}

fn percentile(sorted: &[f32], q: f32) -> f32 {
    debug_assert!(!sorted.is_empty());
    let pos = q.clamp(0.0, 1.0) * (sorted.len() - 1) as f32;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - lo as f32;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

impl Calibration {
    /// Compute calibration values from 10 ms RMS/peak blocks (raw mic, pre-HPF/pre-gain).
    pub fn from_blocks(blocks: &[CalBlock]) -> Self {
        if blocks.is_empty() {
            return Self::fallback();
        }
        let mut rms: Vec<f32> = blocks.iter().map(|b| b.rms_db).collect();
        rms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let noise_floor_db = percentile(&rms, 0.20);
        let speech_level_db = percentile(&rms, 0.90);
        let peak_db = blocks.iter().map(|b| b.peak_db).fold(f32::NEG_INFINITY, f32::max);

        let wanted_gain = (-18.0 - speech_level_db).clamp(0.0, 12.0);
        let peak_cap = (-3.0 - peak_db).max(0.0);
        let input_gain_db = wanted_gain.min(peak_cap);
        let expander_threshold_db = (noise_floor_db + 8.0).clamp(-65.0, -25.0);

        Self {
            noise_floor_db,
            peak_db,
            speech_level_db,
            input_gain_db,
            expander_threshold_db,
        }
    }

    /// Used offline (`--render`) and as a safe fallback.
    pub fn fallback() -> Self {
        Self {
            noise_floor_db: -63.0,
            peak_db: -6.0,
            speech_level_db: -18.0,
            input_gain_db: 0.0,
            expander_threshold_db: -55.0,
        }
    }
}

/// RMS and peak level of one 480-sample block in dBFS.
pub fn block_levels(samples: &[f32]) -> CalBlock {
    let n = samples.len().max(1) as f32;
    let sum: f32 = samples.iter().map(|x| x * x).sum();
    let peak = samples.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    CalBlock { rms_db: lin_to_db((sum / n).sqrt()), peak_db: lin_to_db(peak) }
}

/// 20th/90th percentile helper for tests and diagnostics.
pub fn calibration_percentile(values: &[f32], q: f32) -> f32 {
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    percentile(&v, q)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::db_to_lin;

    fn blocks(noise_db: f32, noise_peak_db: f32, speech_db: f32, speech_peak_db: f32) -> Vec<CalBlock> {
        let mut v = Vec::new();
        for _ in 0..100 {
            v.push(CalBlock { rms_db: noise_db, peak_db: noise_peak_db });
        }
        for _ in 0..50 {
            v.push(CalBlock { rms_db: speech_db, peak_db: speech_peak_db });
        }
        v
    }

    #[test]
    fn percentiles_split_noise_and_speech() {
        let b = blocks(-64.0, -50.0, -30.0, -10.0);
        let rms: Vec<f32> = b.iter().map(|x| x.rms_db).collect();
        assert!((calibration_percentile(&rms, 0.20) + 64.0).abs() < 1e-4);
        assert!((calibration_percentile(&rms, 0.90) + 30.0).abs() < 1e-4);
    }

    #[test]
    fn calibrates_gain_threshold_and_respects_peak_guard() {
        let cal = Calibration::from_blocks(&blocks(-64.0, -50.0, -30.0, -10.0));
        assert!((cal.noise_floor_db + 64.0).abs() < 1e-4);
        assert!((cal.speech_level_db + 30.0).abs() < 1e-4);
        // wanted +12 dB, peak guard allows -3 - (-10) = 7 dB
        assert!((cal.input_gain_db - 7.0).abs() < 1e-4);
        assert!((cal.expander_threshold_db + 56.0).abs() < 1e-4);

        let cal2 = Calibration::from_blocks(&blocks(-60.0, -45.0, -24.0, -5.0));
        // wanted +6 dB, peak guard allows 2 dB
        assert!((cal2.input_gain_db - 2.0).abs() < 1e-4);

        let cal3 = Calibration::from_blocks(&blocks(-60.0, -45.0, -28.0, -20.0));
        // wanted +10 dB, peak guard allows 17 dB
        assert!((cal3.input_gain_db - 10.0).abs() < 1e-4);
        assert!((-65.0..=-25.0).contains(&cal3.expander_threshold_db));
    }

    #[test]
    fn threshold_is_clamped_and_fallback_is_stable() {
        let loud = Calibration::from_blocks(&blocks(-10.0, -5.0, -5.0, -2.0));
        assert_eq!(loud.expander_threshold_db, -25.0);
        let very_quiet = Calibration::from_blocks(&blocks(-80.0, -60.0, -70.0, -60.0));
        assert_eq!(very_quiet.expander_threshold_db, -65.0);
        let fb = Calibration::from_blocks(&[]);
        assert_eq!(fb, Calibration::fallback());
        assert_eq!(fb.expander_threshold_db, -55.0);
    }

    #[test]
    fn block_levels_measure_rms_and_peak() {
        let amp = db_to_lin(-12.0);
        let samples: Vec<f32> = (0..CAL_BLOCK)
            .map(|i| amp * (std::f32::consts::TAU * 1000.0 * i as f32 / SR as f32).sin())
            .collect();
        let b = block_levels(&samples);
        assert!((b.peak_db + 12.0).abs() < 0.05);
        // sine RMS is peak - 3.01 dB
        assert!((b.rms_db + 15.01).abs() < 0.1);
    }
}
