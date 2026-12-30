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
}
