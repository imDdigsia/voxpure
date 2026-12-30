//! Real-time-safe DSP building blocks and the voice post chain.
use serde::{Deserialize, Serialize};

pub const SR: usize = 48_000;
pub const SR_F: f32 = 48_000.0;
pub const HOP: usize = 480;

#[inline]
pub fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

#[inline]
pub fn lin_to_db(lin: f32) -> f32 {
    20.0 * lin.max(1e-9).log10()
}

#[inline]
fn one_pole_coeff(ms: f32) -> f32 {
    (-1.0 / (ms.max(0.01) * 0.001 * SR_F)).exp()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiquadCoeffs {
    pub b0: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
}

impl BiquadCoeffs {
    pub fn identity() -> Self {
        Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 }
    }

    fn normalized(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Self {
        Self { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    fn w0(freq: f32) -> (f32, f32) {
        let w = std::f32::consts::TAU * freq.clamp(10.0, SR_F * 0.49) / SR_F;
        w.sin_cos()
    }

    pub fn highpass(freq: f32, q: f32) -> Self {
        let (sin, cos) = Self::w0(freq);
        let alpha = sin / (2.0 * q);
        Self::normalized((1.0 + cos) * 0.5, -(1.0 + cos), (1.0 + cos) * 0.5, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    pub fn lowpass(freq: f32, q: f32) -> Self {
        let (sin, cos) = Self::w0(freq);
        let alpha = sin / (2.0 * q);
        Self::normalized((1.0 - cos) * 0.5, 1.0 - cos, (1.0 - cos) * 0.5, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    pub fn peaking(freq: f32, q: f32, gain_db: f32) -> Self {
        let (sin, cos) = Self::w0(freq);
        let a = 10f32.powf(gain_db / 40.0);
        let alpha = sin / (2.0 * q);
        Self::normalized(
            1.0 + alpha * a,
            -2.0 * cos,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos,
            1.0 - alpha / a,
        )
    }

    pub fn high_shelf(freq: f32, gain_db: f32) -> Self {
        let (sin, cos) = Self::w0(freq);
        let a = 10f32.powf(gain_db / 40.0);
        let alpha = sin * 0.5 * std::f32::consts::SQRT_2;
        let tsa = 2.0 * a.sqrt() * alpha;
        Self::normalized(
            a * ((a + 1.0) + (a - 1.0) * cos + tsa),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
            a * ((a + 1.0) + (a - 1.0) * cos - tsa),
            (a + 1.0) - (a - 1.0) * cos + tsa,
            2.0 * ((a - 1.0) - (a + 1.0) * cos),
            (a + 1.0) - (a - 1.0) * cos - tsa,
        )
    }

    pub fn low_shelf(freq: f32, gain_db: f32) -> Self {
        let (sin, cos) = Self::w0(freq);
        let a = 10f32.powf(gain_db / 40.0);
        let alpha = sin * 0.5 * std::f32::consts::SQRT_2;
        let tsa = 2.0 * a.sqrt() * alpha;
        Self::normalized(
            a * ((a + 1.0) - (a - 1.0) * cos + tsa),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
            a * ((a + 1.0) - (a - 1.0) * cos - tsa),
            (a + 1.0) + (a - 1.0) * cos + tsa,
            -2.0 * ((a - 1.0) + (a + 1.0) * cos),
            (a + 1.0) + (a - 1.0) * cos - tsa,
        )
    }

    /// Magnitude response in dB at `freq` (Hz).
    pub fn response_db(&self, freq: f32) -> f32 {
        let w = std::f32::consts::TAU * freq / SR_F;
        let (sin1, cos1) = w.sin_cos();
        let (sin2, cos2) = (2.0 * w).sin_cos();
        let nr = self.b0 + self.b1 * cos1 + self.b2 * cos2;
        let ni = -(self.b1 * sin1 + self.b2 * sin2);
        let dr = 1.0 + self.a1 * cos1 + self.a2 * cos2;
        let di = -(self.a1 * sin1 + self.a2 * sin2);
        10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).log10()
    }
}

#[derive(Clone, Debug)]
pub struct Biquad {
    c: BiquadCoeffs,
    z1: f32,
    z2: f32,
}

impl Biquad {
    pub fn new(c: BiquadCoeffs) -> Self {
        Self { c, z1: 0.0, z2: 0.0 }
    }

    /// Change coefficients without clearing state.
    pub fn set_coeffs(&mut self, c: BiquadCoeffs) {
        self.c = c;
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.c.b0 * x + self.z1;
        self.z1 = self.c.b1 * x - self.c.a1 * y + self.z2;
        self.z2 = self.c.b2 * x - self.c.a2 * y;
        if self.z2.abs() < 1e-20 {
            self.z2 = 0.0;
        }
        if self.z1.abs() < 1e-20 {
            self.z1 = 0.0;
        }
        y
    }
}

#[derive(Clone, Debug)]
pub struct GainRamp {
    current: f32,
    target: f32,
    step: f32,
    remaining: usize,
}

impl GainRamp {
    pub fn new(initial_db: f32) -> Self {
        let g = db_to_lin(initial_db);
        Self { current: g, target: g, step: 0.0, remaining: 0 }
    }

    /// Ramp linearly (in linear gain) to `db` over `ramp_ms`.
    pub fn set_target_db(&mut self, db: f32, ramp_ms: f32) {
        let target = db_to_lin(db);
        if self.remaining == 0 && (target - self.target).abs() < 1e-9 {
            return;
        }
        let n = ((ramp_ms * 0.001 * SR_F).round() as usize).max(1);
        self.target = target;
        self.remaining = n;
        self.step = (target - self.current) / n as f32;
    }

    pub fn set_target_db_immediate(&mut self, db: f32) {
        let g = db_to_lin(db);
        self.current = g;
        self.target = g;
        self.step = 0.0;
        self.remaining = 0;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if self.remaining > 0 {
            self.current += self.step;
            self.remaining -= 1;
            if self.remaining == 0 {
                self.current = self.target;
            }
        }
        x * self.current
    }

    pub fn current_db(&self) -> f32 {
        lin_to_db(self.current)
    }
}

#[cfg(test)]
fn rms_db(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return -180.0;
    }
    let sum: f32 = samples.iter().map(|x| x * x).sum();
    lin_to_db((sum / samples.len() as f32).sqrt())
}

/// Static compressor gain (dB, <= 0) with a soft knee.
pub fn static_gain_db(level_db: f32, threshold_db: f32, ratio: f32, knee_db: f32) -> f32 {
    let over = level_db - threshold_db;
    let slope = 1.0 - 1.0 / ratio.max(1.0);
    if knee_db <= 0.0 {
        if over > 0.0 { -over * slope } else { 0.0 }
    } else if over <= -knee_db * 0.5 {
        0.0
    } else if over >= knee_db * 0.5 {
        -over * slope
    } else {
        let x = over + knee_db * 0.5;
        -slope * x * x / (2.0 * knee_db)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompParams {
    pub threshold_db: f32,
    pub ratio: f32,
    pub knee_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub makeup_db: f32,
    /// Slider amount 0..1; scales both gain reduction and makeup.
    pub amount: f32,
}

impl Default for CompParams {
    fn default() -> Self {
        Self {
            threshold_db: -20.0,
            ratio: 3.0,
            knee_db: 4.0,
            attack_ms: 10.0,
            release_ms: 120.0,
            makeup_db: 0.0,
            amount: 1.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Compressor {
    params: CompParams,
    env: f32,
    att_coef: f32,
    rel_coef: f32,
}

impl Compressor {
    pub fn new(params: CompParams) -> Self {
        let mut c = Self { params, env: 0.0, att_coef: 0.0, rel_coef: 0.0 };
        c.update_coeffs();
        c
    }

    pub fn set_params(&mut self, params: CompParams) {
        self.params = params;
        self.update_coeffs();
    }

    fn update_coeffs(&mut self) {
        self.att_coef = one_pole_coeff(self.params.attack_ms);
        self.rel_coef = one_pole_coeff(self.params.release_ms);
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let peak = x.abs();
        let c = if peak > self.env { self.att_coef } else { self.rel_coef };
        self.env = c * self.env + (1.0 - c) * peak;
        let level_db = lin_to_db(self.env);
        let gr_db = static_gain_db(level_db, self.params.threshold_db, self.params.ratio, self.params.knee_db);
        let amount = self.params.amount.clamp(0.0, 1.0);
        x * db_to_lin(gr_db * amount + self.params.makeup_db * amount)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExpanderParams {
    pub threshold_db: f32,
    pub ratio: f32,
    pub range_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub hold_ms: f32,
}

impl Default for ExpanderParams {
    fn default() -> Self {
        Self {
            threshold_db: -55.0,
            ratio: 2.0,
            range_db: 12.0,
            attack_ms: 5.0,
            release_ms: 120.0,
            hold_ms: 120.0,
        }
    }
}

/// Downward-expander gain (dB) for a given level. Never below `-range_db`.
pub fn expander_static_gain_db(level_db: f32, p: &ExpanderParams) -> f32 {
    if level_db >= p.threshold_db {
        0.0
    } else {
        ((level_db - p.threshold_db) * (p.ratio - 1.0)).max(-p.range_db)
    }
}

#[derive(Clone, Debug)]
pub struct Expander {
    params: ExpanderParams,
    env: f32,
    gain_db: f32,
    hold_left: usize,
    env_coef: f32,
    att_coef: f32,
    rel_coef: f32,
    hold_samples: usize,
}

impl Expander {
    pub fn new(params: ExpanderParams) -> Self {
        let mut e = Self {
            params,
            env: 0.0,
            gain_db: 0.0,
            hold_left: 0,
            env_coef: one_pole_coeff(1.0),
            att_coef: 0.0,
            rel_coef: 0.0,
            hold_samples: 0,
        };
        e.update_coeffs();
        e
    }

    pub fn set_params(&mut self, params: ExpanderParams) {
        self.params = params;
        self.update_coeffs();
    }

    fn update_coeffs(&mut self) {
        self.att_coef = one_pole_coeff(self.params.attack_ms);
        self.rel_coef = one_pole_coeff(self.params.release_ms);
        self.hold_samples = (self.params.hold_ms.max(0.0) * 0.001 * SR_F).round() as usize;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let peak = x.abs();
        self.env = self.env_coef * self.env + (1.0 - self.env_coef) * peak;
        let target = expander_static_gain_db(lin_to_db(self.env), &self.params);
        if target < self.gain_db {
            self.gain_db += (1.0 - self.att_coef) * (target - self.gain_db);
            self.hold_left = self.hold_samples;
        } else if self.hold_left > 0 {
            self.hold_left -= 1;
        } else {
            self.gain_db += (1.0 - self.rel_coef) * (target - self.gain_db);
        }
        x * db_to_lin(self.gain_db)
    }
}

pub const POST_CEILING_DB: f32 = -1.0;
pub const LIMITER_LOOKAHEAD_MS: f32 = 1.5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeEsserParams {
    /// Sidechain threshold on the high band (dBFS peak).
    pub threshold_db: f32,
    /// Maximum reduction at amount = 1 (dB).
    pub max_reduction_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    /// 0..1; scales maximum reduction.
    pub amount: f32,
}

impl Default for DeEsserParams {
    fn default() -> Self {
        Self { threshold_db: -28.0, max_reduction_db: 6.0, attack_ms: 1.0, release_ms: 40.0, amount: 0.5 }
    }
}

#[derive(Clone, Debug)]
pub struct DeEsser {
    params: DeEsserParams,
    lp1: Biquad,
    lp2: Biquad,
    hp1: Biquad,
    hp2: Biquad,
    env: f32,
    att_coef: f32,
    rel_coef: f32,
}

impl DeEsser {
    pub fn new(params: DeEsserParams) -> Self {
        let c = BiquadCoeffs::lowpass(5500.0, 0.7071);
        let c_hp = BiquadCoeffs::highpass(5500.0, 0.7071);
        let mut d = Self {
            params,
            lp1: Biquad::new(c),
            lp2: Biquad::new(c),
            hp1: Biquad::new(c_hp),
            hp2: Biquad::new(c_hp),
            env: 0.0,
            att_coef: 0.0,
            rel_coef: 0.0,
        };
        d.update_coeffs();
        d
    }

    pub fn set_params(&mut self, params: DeEsserParams) {
        self.params = params;
        self.update_coeffs();
    }

    fn update_coeffs(&mut self) {
        self.att_coef = one_pole_coeff(self.params.attack_ms);
        self.rel_coef = one_pole_coeff(self.params.release_ms);
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        // Complementary split: low = 4th-order Linkwitz-Riley lowpass, high = x - low.
        let low = self.lp2.process(self.lp1.process(x));
        let high = x - low;
        // Sidechain from a true high-pass branch: the x-low residual contains
        // phase-shift energy at mid frequencies that must not trigger reduction.
        let side = self.hp2.process(self.hp1.process(x));
        let peak = side.abs();
        let c = if peak > self.env { self.att_coef } else { self.rel_coef };
        self.env = c * self.env + (1.0 - c) * peak;
        let env_db = lin_to_db(self.env);
        let amount = self.params.amount.clamp(0.0, 1.0);
        let max_red = self.params.max_reduction_db * amount;
        let reduction_db = (env_db - self.params.threshold_db).max(0.0).min(max_red);
        low + high * db_to_lin(-reduction_db)
    }
}

/// Lookahead peak limiter: hard gain drop is applied L samples before the peak
/// reaches the output; release is a 50 ms one-pole toward the window target.
/// Invariant: output = delayed_x * gain, gain <= min(req in last L+1 samples).
#[derive(Clone, Debug)]
pub struct Limiter {
    ceiling: f32,
    delay: Vec<f32>,
    pos: usize,
    lookahead: usize,
    req_hist: Vec<f32>,
    req_pos: usize,
    gain: f32,
    release_coef: f32,
}

impl Limiter {
    pub fn new(ceiling_db: f32) -> Self {
        let ceiling = db_to_lin(ceiling_db);
        let lookahead = (LIMITER_LOOKAHEAD_MS * 0.001 * SR_F).round() as usize;
        Self {
            ceiling,
            delay: vec![0.0; lookahead.max(1)],
            pos: 0,
            lookahead,
            req_hist: vec![1.0; lookahead + 1],
            req_pos: 0,
            gain: 1.0,
            release_coef: one_pole_coeff(50.0),
        }
    }

    pub fn latency_samples(&self) -> usize {
        self.lookahead
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let delayed = if self.lookahead == 0 {
            x
        } else {
            let d = self.delay[self.pos];
            self.delay[self.pos] = x;
            self.pos += 1;
            if self.pos >= self.lookahead {
                self.pos = 0;
            }
            d
        };
        let req = if x.abs() > self.ceiling { self.ceiling / x.abs() } else { 1.0 };
        self.req_hist[self.req_pos] = req;
        self.req_pos += 1;
        if self.req_pos >= self.req_hist.len() {
            self.req_pos = 0;
        }
        let mut target = 1.0f32;
        for &r in &self.req_hist {
            if r < target {
                target = r;
            }
        }
        if target < self.gain {
            self.gain = target;
        } else {
            self.gain = target + (self.gain - target) * self.release_coef;
        }
        delayed * self.gain
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PresetId {
    NaturalClean,
    ClearVoice,
    LaptopMicRescue,
    UsbHeadsetMic,
    WarmPodcast,
}

impl Default for PresetId {
    fn default() -> Self {
        PresetId::ClearVoice
    }
}

impl PresetId {
    pub const ALL: [PresetId; 5] = [
        PresetId::NaturalClean,
        PresetId::ClearVoice,
        PresetId::LaptopMicRescue,
        PresetId::UsbHeadsetMic,
        PresetId::WarmPodcast,
    ];

    pub fn name(self) -> &'static str {
        match self {
            PresetId::NaturalClean => "Natural Clean",
            PresetId::ClearVoice => "Clear Voice",
            PresetId::LaptopMicRescue => "Laptop Mic Rescue",
            PresetId::UsbHeadsetMic => "USB/Headset Mic",
            PresetId::WarmPodcast => "Warm Podcast",
        }
    }

    pub fn from_name(s: &str) -> Option<PresetId> {
        let key = s.trim().to_ascii_lowercase().replace(' ', "-").replace('_', "-");
        match key.as_str() {
            "natural-clean" | "natural" => Some(PresetId::NaturalClean),
            "clear-voice" | "clear" => Some(PresetId::ClearVoice),
            "laptop-mic-rescue" | "laptop" => Some(PresetId::LaptopMicRescue),
            "usb/headset-mic" | "usb-headset-mic" | "usb-headset" => Some(PresetId::UsbHeadsetMic),
            "warm-podcast" | "podcast" => Some(PresetId::WarmPodcast),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preset {
    pub id: PresetId,
    pub hpf_hz: f32,
    pub dehonk_db: f32,
    pub clarity_db: f32,
    pub air_db: f32,
    pub warmth_db: f32,
    pub deess: f32,
    pub comp_threshold_db: f32,
    pub comp_ratio: f32,
    pub comp_makeup_db: f32,
    pub expander_range_db: f32,
    pub nr_default: f32,
    pub compression_default: f32,
}

impl Preset {
    pub fn for_id(id: PresetId) -> Self {
        match id {
            PresetId::NaturalClean => Preset {
                id,
                hpf_hz: 70.0,
                dehonk_db: 0.0,
                clarity_db: 0.0,
                air_db: 0.0,
                warmth_db: 0.0,
                deess: 0.0,
                comp_threshold_db: -20.0,
                comp_ratio: 3.0,
                comp_makeup_db: 0.0,
                expander_range_db: 6.0,
                nr_default: 50.0,
                compression_default: 0.0,
            },
            PresetId::ClearVoice => Preset {
                id,
                hpf_hz: 90.0,
                dehonk_db: 2.0,
                clarity_db: 3.0,
                air_db: 3.0,
                warmth_db: 0.0,
                deess: 50.0,
                comp_threshold_db: -20.0,
                comp_ratio: 3.0,
                comp_makeup_db: 3.0,
                expander_range_db: 12.0,
                nr_default: 65.0,
                compression_default: 100.0,
            },
            PresetId::LaptopMicRescue => Preset {
                id,
                hpf_hz: 100.0,
                dehonk_db: 3.5,
                clarity_db: 4.0,
                air_db: 4.5,
                warmth_db: -1.0,
                deess: 65.0,
                comp_threshold_db: -22.0,
                comp_ratio: 3.5,
                comp_makeup_db: 4.0,
                expander_range_db: 15.0,
                nr_default: 75.0,
                compression_default: 100.0,
            },
            PresetId::UsbHeadsetMic => Preset {
                id,
                hpf_hz: 90.0,
                dehonk_db: 2.5,
                clarity_db: 2.5,
                air_db: 2.5,
                warmth_db: 0.0,
                deess: 75.0,
                comp_threshold_db: -20.0,
                comp_ratio: 3.0,
                comp_makeup_db: 3.0,
                expander_range_db: 12.0,
                nr_default: 65.0,
                compression_default: 100.0,
            },
            PresetId::WarmPodcast => Preset {
                id,
                hpf_hz: 70.0,
                dehonk_db: 1.0,
                clarity_db: 2.0,
                air_db: 2.0,
                warmth_db: 2.5,
                deess: 40.0,
                comp_threshold_db: -20.0,
                comp_ratio: 3.0,
                comp_makeup_db: 3.0,
                expander_range_db: 10.0,
                nr_default: 55.0,
                compression_default: 100.0,
            },
        }
    }
}

fn sanitize_value(v: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if v.is_finite() { v.clamp(lo, hi) } else { fallback }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceParams {
    pub preset: PresetId,
    /// Noise Reduction slider 0..100.
    pub nr: f32,
    /// Clarity slider 0..100 (scales both presence and air).
    pub clarity: f32,
    /// Warmth offset in tenths of a dB, -30..30.
    pub warmth: f32,
    /// Compression slider 0..100.
    pub compression: f32,
    /// Output gain in dB, -12..12.
    pub output_gain_db: f32,
}

impl Default for VoiceParams {
    fn default() -> Self {
        Self::from_preset(PresetId::ClearVoice)
    }
}

impl VoiceParams {
    pub fn from_preset(id: PresetId) -> Self {
        let p = Preset::for_id(id);
        Self {
            preset: id,
            nr: p.nr_default,
            clarity: 100.0,
            warmth: 0.0,
            compression: p.compression_default,
            output_gain_db: 0.0,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::from_preset(self.preset);
    }

    pub fn sanitize(&mut self) {
        self.nr = sanitize_value(self.nr, 0.0, 100.0, 65.0);
        self.clarity = sanitize_value(self.clarity, 0.0, 100.0, 100.0);
        self.warmth = sanitize_value(self.warmth, -30.0, 30.0, 0.0);
        self.compression = sanitize_value(self.compression, 0.0, 100.0, 100.0);
        self.output_gain_db = sanitize_value(self.output_gain_db, -12.0, 12.0, 0.0);
    }

    pub fn is_custom(&self) -> bool {
        *self != Self::from_preset(self.preset)
    }
}

/// Noise Reduction slider (0..100) -> DeepFilterNet maximum attenuation in dB.
/// 0 -> 8 dB, 50 -> 20 dB, 100 -> 100 (libDF treats >= 100 as unlimited).
pub fn nr_to_atten_lim_db(nr: f32) -> f32 {
    let n = nr.clamp(0.0, 100.0);
    if n <= 50.0 {
        8.0 + (n / 50.0) * 12.0
    } else {
        20.0 + ((n - 50.0) / 50.0) * 80.0
    }
}

pub fn hp_filter_hz(voice: &VoiceParams) -> f32 {
    Preset::for_id(voice.preset).hpf_hz
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChainParams {
    pub dehonk_db: f32,
    pub clarity_db: f32,
    pub air_db: f32,
    pub warmth_db: f32,
    pub deess: DeEsserParams,
    pub comp: CompParams,
    pub expander: ExpanderParams,
    pub output_gain_db: f32,
}

/// Derive all post-chain parameters from the preset, sliders and calibration.
pub fn chain_params(voice: &VoiceParams, expander_threshold_db: f32) -> ChainParams {
    let p = Preset::for_id(voice.preset);
    let clarity_scale = (voice.clarity / 100.0).clamp(0.0, 1.0);
    ChainParams {
        dehonk_db: p.dehonk_db,
        clarity_db: p.clarity_db * clarity_scale,
        air_db: p.air_db * clarity_scale,
        warmth_db: p.warmth_db + voice.warmth / 10.0,
        deess: DeEsserParams { amount: (p.deess / 100.0).clamp(0.0, 1.0), ..Default::default() },
        comp: CompParams {
            threshold_db: p.comp_threshold_db,
            ratio: p.comp_ratio,
            knee_db: 4.0,
            attack_ms: 10.0,
            release_ms: 120.0,
            makeup_db: p.comp_makeup_db,
            amount: (voice.compression / 100.0).clamp(0.0, 1.0),
        },
        expander: ExpanderParams {
            threshold_db: expander_threshold_db,
            ratio: 2.0,
            range_db: p.expander_range_db,
            attack_ms: 5.0,
            release_ms: 120.0,
            hold_ms: 120.0,
        },
        output_gain_db: voice.output_gain_db,
    }
}

/// Fixed-order stateful post chain:
/// de-honk -> clarity -> air -> warmth -> de-esser -> compressor -> expander -> limiter -> output gain.
#[derive(Clone, Debug)]
pub struct PostChain {
    params: ChainParams,
    dehonk: Biquad,
    clarity: Biquad,
    air: Biquad,
    warmth: Biquad,
    deesser: DeEsser,
    compressor: Compressor,
    expander: Expander,
    limiter: Limiter,
    output_gain: GainRamp,
}

impl PostChain {
    pub fn new(params: ChainParams) -> Self {
        let output_gain = GainRamp::new(params.output_gain_db);
        let mut c = Self {
            dehonk: Biquad::new(BiquadCoeffs::identity()),
            clarity: Biquad::new(BiquadCoeffs::identity()),
            air: Biquad::new(BiquadCoeffs::identity()),
            warmth: Biquad::new(BiquadCoeffs::identity()),
            deesser: DeEsser::new(params.deess),
            compressor: Compressor::new(params.comp),
            expander: Expander::new(params.expander),
            limiter: Limiter::new(POST_CEILING_DB),
            output_gain,
            params: params.clone(),
        };
        c.apply_params();
        c
    }

    pub fn set_params(&mut self, params: ChainParams) {
        if params == self.params {
            return;
        }
        let gain_changed = (params.output_gain_db - self.params.output_gain_db).abs() > 1e-6;
        let new_gain_db = params.output_gain_db;
        self.params = params;
        self.apply_params();
        if gain_changed {
            self.output_gain.set_target_db(new_gain_db, 20.0);
        }
    }

    fn apply_params(&mut self) {
        let p = self.params.clone();
        self.dehonk.set_coeffs(BiquadCoeffs::peaking(300.0, 1.0, -p.dehonk_db));
        self.clarity.set_coeffs(BiquadCoeffs::peaking(3200.0, 1.1, p.clarity_db));
        self.air.set_coeffs(BiquadCoeffs::high_shelf(9000.0, p.air_db));
        self.warmth.set_coeffs(BiquadCoeffs::low_shelf(180.0, p.warmth_db));
        self.deesser.set_params(p.deess);
        self.compressor.set_params(p.comp);
        self.expander.set_params(p.expander);
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let x = self.dehonk.process(x);
        let x = self.clarity.process(x);
        let x = self.air.process(x);
        let x = self.warmth.process(x);
        let x = self.deesser.process(x);
        let x = self.compressor.process(x);
        let x = self.expander.process(x);
        let x = self.limiter.process(x);
        self.output_gain.process(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_near(actual: f32, expected: f32, tol: f32) {
        assert!((actual - expected).abs() <= tol, "expected {expected:.3}, got {actual:.3}");
    }

    #[test]
    fn highpass_is_minus_3db_at_cutoff_and_flat_in_passband() {
        let hp = BiquadCoeffs::highpass(90.0, 0.7071);
        assert_near(hp.response_db(90.0), -3.01, 0.15);
        assert_near(hp.response_db(1000.0), 0.0, 0.15);
        assert!(hp.response_db(30.0) < -15.0);
    }

    #[test]
    fn peaking_filter_hits_target_gain_at_center() {
        let boost = BiquadCoeffs::peaking(3200.0, 1.1, 4.0);
        assert_near(boost.response_db(3200.0), 4.0, 0.05);
        assert_near(boost.response_db(100.0), 0.0, 0.3);
        let cut = BiquadCoeffs::peaking(300.0, 1.0, -3.5);
        assert_near(cut.response_db(300.0), -3.5, 0.05);
    }

    #[test]
    fn shelves_reach_target_gain_in_stopband() {
        let air = BiquadCoeffs::high_shelf(9000.0, 3.0);
        assert!(air.response_db(20000.0) > 2.5 && air.response_db(20000.0) <= 3.05);
        assert_near(air.response_db(200.0), 0.0, 0.1);
        let warm = BiquadCoeffs::low_shelf(180.0, 2.5);
        assert!(warm.response_db(20.0) > 2.2 && warm.response_db(20.0) <= 2.55);
        assert_near(warm.response_db(5000.0), 0.0, 0.1);
    }

    #[test]
    fn biquad_matches_its_frequency_response_for_a_sine() {
        let c = BiquadCoeffs::peaking(1000.0, 1.0, 6.0);
        let mut b = Biquad::new(c);
        let mut peak = 0.0f32;
        let n = 48_000;
        for i in 0..n {
            let x = (std::f32::consts::TAU * 1000.0 * i as f32 / SR_F).sin();
            let y = b.process(x);
            if i > n - 4800 {
                peak = peak.max(y.abs());
            }
        }
        let measured_db = 20.0 * peak.log10();
        assert_near(measured_db, c.response_db(1000.0), 0.2);
    }

    #[test]
    fn gain_ramp_reaches_target_smoothly() {
        let mut g = GainRamp::new(0.0);
        g.set_target_db(6.0, 10.0); // 480 samples
        let first = g.process(1.0);
        assert!(first > 1.0 && first < 1.05, "first sample {first}");
        let mut last = 0.0;
        for _ in 0..479 {
            last = g.process(1.0);
        }
        assert_near(lin_to_db(last), 6.0, 0.02);
        assert_near(lin_to_db(g.process(1.0)), 6.0, 0.001);
    }
    #[test]
    fn compressor_static_curve_has_soft_knee() {
        assert_eq!(static_gain_db(-30.0, -20.0, 4.0, 6.0), 0.0);
        assert_near(static_gain_db(-17.0, -20.0, 4.0, 6.0), -2.25, 0.001);
        assert_near(static_gain_db(-10.0, -20.0, 4.0, 6.0), -7.5, 0.001);
        assert!(static_gain_db(-21.0, -20.0, 4.0, 6.0) < 0.0);
        assert_eq!(static_gain_db(-25.0, -20.0, 4.0, 6.0), 0.0);
        // soft knee starts at threshold - knee/2, so reduction at threshold is half-slope
        assert_near(static_gain_db(-20.0, -20.0, 4.0, 6.0), -0.5625, 0.001);
    }

    #[test]
    fn compressor_reduces_loud_sine_and_amount_zero_is_unity() {
        let mut c = Compressor::new(CompParams {
            threshold_db: -20.0,
            ratio: 4.0,
            knee_db: 4.0,
            attack_ms: 1.0,
            release_ms: 50.0,
            makeup_db: 0.0,
            amount: 1.0,
        });
        let amp = 0.5f32; // peak -6.02 dBFS, above threshold + knee/2 -> hard region
        let mut out = Vec::new();
        for i in 0..48_000 {
            let x = amp * (std::f32::consts::TAU * 1000.0 * i as f32 / SR_F).sin();
            out.push(c.process(x));
        }
        let tail = &out[24_000..];
        let out_rms_db = rms_db(tail);
        let expected_gr = static_gain_db(lin_to_db(amp), -20.0, 4.0, 4.0);
        let expected = lin_to_db(amp / std::f32::consts::SQRT_2) + expected_gr;
        assert_near(out_rms_db, expected, 0.8);

        let mut unity = Compressor::new(CompParams { amount: 0.0, ..Default::default() });
        for i in 0..1000 {
            let x = 0.7 * (i as f32 * 0.1).sin();
            assert_near(unity.process(x), x, 1e-6);
        }
    }

    #[test]
    fn expander_static_curve_is_bounded_by_range() {
        let p = ExpanderParams { threshold_db: -50.0, ratio: 2.0, range_db: 12.0, ..Default::default() };
        assert_eq!(expander_static_gain_db(-40.0, &p), 0.0);
        assert_eq!(expander_static_gain_db(-50.0, &p), 0.0);
        assert_near(expander_static_gain_db(-56.0, &p), -6.0, 1e-4);
        assert_near(expander_static_gain_db(-70.0, &p), -12.0, 1e-4);
    }

    #[test]
    fn expander_attenuates_noise_floor_without_muting_and_releases_on_voice() {
        let p = ExpanderParams {
            threshold_db: -50.0,
            ratio: 2.0,
            range_db: 12.0,
            attack_ms: 5.0,
            release_ms: 120.0,
            hold_ms: 120.0,
        };
        let mut e = Expander::new(p);
        let quiet_amp = db_to_lin(-70.0);
        let mut quiet_out = Vec::new();
        for i in 0..48_000 {
            let x = quiet_amp * (std::f32::consts::TAU * 1000.0 * i as f32 / SR_F).sin();
            quiet_out.push(e.process(x));
        }
        let quiet_in_db = lin_to_db(quiet_amp / std::f32::consts::SQRT_2);
        let quiet_out_db = rms_db(&quiet_out[24_000..]);
        assert_near(quiet_out_db - quiet_in_db, -12.0, 0.8);
        assert!(quiet_out[24_000..].iter().all(|x| x.abs() > 0.0), "expander must not mute");

        let loud_amp = 0.1f32;
        let mut loud_out = Vec::new();
        for i in 0..48_000 {
            let x = loud_amp * (std::f32::consts::TAU * 1000.0 * i as f32 / SR_F).sin();
            loud_out.push(e.process(x));
        }
        let loud_in_db = lin_to_db(loud_amp / std::f32::consts::SQRT_2);
        let loud_out_db = rms_db(&loud_out[36_000..]);
        assert_near(loud_out_db - loud_in_db, 0.0, 0.4);
    }
    fn tone_rms_db(samples: &[f32], start: usize) -> f32 {
        rms_db(&samples[start..])
    }

    #[test]
    fn deesser_tames_sibilance_but_not_voice_band() {
        let p = DeEsserParams { amount: 0.75, ..Default::default() };
        let run = |freq: f32| -> f32 {
            let mut d = DeEsser::new(p);
            let amp = 0.5f32;
            let mut input = Vec::new();
            let mut output = Vec::new();
            for i in 0..24_000 {
                let x = amp * (std::f32::consts::TAU * freq * i as f32 / SR_F).sin();
                input.push(x);
                output.push(d.process(x));
            }
            tone_rms_db(&output, 9600) - tone_rms_db(&input, 9600)
        };
        let high_change = run(7000.0);
        let low_change = run(1000.0);
        assert!(high_change < -3.0, "7 kHz should be reduced, got {high_change:.2} dB");
        assert!(low_change.abs() < 0.2, "1 kHz should be untouched, got {low_change:.2} dB");
    }

    #[test]
    fn limiter_never_exceeds_ceiling_for_impulse_and_hot_sine() {
        let ceiling = db_to_lin(POST_CEILING_DB);
        let mut lim = Limiter::new(POST_CEILING_DB);
        let mut out = Vec::new();
        for _ in 0..240 {
            out.push(lim.process(0.0));
        }
        out.push(lim.process(10.0));
        for _ in 0..4800 {
            out.push(lim.process(0.0));
        }
        for i in 0..24_000 {
            out.push(lim.process(1.5 * (std::f32::consts::TAU * 1000.0 * i as f32 / SR_F).sin()));
        }
        for _ in 0..4800 {
            out.push(lim.process(0.0));
        }
        let peak = out.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
        assert!(out.iter().all(|x| x.is_finite()));
        assert!(peak <= ceiling + 1e-5, "peak {peak:.6} exceeded ceiling {ceiling:.6}");
        assert!(peak > ceiling * 0.9, "limiter should actually engage, peak {peak:.6}");
    }

    #[test]
    fn limiter_is_a_clean_delay_for_quiet_signals_and_releases() {
        let mut lim = Limiter::new(POST_CEILING_DB);
        let l = lim.latency_samples();
        assert_eq!(l, 72);
        let input: Vec<f32> = (0..2000)
            .map(|i| 0.1 * (std::f32::consts::TAU * 440.0 * i as f32 / SR_F).sin())
            .collect();
        let out: Vec<f32> = input.iter().map(|&x| lim.process(x)).collect();
        for i in l + 10..input.len() {
            assert_near(out[i], input[i - l], 1e-6);
        }
        // slam it, then confirm release back to unity
        for i in 0..4800 {
            lim.process(2.0 * (std::f32::consts::TAU * 1000.0 * i as f32 / SR_F).sin());
        }
        for _ in 0..24_000 {
            lim.process(0.0);
        }
        // account for the 72-sample latency: the quiet probe emerges after the delay
        let mut after = 0.0;
        for _ in 0..200 {
            after = lim.process(0.05);
        }
        assert_near(after, 0.05, 0.01);
    }
    #[test]
    fn nr_mapping_is_piecewise_and_monotonic() {
        assert_near(nr_to_atten_lim_db(0.0), 8.0, 0.01);
        assert_near(nr_to_atten_lim_db(50.0), 20.0, 0.01);
        assert_near(nr_to_atten_lim_db(100.0), 100.0, 0.01);
        assert_near(nr_to_atten_lim_db(25.0), 14.0, 0.01);
        assert_near(nr_to_atten_lim_db(75.0), 60.0, 0.01);
        let mut prev = 0.0;
        for i in 0..=100 {
            let v = nr_to_atten_lim_db(i as f32);
            assert!(v > prev);
            prev = v;
        }
    }

    #[test]
    fn preset_defaults_and_custom_reset() {
        let v = VoiceParams::from_preset(PresetId::ClearVoice);
        assert!(!v.is_custom());
        assert_eq!(v.nr, 65.0);
        assert_eq!(v.compression, 100.0);
        assert_eq!(v.clarity, 100.0);
        let mut c = v.clone();
        c.nr = 90.0;
        assert!(c.is_custom());
        c.reset();
        assert_eq!(c, v);
        let natural = VoiceParams::from_preset(PresetId::NaturalClean);
        assert_eq!(natural.compression, 0.0);
        assert_eq!(natural.preset, PresetId::NaturalClean);
    }

    #[test]
    fn preset_names_parse_case_insensitively() {
        for id in PresetId::ALL {
            assert_eq!(PresetId::from_name(id.name()), Some(id));
            assert_eq!(PresetId::from_name(&id.name().to_lowercase()), Some(id));
        }
        assert_eq!(PresetId::from_name("laptop-mic-rescue"), Some(PresetId::LaptopMicRescue));
        assert_eq!(PresetId::from_name("nonsense"), None);
        assert_eq!(PresetId::from_name("Clear Voice"), Some(PresetId::ClearVoice));
    }

    #[test]
    fn chain_params_follow_slider_semantics() {
        let base = VoiceParams::from_preset(PresetId::ClearVoice);
        let p = chain_params(&base, -55.0);
        assert_near(p.dehonk_db, 2.0, 1e-6);
        assert_near(p.clarity_db, 3.0, 1e-6);
        assert_near(p.air_db, 3.0, 1e-6);
        assert_near(p.warmth_db, 0.0, 1e-6);
        assert_near(p.deess.amount, 0.5, 1e-6);
        assert_near(p.comp.amount, 1.0, 1e-6);
        assert_near(p.expander.threshold_db, -55.0, 1e-6);
        assert_near(p.expander.range_db, 12.0, 1e-6);

        let mut half = base.clone();
        half.clarity = 50.0;
        let hp = chain_params(&half, -50.0);
        assert_near(hp.clarity_db, 1.5, 1e-6);
        assert_near(hp.air_db, 1.5, 1e-6);
        assert_near(hp.expander.threshold_db, -50.0, 1e-6);

        let mut warm = VoiceParams::from_preset(PresetId::WarmPodcast);
        warm.warmth = 10.0; // +1.0 dB on top of preset +2.5 dB
        let wp = chain_params(&warm, -55.0);
        assert_near(wp.warmth_db, 3.5, 1e-5);

        let mut dry = base;
        dry.compression = 0.0;
        assert_near(chain_params(&dry, -55.0).comp.amount, 0.0, 1e-6);
        assert_near(hp_filter_hz(&dry), 90.0, 1e-6);
    }

    #[test]
    fn post_chain_limits_full_scale_sine_and_stays_finite() {
        let params = chain_params(&VoiceParams::from_preset(PresetId::ClearVoice), -55.0);
        let mut chain = PostChain::new(params);
        let ceiling = db_to_lin(POST_CEILING_DB);
        let mut out = Vec::with_capacity(33_600);
        for _ in 0..4800 {
            out.push(chain.process(0.0));
        }
        // Short hot transient: the 10 ms compressor attack cannot pre-empt it,
        // so the look-ahead limiter must be the stage that bounds this peak.
        for i in 0..240 {
            let x = 3.0 * (std::f32::consts::TAU * 1000.0 * i as f32 / SR_F).sin();
            out.push(chain.process(x));
        }
        for _ in 0..4800 {
            out.push(chain.process(0.0));
        }
        for i in 0..24_000 {
            let x = 1.5 * (std::f32::consts::TAU * 1000.0 * i as f32 / SR_F).sin();
            out.push(chain.process(x));
        }
        for _ in 0..4800 {
            out.push(chain.process(0.0));
        }
        let peak = out.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
        assert!(out.iter().all(|x| x.is_finite()));
        assert!(peak <= ceiling + 1e-4, "peak {peak:.6} > ceiling {ceiling:.6}");
        assert!(peak > ceiling * 0.8, "limiter should engage, peak {peak:.6}");
    }
}
