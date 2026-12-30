//! Real-time audio engine: cpal streams + lock-free rings + processing worker.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig, SupportedStreamConfig};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::calibrate::{block_levels, CalBlock, Calibration, CAL_BLOCKS};
use crate::devices;
use crate::dsp::{lin_to_db, VoiceParams, HOP, LIMITER_LOOKAHEAD_MS, SR};
use crate::pipeline::Pipeline;
use crate::resample::StreamResampler;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EngineState {
    Stopped = 0,
    Starting = 1,
    Calibrating = 2,
    Running = 3,
    Error = 4,
}

impl EngineState {
    pub fn label(self) -> &'static str {
        match self {
            EngineState::Stopped => "Stopped",
            EngineState::Starting => "Starting...",
            EngineState::Calibrating => "Calibrating room...",
            EngineState::Running => "Running",
            EngineState::Error => "Error",
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => EngineState::Starting,
            2 => EngineState::Calibrating,
            3 => EngineState::Running,
            4 => EngineState::Error,
            _ => EngineState::Stopped,
        }
    }
}

/// UI -> worker commands, updated under a short mutex.
#[derive(Clone, Debug)]
pub struct Control {
    pub voice: VoiceParams,
    pub bypass: bool,
    pub recalibrate: bool,
}

/// Telemetry shared between the worker and the UI.
pub struct Shared {
    pub control: Mutex<Control>,
    pub stream_warning: Mutex<Option<String>>,
    pub input_peak_db: AtomicU32,
    pub output_peak_db: AtomicU32,
    pub proc_load_pct: AtomicU32,
    pub latency_ms: AtomicU32,
    pub underruns: AtomicU64,
    pub dropped_input: AtomicU64,
    pub dropped_output: AtomicU64,
    pub cal_progress: AtomicU32,
    pub stream_errors: AtomicU64,
    error: Mutex<Option<String>>,
    state: AtomicU8,
    cal_valid: AtomicBool,
    cal_noise_floor_db: AtomicU32,
    cal_peak_db: AtomicU32,
    cal_speech_level_db: AtomicU32,
    cal_input_gain_db: AtomicU32,
    cal_expander_threshold_db: AtomicU32,
}

pub fn load_f32(atom: &AtomicU32) -> f32 {
    f32::from_bits(atom.load(Ordering::Relaxed))
}

fn store_f32(atom: &AtomicU32, v: f32) {
    atom.store(v.to_bits(), Ordering::Relaxed);
}

impl Shared {
    fn new(voice: VoiceParams, bypass: bool) -> Self {
        let fb = Calibration::fallback();
        Self {
            control: Mutex::new(Control { voice, bypass, recalibrate: false }),
            stream_warning: Mutex::new(None),
            input_peak_db: AtomicU32::new((-120.0f32).to_bits()),
            output_peak_db: AtomicU32::new((-120.0f32).to_bits()),
            proc_load_pct: AtomicU32::new(0.0f32.to_bits()),
            latency_ms: AtomicU32::new(0.0f32.to_bits()),
            underruns: AtomicU64::new(0),
            dropped_input: AtomicU64::new(0),
            dropped_output: AtomicU64::new(0),
            cal_progress: AtomicU32::new(0),
            stream_errors: AtomicU64::new(0),
            error: Mutex::new(None),
            state: AtomicU8::new(EngineState::Starting as u8),
            cal_valid: AtomicBool::new(false),
            cal_noise_floor_db: AtomicU32::new(fb.noise_floor_db.to_bits()),
            cal_peak_db: AtomicU32::new(fb.peak_db.to_bits()),
            cal_speech_level_db: AtomicU32::new(fb.speech_level_db.to_bits()),
            cal_input_gain_db: AtomicU32::new(fb.input_gain_db.to_bits()),
            cal_expander_threshold_db: AtomicU32::new(fb.expander_threshold_db.to_bits()),
        }
    }

    pub fn state(&self) -> EngineState {
        EngineState::from_u8(self.state.load(Ordering::Relaxed))
    }

    fn set_state(&self, s: EngineState) {
        self.state.store(s as u8, Ordering::Relaxed);
    }

    fn set_error(&self, message: String) {
        if let Ok(mut slot) = self.error.lock() {
            *slot = Some(message);
        }
        self.set_state(EngineState::Error);
    }

    fn take_error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|mut slot| slot.take())
    }

    pub fn calibration_snapshot(&self) -> Option<Calibration> {
        if !self.cal_valid.load(Ordering::Relaxed) {
            return None;
        }
        Some(Calibration {
            noise_floor_db: load_f32(&self.cal_noise_floor_db),
            peak_db: load_f32(&self.cal_peak_db),
            speech_level_db: load_f32(&self.cal_speech_level_db),
            input_gain_db: load_f32(&self.cal_input_gain_db),
            expander_threshold_db: load_f32(&self.cal_expander_threshold_db),
        })
    }

    pub fn warning(&self) -> Option<String> {
        self.stream_warning.lock().ok().and_then(|w| w.clone())
    }
}

fn store_calibration(shared: &Shared, cal: &Calibration) {
    store_f32(&shared.cal_noise_floor_db, cal.noise_floor_db);
    store_f32(&shared.cal_peak_db, cal.peak_db);
    store_f32(&shared.cal_speech_level_db, cal.speech_level_db);
    store_f32(&shared.cal_input_gain_db, cal.input_gain_db);
    store_f32(&shared.cal_expander_threshold_db, cal.expander_threshold_db);
}

#[derive(Clone, Debug, Default)]
pub struct EngineConfig {
    pub input_id: Option<String>,
    pub output_id: Option<String>,
    pub monitor_id: Option<String>,
}

pub struct Engine {
    worker: Option<JoinHandle<()>>,
    streams: Vec<Stream>,
    stop: Arc<AtomicBool>,
    shared: Arc<Shared>,
}

impl Engine {
    /// Resolve devices, open input/output(/monitor) streams and start processing.
    /// The worker calibrates for 1.5 s before producing audio (state = Calibrating).
    pub fn start(config: EngineConfig, voice: VoiceParams, bypass: bool) -> Result<Self, String> {
        let lists = devices::enumerate()?;
        let input_id = devices::resolve_id(
            config.input_id.as_deref(),
            &lists.inputs,
            lists.default_input.as_deref(),
        )
        .ok_or_else(|| "no microphone / input device found".to_string())?;
        let output_id = devices::resolve_id(
            config.output_id.as_deref(),
            &lists.outputs,
            lists.default_output.as_deref(),
        )
        .ok_or_else(|| "no speaker / output device found".to_string())?;
        let monitor_id = match config.monitor_id.as_deref() {
            Some(id) if lists.outputs.iter().any(|d| d.id == id) => Some(id.to_string()),
            Some(id) => return Err(format!("monitor output device is no longer available: {id}")),
            None => None,
        };

        let host = cpal::default_host();
        let input_device = device_by_id(&host, &input_id, "input")?;
        let output_device = device_by_id(&host, &output_id, "output")?;
        let monitor_device = match &monitor_id {
            Some(id) => Some(device_by_id(&host, id, "monitor")?),
            None => None,
        };

        let input_supported = input_device
            .default_input_config()
            .map_err(|e| format!("failed to get default input config: {e}"))?;
        let output_supported = output_device
            .default_output_config()
            .map_err(|e| format!("failed to get default output config: {e}"))?;
        if !is_supported_format(input_supported.sample_format()) {
            return Err(format!(
                "input device uses unsupported sample format '{}'",
                input_supported.sample_format()
            ));
        }
        if !is_supported_format(output_supported.sample_format()) {
            return Err(format!(
                "output device uses unsupported sample format '{}'",
                output_supported.sample_format()
            ));
        }
        let monitor_supported = match &monitor_device {
            Some(dev) => {
                let cfg = dev
                    .default_output_config()
                    .map_err(|e| format!("failed to get default monitor config: {e}"))?;
                if !is_supported_format(cfg.sample_format()) {
                    return Err(format!(
                        "monitor device uses unsupported sample format '{}'",
                        cfg.sample_format()
                    ));
                }
                Some(cfg)
            }
            None => None,
        };

        let in_rate = input_supported.sample_rate();
        let out_rate = output_supported.sample_rate();
        let monitor_rate = monitor_supported.as_ref().map(|c| c.sample_rate());
        let input_chunk = if in_rate == SR as u32 {
            HOP
        } else {
            ((in_rate as usize) / 100).max(1)
        };

        let (in_prod, in_cons) = RingBuffer::<f32>::new((in_rate as usize).max(48_000));
        let (out_prod, out_cons) = RingBuffer::<f32>::new((out_rate as usize * 2).max(96_000));
        let (mon_prod, mon_cons) = match (monitor_rate, monitor_id.is_some()) {
            (Some(rate), true) => {
                let (p, c) = RingBuffer::<f32>::new((rate as usize * 2).max(96_000));
                (Some((p, rate)), Some(c))
            }
            _ => (None, None),
        };

        let shared = Arc::new(Shared::new(voice, bypass));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_args = WorkerArgs {
            input_consumer: in_cons,
            output_producer: out_prod,
            monitor: mon_prod.map(|(producer, rate)| WorkerMonitor { producer, rate }),
            in_rate,
            out_rate,
            input_chunk,
            shared: shared.clone(),
            stop: stop.clone(),
        };
        let worker = thread::Builder::new()
            .name("voxpure-worker".to_string())
            .spawn(move || worker_entry(worker_args))
            .map_err(|e| format!("failed to spawn audio worker: {e}"))?;
        let worker_thread = worker.thread().clone();
        let worker_thread_cb = worker_thread.clone();

        let shared_in = shared.clone();
        let shared_out = shared.clone();
        let built = (|| -> Result<Vec<Stream>, String> {
            let input_stream = build_input_any(
                &input_device,
                &input_supported,
                in_prod,
                worker_thread_cb,
                &shared_in,
                "input",
            )?;
            let output_stream = build_output_any(
                &output_device,
                &output_supported,
                out_cons,
                &shared_out,
                true,
                "output",
            )?;
            let mut streams = vec![input_stream, output_stream];
            if let (Some(dev), Some(cfg), Some(cons)) =
                (monitor_device.as_ref(), monitor_supported.as_ref(), mon_cons)
            {
                streams.push(build_output_any(
                    dev,
                    cfg,
                    cons,
                    &shared_out,
                    false,
                    "monitor",
                )?);
            }
            Ok(streams)
        })();

        let mut streams = match built {
            Ok(s) => s,
            Err(e) => {
                stop.store(true, Ordering::SeqCst);
                worker_thread.unpark();
                let _ = worker.join();
                return Err(e);
            }
        };
        for stream in &streams {
            if let Err(e) = stream.play() {
                stop.store(true, Ordering::SeqCst);
                worker_thread.unpark();
                let _ = worker.join();
                return Err(format!("failed to start audio stream: {e}"));
            }
        }
        streams.shrink_to_fit();
        Ok(Self { worker: Some(worker), streams, stop, shared })
    }

    pub fn shared(&self) -> Arc<Shared> {
        self.shared.clone()
    }

    pub fn is_running(&self) -> bool {
        self.worker.is_some()
    }

    /// Stop the worker, then drop the streams. Safe to call multiple times.
    pub fn stop(&mut self) {
        if let Some(handle) = self.worker.take() {
            self.stop.store(true, Ordering::SeqCst);
            handle.thread().unpark();
            let _ = handle.join();
        }
        self.streams.clear();
        self.shared.set_state(EngineState::Stopped);
    }

    /// Detect worker/stream failure. On error the engine is stopped and the message returned.
    pub fn poll(&mut self) -> Result<(), String> {
        if let Some(err) = self.shared.take_error() {
            self.stop();
            return Err(err);
        }
        if let Some(handle) = &self.worker {
            if handle.is_finished() {
                self.stop();
                return Err("audio worker stopped unexpectedly".to_string());
            }
        }
        Ok(())
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Rough end-to-end latency estimate (input chunk wait + one hop + model lookahead + limiter + output buffer + resampler rounding).
pub fn estimate_latency_ms(
    in_rate: u32,
    out_rate: u32,
    input_chunk: usize,
    lookahead_frames: usize,
) -> f32 {
    let in_wait = input_chunk as f32 * 1000.0 / in_rate.max(1) as f32;
    let hop_ms = HOP as f32 * 1000.0 / SR as f32;
    let model_ms = lookahead_frames as f32 * hop_ms;
    let out_buffer_ms = 10.0;
    let in_resample_ms = if in_rate == SR as u32 { 0.0 } else { 5.0 };
    let out_resample_ms = if out_rate == SR as u32 { 0.0 } else { 5.0 };
    in_wait + hop_ms + model_ms + LIMITER_LOOKAHEAD_MS + out_buffer_ms + in_resample_ms + out_resample_ms
}

fn is_supported_format(f: SampleFormat) -> bool {
    matches!(
        f,
        SampleFormat::F32 | SampleFormat::I16 | SampleFormat::I32 | SampleFormat::U16 | SampleFormat::I8
    )
}

fn device_by_id<H: HostTrait>(host: &H, id: &str, role: &str) -> Result<H::Device, String> {
    let parsed: cpal::DeviceId = id
        .parse()
        .map_err(|e| format!("invalid {role} device id '{id}': {e}"))?;
    host.device_by_id(&parsed)
        .ok_or_else(|| format!("{role} device not found: {id}"))
}

struct WorkerMonitor {
    producer: Producer<f32>,
    rate: u32,
}

struct WorkerArgs {
    input_consumer: Consumer<f32>,
    output_producer: Producer<f32>,
    monitor: Option<WorkerMonitor>,
    in_rate: u32,
    out_rate: u32,
    input_chunk: usize,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
}

fn worker_entry(args: WorkerArgs) {
    let shared = args.shared.clone();
    if let Err(e) = worker_main(args) {
        shared.set_error(e);
    }
}

fn worker_main(args: WorkerArgs) -> Result<(), String> {
    let WorkerArgs {
        mut input_consumer,
        mut output_producer,
        monitor,
        in_rate,
        out_rate,
        input_chunk,
        shared,
        stop,
    } = args;

    let mut input_resampler = StreamResampler::new(in_rate, SR as u32, input_chunk)?;
    let mut output_resampler = StreamResampler::new(SR as u32, out_rate, HOP)?;
    let (mut monitor_producer, mut monitor_resampler) = match monitor {
        Some(m) => {
            let r = StreamResampler::new(SR as u32, m.rate, HOP)?;
            (Some(m.producer), Some(r))
        }
        None => (None, None),
    };

    let mut chunk_in = vec![0.0f32; input_chunk];
    let mut queue48: VecDeque<f32> = VecDeque::with_capacity(4 * HOP + 1024);
    let mut hop_in = [0.0f32; HOP];
    let mut hop_out = [0.0f32; HOP];
    let mut pipeline: Option<Pipeline> = None;
    let mut active_cal = Calibration::fallback();
    let mut calibrating = true;
    let mut cal_blocks: Vec<CalBlock> = Vec::with_capacity(CAL_BLOCKS);
    shared.cal_valid.store(false, Ordering::Relaxed);
    shared.cal_progress.store(0, Ordering::Relaxed);
    shared.set_state(EngineState::Calibrating);

    while !stop.load(Ordering::Relaxed) {
        let mut did_work = false;
        while input_consumer.slots() >= input_chunk && !stop.load(Ordering::Relaxed) {
            for slot in chunk_in.iter_mut() {
                *slot = input_consumer.pop().unwrap_or(0.0);
            }
            {
                let produced = input_resampler.process(&chunk_in)?;
                queue48.extend(produced.iter().copied());
            }
            did_work = true;

            while queue48.len() >= HOP && !stop.load(Ordering::Relaxed) {
                for slot in hop_in.iter_mut() {
                    *slot = queue48.pop_front().unwrap_or(0.0);
                }
                let in_peak = hop_in.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
                store_f32(
                    &shared.input_peak_db,
                    if in_peak > 0.0 { lin_to_db(in_peak) } else { -120.0 },
                );

                let (voice, bypass, want_recal) = {
                    let mut ctrl = shared.control.lock().unwrap_or_else(|p| p.into_inner());
                    let want = ctrl.recalibrate;
                    ctrl.recalibrate = false;
                    (ctrl.voice.clone(), ctrl.bypass, want)
                };
                if want_recal && !calibrating {
                    calibrating = true;
                    cal_blocks.clear();
                    shared.cal_valid.store(false, Ordering::Relaxed);
                    shared.cal_progress.store(0, Ordering::Relaxed);
                    shared.set_state(EngineState::Calibrating);
                }

                if calibrating {
                    cal_blocks.push(block_levels(&hop_in));
                    shared.cal_progress.store(cal_blocks.len() as u32, Ordering::Relaxed);
                    if cal_blocks.len() >= CAL_BLOCKS {
                        let cal = Calibration::from_blocks(&cal_blocks);
                        active_cal = cal;
                        store_calibration(&shared, &cal);
                        shared.cal_valid.store(true, Ordering::Relaxed);
                        if let Some(p) = pipeline.as_mut() {
                            p.update(&voice, &active_cal);
                            p.set_bypass(bypass);
                        } else {
                            let mut p = Pipeline::new(voice, active_cal, bypass)?;
                            let est = estimate_latency_ms(
                                in_rate,
                                out_rate,
                                input_chunk,
                                p.lookahead_frames(),
                            );
                            store_f32(&shared.latency_ms, est);
                            p.set_bypass(bypass);
                            pipeline = Some(p);
                        }
                        calibrating = false;
                        shared.set_state(EngineState::Running);
                    }
                    continue;
                }

                let p = pipeline
                    .as_mut()
                    .ok_or_else(|| "internal error: pipeline not initialized".to_string())?;
                p.update(&voice, &active_cal);
                p.set_bypass(bypass);

                let t0 = Instant::now();
                p.process_hop(&hop_in, &mut hop_out)?;
                let elapsed_ms = t0.elapsed().as_secs_f32() * 1000.0;
                store_f32(&shared.proc_load_pct, (elapsed_ms / 10.0) * 100.0);

                let out_peak = hop_out.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
                store_f32(
                    &shared.output_peak_db,
                    if out_peak > 0.0 { lin_to_db(out_peak) } else { -120.0 },
                );

                {
                    let produced = output_resampler.process(&hop_out)?;
                    push_all(&mut output_producer, produced, &shared.dropped_output);
                }
                if let (Some(prod), Some(res)) =
                    (monitor_producer.as_mut(), monitor_resampler.as_mut())
                {
                    let produced = res.process(&hop_out)?;
                    push_all(prod, produced, &shared.dropped_output);
                }
            }
        }
        if !did_work && !stop.load(Ordering::Relaxed) {
            thread::park_timeout(Duration::from_millis(2));
        }
    }
    Ok(())
}

fn push_all(producer: &mut Producer<f32>, samples: &[f32], dropped: &AtomicU64) {
    let mut d = 0u64;
    for &s in samples {
        if producer.push(s).is_err() {
            d += 1;
        }
    }
    if d > 0 {
        dropped.fetch_add(d, Ordering::Relaxed);
    }
}

fn build_input_typed<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    channels: u16,
    mut producer: Producer<f32>,
    worker: thread::Thread,
    shared: &Arc<Shared>,
    label: &'static str,
) -> Result<Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let channels = channels.max(1) as usize;
    let shared_cb = shared.clone();
    let shared_err = shared.clone();
    let err_fn = move |err| {
        shared_err.stream_errors.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut w) = shared_err.stream_warning.lock() {
            *w = Some(format!("{label}: {err}"));
        }
    };
    device
        .build_input_stream::<T, _, _>(
            config.clone(),
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                let mut dropped = 0u64;
                for frame in data.chunks(channels) {
                    let mut sum = 0.0f32;
                    for &s in frame {
                        sum += f32::from_sample(s);
                    }
                    let mono = if frame.is_empty() { 0.0 } else { sum / frame.len() as f32 };
                    if producer.push(mono).is_err() {
                        dropped += 1;
                    }
                }
                if dropped > 0 {
                    shared_cb.dropped_input.fetch_add(dropped, Ordering::Relaxed);
                }
                worker.unpark();
            },
            err_fn,
            None,
        )
        .map_err(|e| format!("failed to build {label} stream: {e}"))
}

fn build_output_typed<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    channels: u16,
    mut consumer: Consumer<f32>,
    shared: &Arc<Shared>,
    count_underruns: bool,
    label: &'static str,
) -> Result<Stream, String>
where
    T: SizedSample + Send + 'static + FromSample<f32>,
{
    let channels = channels.max(1) as usize;
    let shared_cb = shared.clone();
    let shared_err = shared.clone();
    let err_fn = move |err| {
        shared_err.stream_errors.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut w) = shared_err.stream_warning.lock() {
            *w = Some(format!("{label}: {err}"));
        }
    };
    device
        .build_output_stream::<T, _, _>(
            config.clone(),
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let mut had_underrun = false;
                for frame in data.chunks_mut(channels) {
                    let sample = match consumer.pop() {
                        Ok(v) if v.is_finite() => v.clamp(-1.0, 1.0),
                        Ok(_) => 0.0,
                        Err(_) => {
                            had_underrun = true;
                            0.0
                        }
                    };
                    let out = T::from_sample(sample);
                    for slot in frame.iter_mut() {
                        *slot = out;
                    }
                }
                if had_underrun && count_underruns {
                    shared_cb.underruns.fetch_add(1, Ordering::Relaxed);
                }
            },
            err_fn,
            None,
        )
        .map_err(|e| format!("failed to build {label} stream: {e}"))
}

fn build_input_any(
    device: &cpal::Device,
    supported: &SupportedStreamConfig,
    producer: Producer<f32>,
    worker: thread::Thread,
    shared: &Arc<Shared>,
    label: &'static str,
) -> Result<Stream, String> {
    let config = supported.config();
    let channels = supported.channels();
    match supported.sample_format() {
        SampleFormat::F32 => build_input_typed::<f32>(device, &config, channels, producer, worker, shared, label),
        SampleFormat::I16 => build_input_typed::<i16>(device, &config, channels, producer, worker, shared, label),
        SampleFormat::I32 => build_input_typed::<i32>(device, &config, channels, producer, worker, shared, label),
        SampleFormat::U16 => build_input_typed::<u16>(device, &config, channels, producer, worker, shared, label),
        SampleFormat::I8 => build_input_typed::<i8>(device, &config, channels, producer, worker, shared, label),
        other => Err(format!("unsupported sample format '{other}' on {label}")),
    }
}

fn build_output_any(
    device: &cpal::Device,
    supported: &SupportedStreamConfig,
    consumer: Consumer<f32>,
    shared: &Arc<Shared>,
    count_underruns: bool,
    label: &'static str,
) -> Result<Stream, String> {
    let config = supported.config();
    let channels = supported.channels();
    match supported.sample_format() {
        SampleFormat::F32 => build_output_typed::<f32>(device, &config, channels, consumer, shared, count_underruns, label),
        SampleFormat::I16 => build_output_typed::<i16>(device, &config, channels, consumer, shared, count_underruns, label),
        SampleFormat::I32 => build_output_typed::<i32>(device, &config, channels, consumer, shared, count_underruns, label),
        SampleFormat::U16 => build_output_typed::<u16>(device, &config, channels, consumer, shared, count_underruns, label),
        SampleFormat::I8 => build_output_typed::<i8>(device, &config, channels, consumer, shared, count_underruns, label),
        other => Err(format!("unsupported sample format '{other}' on {label}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f32_atomic_roundtrip_preserves_values() {
        let a = AtomicU32::new(0);
        for v in [-120.0f32, -0.5, 0.0, 3.25, 100.0] {
            store_f32(&a, v);
            assert!((load_f32(&a) - v).abs() < 1e-6);
        }
    }

    #[test]
    fn state_labels_and_error_slot_work() {
        let s = Shared::new(VoiceParams::default(), false);
        assert_eq!(s.state(), EngineState::Starting);
        s.set_state(EngineState::Calibrating);
        assert_eq!(s.state().label(), "Calibrating room...");
        s.set_state(EngineState::Running);
        assert_eq!(s.state().label(), "Running");
        s.set_error("boom".to_string());
        assert_eq!(s.state(), EngineState::Error);
        assert_eq!(s.take_error().as_deref(), Some("boom"));
        assert_eq!(s.take_error(), None);
        let _ = s.warning();
    }

    #[test]
    fn latency_estimate_is_in_expected_range() {
        let est48 = estimate_latency_ms(48_000, 48_000, 480, 2);
        assert!((est48 - 51.5).abs() < 0.01, "est {est48}");
        let est44 = estimate_latency_ms(44_100, 44_100, 441, 2);
        assert!((est44 - 61.5).abs() < 0.01, "est {est44}");
        let est96 = estimate_latency_ms(96_000, 48_000, 960, 2);
        assert!((est96 - 56.5).abs() < 0.01, "est {est96}");
        let est_long = estimate_latency_ms(48_000, 44_100, 480, 8);
        assert!(est_long > 100.0 && est_long < 130.0, "est {est_long}");
    }

    #[test]
    fn calibration_snapshot_is_hidden_until_marked_valid() {
        let s = Shared::new(VoiceParams::default(), false);
        assert!(s.calibration_snapshot().is_none());
        let cal = Calibration::from_blocks(&[CalBlock { rms_db: -60.0, peak_db: -45.0 }; 20]);
        store_calibration(&s, &cal);
        assert!(s.calibration_snapshot().is_none());
        s.cal_valid.store(true, Ordering::Relaxed);
        assert_eq!(s.calibration_snapshot(), Some(cal));
    }
}
