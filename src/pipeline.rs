//! Full per-hop pipeline: pre-HPF -> calibration input gain -> DeepFilterNet 3 -> post chain.

use crate::calibrate::Calibration;
use crate::dsp::{
    chain_params, hp_filter_hz, nr_to_atten_lim_db, Biquad, BiquadCoeffs, GainRamp, PostChain,
    VoiceParams, HOP,
};
use crate::model::Denoiser;

pub struct Pipeline {
    denoiser: Denoiser,
    hpf: Biquad,
    input_gain: GainRamp,
    post: PostChain,
    voice: VoiceParams,
    calibration: Calibration,
    bypass: bool,
    pre_buf: [f32; HOP],
    model_buf: [f32; HOP],
}

impl Pipeline {
    /// Loads the embedded model and builds the chain with an initial calibration.
    pub fn new(voice: VoiceParams, calibration: Calibration, bypass: bool) -> Result<Self, String> {
        let mut denoiser = Denoiser::new()?;
        denoiser.set_atten_lim_db(nr_to_atten_lim_db(voice.nr));
        let hpf = Biquad::new(BiquadCoeffs::highpass(hp_filter_hz(&voice), 0.7071));
        let post = PostChain::new(chain_params(&voice, calibration.expander_threshold_db));
        Ok(Self {
            denoiser,
            hpf,
            input_gain: GainRamp::new(calibration.input_gain_db),
            post,
            voice,
            calibration,
            bypass,
            pre_buf: [0.0; HOP],
            model_buf: [0.0; HOP],
        })
    }

    /// Apply new user settings / calibration without rebuilding the model.
    /// Preset/voice changes apply immediately; input-gain changes ramp over 200 ms.
    pub fn update(&mut self, voice: &VoiceParams, calibration: &Calibration) {
        if self.voice == *voice && self.calibration == *calibration {
            return;
        }
        let gain_changed = (calibration.input_gain_db - self.calibration.input_gain_db).abs() > 1e-4;
        self.voice = voice.clone();
        self.calibration = *calibration;
        self.hpf.set_coeffs(BiquadCoeffs::highpass(hp_filter_hz(voice), 0.7071));
        self.denoiser.set_atten_lim_db(nr_to_atten_lim_db(voice.nr));
        if gain_changed {
            self.input_gain.set_target_db(calibration.input_gain_db, 200.0);
        }
        self.post.set_params(chain_params(voice, calibration.expander_threshold_db));
    }

    pub fn set_bypass(&mut self, bypass: bool) {
        self.bypass = bypass;
    }

    pub fn is_bypass(&self) -> bool {
        self.bypass
    }

    /// DeepFilterNet lookahead in 10 ms frames.
    pub fn lookahead_frames(&self) -> usize {
        self.denoiser.lookahead_frames()
    }

    /// Process one 480-sample hop at 48 kHz. In bypass the input is copied verbatim.
    pub fn process_hop(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), String> {
        if input.len() != HOP || output.len() != HOP {
            return Err(format!(
                "pipeline hop size mismatch: got {} in / {} out, expected {}",
                input.len(),
                output.len(),
                HOP
            ));
        }
        if self.bypass {
            output.copy_from_slice(input);
            return Ok(());
        }
        for i in 0..HOP {
            let x = if input[i].is_finite() { input[i] } else { 0.0 };
            let x = self.hpf.process(x);
            self.pre_buf[i] = self.input_gain.process(x);
        }
        self.denoiser.process_frame(&self.pre_buf, &mut self.model_buf)?;
        for i in 0..HOP {
            let x = if self.model_buf[i].is_finite() { self.model_buf[i] } else { 0.0 };
            output[i] = self.post.process(x);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::{db_to_lin, POST_CEILING_DB, PresetId};
    use std::f32::consts::TAU;

    fn noisy_speech_hop(hop_index: usize) -> [f32; HOP] {
        // Speech-like: gliding-f0 harmonic complex with time-varying formants
        // and syllabic bursts/pauses, plus room noise. (Steady pure tones are
        // classified as stationary noise by DeepFilterNet and fully suppressed.)
        let mut out = [0.0f32; HOP];
        let mut rng = 0x1234_5678u32.wrapping_add(hop_index as u32 * 7919);
        for (i, slot) in out.iter_mut().enumerate() {
            let n = hop_index * HOP + i;
            let t = n as f32 / 48_000.0;
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = ((rng >> 8) as f32 / 16_777_216.0 - 0.5) * 0.02;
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
            let speech = env
                * (a1 * phase.sin()
                    + a2 * (2.0 * phase).sin()
                    + a3 * (3.0 * phase).sin()
                    + a4 * (4.0 * phase).sin());
            *slot = speech + noise;
        }
        out
    }

    #[test]
    fn bypass_copies_input_verbatim() {
        let mut p = Pipeline::new(VoiceParams::default(), Calibration::fallback(), true).unwrap();
        assert!(p.is_bypass());
        let input: [f32; HOP] = std::array::from_fn(|i| (i as f32 * 0.05).sin());
        let mut output = [1.0f32; HOP];
        p.process_hop(&input, &mut output).unwrap();
        assert_eq!(output, input);
    }

    #[test]
    fn rejects_wrong_hop_lengths() {
        let mut p = Pipeline::new(VoiceParams::default(), Calibration::fallback(), false).unwrap();
        let mut out = [0.0f32; HOP];
        assert!(p.process_hop(&[0.0; 10], &mut out).is_err());
        let input = [0.0f32; HOP];
        let mut short = [0.0f32; 10];
        assert!(p.process_hop(&input, &mut short).is_err());
    }

    #[test]
    fn processed_tone_is_finite_non_silent_and_below_ceiling() {
        let voice = VoiceParams::from_preset(PresetId::ClearVoice);
        let mut p = Pipeline::new(voice, Calibration::fallback(), false).unwrap();
        assert!((1..=8).contains(&p.lookahead_frames()));
        let ceiling = db_to_lin(POST_CEILING_DB);
        let mut input = [0.0f32; HOP];
        let mut output = [0.0f32; HOP];
        let mut tail_peak = 0.0f32;
        let mut all_finite = true;
        for hop in 0..150 {
            for (i, slot) in input.iter_mut().enumerate() {
                let t = (hop * HOP + i) as f32 / 48_000.0;
                *slot = 0.9 * (TAU * 440.0 * t).sin();
            }
            p.process_hop(&input, &mut output).unwrap();
            assert!(output.iter().all(|x| x.is_finite()));
            all_finite &= output.iter().all(|x| x.is_finite());
            if hop >= 100 {
                tail_peak = tail_peak.max(output.iter().fold(0.0f32, |m, &x| m.max(x.abs())));
            }
        }
        assert!(all_finite);
        assert!(tail_peak <= ceiling + 1e-3, "peak {tail_peak:.6} > ceiling {ceiling:.6}");
        assert!(tail_peak > 1e-3, "processed tone vanished completely (peak {tail_peak:.6})");
    }

    #[test]
    fn update_applies_voice_and_calibration_and_denoises_speech() {
        let voice = VoiceParams::from_preset(PresetId::ClearVoice);
        let mut p = Pipeline::new(voice.clone(), Calibration::fallback(), false).unwrap();
        let mut louder = voice;
        louder.nr = 100.0;
        louder.output_gain_db = 3.0;
        let mut cal = Calibration::fallback();
        cal.input_gain_db = 6.0;
        cal.expander_threshold_db = -40.0;
        p.update(&louder, &cal);
        p.update(&louder, &cal); // idempotent
        let mut output = vec![0.0f32; HOP];
        let mut input_all = Vec::new();
        let mut output_all = Vec::new();
        for hop in 0..80 {
            input_all.extend_from_slice(&noisy_speech_hop(hop));
            p.process_hop(&noisy_speech_hop(hop), &mut output).unwrap();
            output_all.extend_from_slice(&output);
        }
        assert!(output_all.iter().all(|x| x.is_finite()));
        let tail = &output_all[output_all.len() - 20 * HOP..];
        let out_rms = (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt();
        assert!(out_rms > 1e-3, "speech should survive the chain (rms {out_rms:.6})");
        let diff: f32 = tail
            .iter()
            .zip(input_all[input_all.len() - 20 * HOP..].iter())
            .map(|(a, b)| (a - b).abs())
            .sum::<f32>()
            / tail.len() as f32;
        assert!(diff > 1e-3, "chain should audibly change noisy speech (diff {diff:.6})");
    }
}
