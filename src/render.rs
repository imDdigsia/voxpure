//! Offline WAV rendering through the same Pipeline used in real time.
//! Input: 16-bit PCM or 32-bit float WAV, mono or stereo, any sample rate.
//! Output: 48 kHz mono 16-bit PCM WAV.

use std::path::Path;

use crate::calibrate::Calibration;
use crate::dsp::{lin_to_db, VoiceParams, HOP};
use crate::pipeline::Pipeline;
use crate::resample::StreamResampler;

pub const OUT_RATE: u32 = 48_000;

#[derive(Clone, Debug, PartialEq)]
pub struct RenderReport {
    pub output_frames: usize,
    pub input_rate: u32,
    pub input_channels: u16,
    pub output_peak_db: f32,
    pub output_rms_db: f32,
}

pub fn render_wav_file(
    input: &Path,
    output: &Path,
    voice: &VoiceParams,
    bypass: bool,
) -> Result<RenderReport, String> {
    let (mono, input_rate, input_channels) = read_wav_mono(input)?;
    if mono.is_empty() {
        return Err(format!("input WAV has no audio frames: {}", input.display()));
    }
    let rendered = render_samples(&mono, input_rate, voice, bypass)?;
    write_wav_16(output, &rendered)?;
    let peak = rendered.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    let rms = (rendered.iter().map(|x| x * x).sum::<f32>() / rendered.len().max(1) as f32).sqrt();
    Ok(RenderReport {
        output_frames: rendered.len(),
        input_rate,
        input_channels,
        output_peak_db: lin_to_db(peak),
        output_rms_db: lin_to_db(rms),
    })
}

fn read_wav_mono(path: &Path) -> Result<(Vec<f32>, u32, u16), String> {
    let mut reader = hound::WavReader::open(path)
        .map_err(|e| format!("failed to open {}: {e}", path.display()))?;
    let spec = reader.spec();
    if spec.channels == 0 {
        return Err(format!("WAV has zero channels: {}", path.display()));
    }
    let channels = spec.channels as usize;
    let read_err = |e: hound::Error| format!("failed to read {}: {e}", path.display());
    let raw: Vec<f32> = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Float, 32) => reader
            .samples::<f32>()
            .map(|s| s.map_err(read_err))
            .collect::<Result<Vec<f32>, String>>()?,
        (hound::SampleFormat::Int, 16) => reader
            .samples::<i16>()
            .map(|s| s.map(|v| v as f32 / 32768.0).map_err(read_err))
            .collect::<Result<Vec<f32>, String>>()?,
        (fmt, bits) => {
            let kind = match fmt {
                hound::SampleFormat::Float => "float",
                hound::SampleFormat::Int => "PCM",
            };
            return Err(format!(
                "unsupported WAV format in {}: {bits}-bit {kind}; use 16-bit PCM or 32-bit float",
                path.display()
            ));
        }
    };
    let mono = raw
        .chunks_exact(channels)
        .map(|frame| frame.iter().copied().sum::<f32>() / channels as f32)
        .collect();
    Ok((mono, spec.sample_rate, spec.channels))
}

/// Render mono samples of any sample rate to 48 kHz mono through the embedded pipeline.
/// Uses the offline fallback calibration (expander threshold -55 dBFS, pre-gain 0 dB).
/// The output is zero-padded to a whole number of 480-sample hops.
pub fn render_samples(
    input: &[f32],
    sample_rate: u32,
    voice: &VoiceParams,
    bypass: bool,
) -> Result<Vec<f32>, String> {
    if sample_rate == 0 {
        return Err("sample rate must be greater than zero".to_string());
    }
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let mono48: Vec<f32> = if sample_rate == OUT_RATE {
        input.to_vec()
    } else {
        let chunk_in = ((sample_rate as usize) / 100).max(1);
        let mut resampler = StreamResampler::new(sample_rate, OUT_RATE, chunk_in)?;
        let mut out = Vec::with_capacity(
            input.len() * OUT_RATE as usize / sample_rate as usize + 2 * HOP,
        );
        let mut buf = vec![0.0f32; chunk_in];
        let mut pos = 0;
        while pos < input.len() {
            let take = (input.len() - pos).min(chunk_in);
            buf[..take].copy_from_slice(&input[pos..pos + take]);
            if take < chunk_in {
                buf[take..].fill(0.0);
            }
            let produced = resampler.process(&buf)?;
            out.extend_from_slice(produced);
            pos += chunk_in;
        }
        out
    };

    let mut pipeline = Pipeline::new(voice.clone(), Calibration::fallback(), bypass)?;
    let total_hops = mono48.len().div_ceil(HOP);
    let mut output = Vec::with_capacity(total_hops * HOP);
    let mut hop_in = [0.0f32; HOP];
    let mut hop_out = [0.0f32; HOP];
    for h in 0..total_hops {
        let start = h * HOP;
        let end = (start + HOP).min(mono48.len());
        let take = end - start;
        hop_in[..take].copy_from_slice(&mono48[start..end]);
        hop_in[take..].fill(0.0);
        pipeline.process_hop(&hop_in, &mut hop_out)?;
        output.extend_from_slice(&hop_out);
    }
    Ok(output)
}

fn write_wav_16(path: &Path, samples: &[f32]) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: OUT_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)
        .map_err(|e| format!("failed to create {}: {e}", path.display()))?;
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        writer
            .write_sample(v)
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    }
    writer
        .finalize()
        .map_err(|e| format!("failed to finalize {}: {e}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::{db_to_lin, PresetId, POST_CEILING_DB, SR_F};
    use crate::selftest::synthetic_mic_signal;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "voxpure-render-test-{}-{tag}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn renders_16bit_stereo_wav_to_mono_48k_with_bounded_peak() {
        let dir = temp_dir("stereo16");
        let input = dir.join("in.wav");
        let output = dir.join("out.wav");
        let voice = VoiceParams::from_preset(PresetId::ClearVoice);
        let sig = synthetic_mic_signal(1.0);
        {
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut w = hound::WavWriter::create(&input, spec).unwrap();
            for &s in &sig {
                let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                w.write_sample(v).unwrap();
                w.write_sample(v).unwrap();
            }
            w.finalize().unwrap();
        }
        let report = render_wav_file(&input, &output, &voice, false).unwrap();
        assert_eq!(report.input_rate, 48_000);
        assert_eq!(report.input_channels, 2);
        let mut reader = hound::WavReader::open(&output).unwrap();
        let spec = reader.spec();
        assert_eq!(spec.channels, 1);
        assert_eq!(spec.sample_rate, 48_000);
        assert_eq!(spec.bits_per_sample, 16);
        assert_eq!(spec.sample_format, hound::SampleFormat::Int);
        let samples: Vec<f32> = reader
            .samples::<i16>()
            .map(|s| s.unwrap() as f32 / 32768.0)
            .collect();
        assert_eq!(samples.len(), report.output_frames);
        assert!(samples.len() >= 48_000);
        assert_eq!(samples.len() % HOP, 0);
        let peak = samples.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
        assert!(peak <= db_to_lin(POST_CEILING_DB) + 2e-3, "peak {peak:.5}");
        assert!(peak > 0.01, "render must not be silent");
        let n = 48_000.min(samples.len());
        let diff = sig
            .iter()
            .zip(&samples[..n])
            .map(|(a, b)| (a - b).abs())
            .sum::<f32>()
            / n as f32;
        assert!(diff > 1e-3, "processed output should differ from input (diff {diff:.5})");
        assert!(report.output_peak_db <= -0.8);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resamples_float_44100_and_honors_bypass() {
        let dir = temp_dir("float44");
        let input = dir.join("in.wav");
        let output = dir.join("out.wav");
        let voice = VoiceParams::default();
        let seconds = 1.0f32;
        let frames = (44_100.0 * seconds) as usize;
        {
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate: 44_100,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            };
            let mut w = hound::WavWriter::create(&input, spec).unwrap();
            for i in 0..frames {
                let t = i as f32 / 44_100.0;
                let s = 0.3 * (std::f32::consts::TAU * 440.0 * t).sin();
                w.write_sample(s).unwrap();
                w.write_sample(s).unwrap();
            }
            w.finalize().unwrap();
        }
        let report = render_wav_file(&input, &output, &voice, true).unwrap();
        assert_eq!(report.input_rate, 44_100);
        assert_eq!(report.input_channels, 2);
        assert!(report.output_frames >= 47_520 && report.output_frames <= 49_440, "frames {}", report.output_frames);
        let mut reader = hound::WavReader::open(&output).unwrap();
        let samples: Vec<f32> = reader
            .samples::<i16>()
            .map(|s| s.unwrap() as f32 / 32768.0)
            .collect();
        let tail = &samples[4_800..];
        let rms = (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt();
        let expected = 0.3 / std::f32::consts::SQRT_2;
        assert!((rms - expected).abs() < 0.02, "bypass resample RMS {rms:.4}, expected {expected:.4}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_missing_files_empty_wav_and_unsupported_formats() {
        let dir = temp_dir("errors");
        let missing = dir.join("missing.wav");
        assert!(render_wav_file(&missing, &dir.join("o.wav"), &VoiceParams::default(), true).is_err());

        let empty = dir.join("empty.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let w = hound::WavWriter::create(&empty, spec).unwrap();
        w.finalize().unwrap();
        let err = render_wav_file(&empty, &dir.join("o2.wav"), &VoiceParams::default(), true).unwrap_err();
        assert!(err.contains("no audio frames"), "unexpected error: {err}");

        let bad = dir.join("bad.wav");
        let bad_spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 8,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(&bad, bad_spec).unwrap();
        let _ = w.write_sample(0i8);
        w.finalize().unwrap();
        let err = render_wav_file(&bad, &dir.join("o3.wav"), &VoiceParams::default(), true).unwrap_err();
        assert!(err.contains("unsupported WAV format"), "unexpected error: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
