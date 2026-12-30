//! Wrapper around the embedded DeepFilterNet 3 model from `deep_filter` (lib name `df`).

use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::Array2;

use crate::dsp::{HOP, SR};

pub struct Denoiser {
    model: DfTract,
    input: Array2<f32>,
    output: Array2<f32>,
    hop: usize,
    last_atten_db: f32,
}

impl Denoiser {
    /// Loads the model embedded in the binary by libDF's `default-model` feature.
    pub fn new() -> Result<Self, String> {
        let params = DfParams::default();
        let runtime = RuntimeParams::default_with_ch(1);
        let model = DfTract::new(params, &runtime)
            .map_err(|e| format!("failed to initialize embedded DeepFilterNet 3 model: {e:#}"))?;
        if model.sr != SR {
            return Err(format!("embedded model runs at {} Hz, expected {} Hz", model.sr, SR));
        }
        if model.hop_size != HOP {
            return Err(format!("embedded model hop is {}, expected {}", model.hop_size, HOP));
        }
        let hop = model.hop_size;
        let input = Array2::<f32>::zeros((1, hop));
        let output = Array2::<f32>::zeros((1, hop));
        Ok(Self { model, input, output, hop, last_atten_db: 100.0 })
    }

    pub fn hop_size(&self) -> usize {
        self.hop
    }

    /// Model lookahead in frames (model lookahead = max(conv_lookahead, df_lookahead)).
    pub fn lookahead_frames(&self) -> usize {
        self.model.lookahead
    }

    /// Maximum noise attenuation in dB; >= 100 means unlimited.
    pub fn set_atten_lim_db(&mut self, db: f32) {
        let d = db.clamp(0.0, 100.0);
        if (d - self.last_atten_db).abs() > 1e-4 {
            self.model.set_atten_lim(d);
            self.last_atten_db = d;
        }
    }

    /// Process exactly one 480-sample frame (stateful streaming).
    pub fn process_frame(&mut self, input: &[f32], output: &mut [f32]) -> Result<f32, String> {
        if input.len() != self.hop || output.len() != self.hop {
            return Err(format!(
                "model frame size mismatch: got {} in / {} out, expected {}",
                input.len(),
                output.len(),
                self.hop
            ));
        }
        self.input
            .as_slice_mut()
            .expect("model input buffer is contiguous")
            .copy_from_slice(input);
        let lsnr = self
            .model
            .process(self.input.view(), self.output.view_mut())
            .map_err(|e| format!("DeepFilterNet inference failed: {e}"))?;
        output.copy_from_slice(self.output.as_slice().expect("model output buffer is contiguous"));
        Ok(lsnr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denoiser_loads_with_expected_geometry() {
        let d = Denoiser::new().expect("embedded model must load");
        assert_eq!(d.hop_size(), 480);
        assert!((1..=8).contains(&d.lookahead_frames()));
    }

    #[test]
    fn denoiser_streams_frames_and_changes_noisy_input() {
        let mut d = Denoiser::new().expect("embedded model must load");
        d.set_atten_lim_db(20.0);
        let mut rng = 0x1234_5678u32;
        let mut last_in = vec![0.0f32; HOP];
        let mut last_out = vec![0.0f32; HOP];
        for frame in 0..40 {
            let mut input = [0.0f32; HOP];
            for (i, sample) in input.iter_mut().enumerate() {
                let n = frame * HOP + i;
                let t = n as f32 / SR as f32;
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = ((rng >> 8) as f32 / 16_777_216.0 - 0.5) * 0.04;
                let speech = 0.15 * (std::f32::consts::TAU * 180.0 * t).sin()
                    + 0.08 * (std::f32::consts::TAU * 700.0 * t).sin();
                *sample = speech + noise;
            }
            let mut output = [0.0f32; HOP];
            d.process_frame(&input, &mut output).expect("inference must succeed");
            assert!(output.iter().all(|x| x.is_finite()));
            last_in.copy_from_slice(&input);
            last_out.copy_from_slice(&output);
        }
        let diff: f32 = last_in.iter().zip(&last_out).map(|(a, b)| (a - b).abs()).sum::<f32>() / HOP as f32;
        let out_energy: f32 = last_out.iter().map(|x| x * x).sum::<f32>() / HOP as f32;
        assert!(out_energy > 1e-6, "model output should not be silent");
        assert!(diff > 1e-4, "model should change noisy speech, diff={diff}");
    }

    #[test]
    fn denoiser_rejects_wrong_frame_size() {
        let mut d = Denoiser::new().expect("embedded model must load");
        let mut out = [0.0f32; HOP];
        assert!(d.process_frame(&[0.0; 10], &mut out).is_err());
    }
}
