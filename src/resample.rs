//! Mono stream resampler wrapping rubato's synchronous FFT resampler.
//! Fixed input chunk size; output size varies by +/-1 frame with `Fft`.

use rubato::audioadapter_buffers::direct::SequentialSlice;
use rubato::{Fft, FixedSync, Resampler};

pub struct StreamResampler {
    inner: Option<Fft<f32>>,
    in_rate: u32,
    out_rate: u32,
    chunk_in: usize,
    out_buf: Vec<f32>,
    delay_frames: usize,
}

impl StreamResampler {
    /// `chunk_in` is the exact number of input frames every `process` call must pass.
    /// When `in_rate == out_rate` the wrapper is an exact zero-latency passthrough.
    pub fn new(in_rate: u32, out_rate: u32, chunk_in: usize) -> Result<Self, String> {
        if in_rate == 0 || out_rate == 0 {
            return Err("sample rates must be greater than zero".to_string());
        }
        if chunk_in == 0 {
            return Err("resampler chunk size must be greater than zero".to_string());
        }
        if in_rate == out_rate {
            return Ok(Self {
                inner: None,
                in_rate,
                out_rate,
                chunk_in,
                out_buf: Vec::new(),
                delay_frames: 0,
            });
        }
        let inner = Fft::<f32>::new(in_rate as usize, out_rate as usize, chunk_in, 1, FixedSync::Input)
            .map_err(|e| format!("failed to create resampler {in_rate} -> {out_rate} Hz: {e}"))?;
        let delay_frames = inner.output_delay();
        let out_max = inner.output_frames_max().max(1);
        Ok(Self {
            inner: Some(inner),
            in_rate,
            out_rate,
            chunk_in,
            out_buf: vec![0.0; out_max],
            delay_frames,
        })
    }

    pub fn chunk_in(&self) -> usize {
        self.chunk_in
    }

    pub fn in_rate(&self) -> u32 {
        self.in_rate
    }

    pub fn out_rate(&self) -> u32 {
        self.out_rate
    }

    pub fn is_passthrough(&self) -> bool {
        self.inner.is_none()
    }

    /// Resampler latency in output frames (0 for passthrough).
    pub fn output_delay_frames(&self) -> usize {
        self.delay_frames
    }

    pub fn reset(&mut self) {
        if let Some(inner) = self.inner.as_mut() {
            inner.reset();
        }
    }

    /// Process exactly `chunk_in()` input frames and return the produced output.
    /// The returned slice is invalidated by the next call.
    pub fn process<'a>(&'a mut self, input: &'a [f32]) -> Result<&'a [f32], String> {
        if input.len() != self.chunk_in {
            return Err(format!(
                "resampler expected {} input samples, got {}",
                self.chunk_in,
                input.len()
            ));
        }
        let Some(inner) = self.inner.as_mut() else {
            return Ok(input);
        };
        let (in_rate, out_rate) = (self.in_rate, self.out_rate);
        let needed = inner.output_frames_next();
        if self.out_buf.len() < needed {
            self.out_buf.resize(needed, 0.0);
        }
        let adapter_in = SequentialSlice::new(input, 1, self.chunk_in)
            .map_err(|e| format!("resampler input adapter error: {e}"))?;
        let (_, produced) = {
            let mut adapter_out = SequentialSlice::new_mut(&mut self.out_buf[..needed], 1, needed)
                .map_err(|e| format!("resampler output adapter error: {e}"))?;
            inner
                .process_into_buffer(&adapter_in, &mut adapter_out, None)
                .map_err(|e| format!("resample {in_rate} -> {out_rate} Hz failed: {e}"))?
        };
        Ok(&self.out_buf[..produced.min(needed)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn make_tone(rate: f32, start_index: usize, count: usize, freq: f32, amp: f32) -> Vec<f32> {
        (0..count)
            .map(|i| {
                let t = (start_index + i) as f32 / rate;
                amp * (TAU * freq * t).sin()
            })
            .collect()
    }

    /// Returns (rms, upward_zero_crossings_per_second) of the tail after `skip` samples.
    fn tone_metrics(samples: &[f32], rate: f32, skip: usize) -> (f32, f32) {
        let tail = &samples[skip.min(samples.len())..];
        assert!(!tail.is_empty(), "no samples left after skip");
        let rms = (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt();
        let mut crossings = 0usize;
        let mut prev = 0.0f32;
        for &s in tail {
            if prev <= 0.0 && s > 0.0 {
                crossings += 1;
            }
            prev = s;
        }
        let freq = crossings as f32 * rate / tail.len() as f32;
        (rms, freq)
    }

    #[test]
    fn equal_rates_are_exact_zero_latency_passthrough() {
        let mut r = StreamResampler::new(48_000, 48_000, 480).unwrap();
        assert!(r.is_passthrough());
        assert_eq!(r.output_delay_frames(), 0);
        assert_eq!(r.chunk_in(), 480);
        let input: Vec<f32> = (0..480).map(|i| (i as f32 * 0.013).sin()).collect();
        let out = r.process(&input).unwrap().to_vec();
        assert_eq!(out, input);
    }

    #[test]
    fn upsample_44100_to_48000_preserves_tone_frequency_and_level() {
        let mut r = StreamResampler::new(44_100, 48_000, 441).unwrap();
        assert!(!r.is_passthrough());
        assert!(r.output_delay_frames() > 0);
        let mut all = Vec::new();
        for chunk in 0..120 {
            let input = make_tone(44_100.0, chunk * 441, 441, 440.0, 0.5);
            let out = r.process(&input).unwrap();
            assert!(!out.is_empty() && out.len() <= 482);
            all.extend_from_slice(out);
        }
        assert!(all.len() >= 57_000 && all.len() <= 58_000, "unexpected length {}", all.len());
        let first_chunk_start: Vec<f32> = all[..100].to_vec();
        assert!(
            first_chunk_start.iter().all(|x| x.abs() < 1e-4),
            "resampler delay should start with silence"
        );
        let (rms, freq) = tone_metrics(&all, 48_000.0, 4_800);
        assert!((freq - 440.0).abs() < 8.0, "frequency drifted to {freq:.2} Hz");
        // 440 Hz sine at 44100 Hz loses a little energy at 48 kHz FFT cutoff only if near Nyquist; expect ~0.35.
        assert!(rms > 0.28 && rms < 0.42, "unexpected RMS {rms:.4}");
    }

    #[test]
    fn downsample_48000_to_44100_keeps_musical_pitch() {
        let mut r = StreamResampler::new(48_000, 44_100, 480).unwrap();
        let mut all = Vec::new();
        for chunk in 0..100 {
            let input = make_tone(48_000.0, chunk * 480, 480, 1000.0, 0.5);
            let out = r.process(&input).unwrap();
            assert!(!out.is_empty() && out.len() <= 443);
            all.extend_from_slice(out);
        }
        assert!(all.len() >= 43_500 && all.len() <= 44_200, "unexpected length {}", all.len());
        let (rms, freq) = tone_metrics(&all, 44_100.0, 4_000);
        assert!((freq - 1000.0).abs() < 15.0, "frequency drifted to {freq:.2} Hz");
        assert!(rms > 0.28 && rms < 0.42, "unexpected RMS {rms:.4}");
    }

    #[test]
    fn rejects_bad_rates_bad_chunk_and_wrong_input_length() {
        assert!(StreamResampler::new(0, 48_000, 480).is_err());
        assert!(StreamResampler::new(48_000, 0, 480).is_err());
        assert!(StreamResampler::new(44_100, 48_000, 0).is_err());
        let mut r = StreamResampler::new(44_100, 48_000, 441).unwrap();
        assert!(r.process(&[0.0; 440]).is_err());
        let mut pass = StreamResampler::new(48_000, 48_000, 480).unwrap();
        assert!(pass.process(&[0.0; 47]).is_err());
    }
}
