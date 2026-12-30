//! Real-time-safe DSP building blocks and the voice post chain.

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
}
