use serde::{Deserialize, Serialize};
use std::f32::consts::PI;

pub const SAMPLE_RATE: f32 = 44100.0;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Mode {
    pub freq_hz: f32,
    pub decay_sec: f32,
    pub gain: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModalProfile {
    pub root_freq_hz: f32,
    pub modes: Vec<Mode>,
    pub mallet_cutoff_hz: f32,
    pub strike_noise_mix: f32,
    pub exciter_gain: f32,
}

impl Default for ModalProfile {
    fn default() -> Self {
        // Simple metallic bell: root + inharmonic partials
        let root = 220.0;
        let ratios = [1.0, 2.0, 2.98, 4.01, 5.42, 6.81, 8.25, 10.0];
        let decays = [2.0, 1.5, 1.0, 0.8, 0.6, 0.4, 0.3, 0.2];
        let gains = [1.0, 0.6, 0.4, 0.3, 0.2, 0.15, 0.1, 0.05];

        let modes = ratios
            .iter()
            .zip(decays.iter())
            .zip(gains.iter())
            .map(|((&r, &d), &g)| Mode {
                freq_hz: root * r,
                decay_sec: d,
                gain: g,
            })
            .collect();

        Self {
            root_freq_hz: root,
            modes,
            mallet_cutoff_hz: 4000.0,
            strike_noise_mix: 0.25,
            exciter_gain: 0.02,
        }
    }
}

/// Zero-allocation mallet exciter: raised-cosine contact pulse + noise knock
pub struct MalletExciter {
    sample_rate: f32,
    contact_phase: f32,
    contact_inc: f32,
    contact_active: bool,
    pulse_gain: f32,
    noise_env: f32,
    noise_decay_coeff: f32,
    noise_mix: f32,
    rng_state: u32,
    lp_state: f32,
    lp_alpha: f32,
}

impl MalletExciter {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            contact_phase: 0.0,
            contact_inc: 0.0,
            contact_active: false,
            pulse_gain: 1.0,
            noise_env: 0.0,
            noise_decay_coeff: 0.99,
            noise_mix: 0.25,
            rng_state: 0x6D2B_79F5,
            lp_state: 0.0,
            lp_alpha: 0.5,
        }
    }

    pub fn note_on(&mut self, velocity: f32, contact_ms: f32, knock_freq_hz: f32, exciter_gain: f32) {
        let vel = velocity.clamp(0.05, 1.0);
        let effective_contact_ms = contact_ms.clamp(0.3, 25.0);
        let contact_samples = (effective_contact_ms * 0.001 * self.sample_rate).max(2.0);
        self.contact_inc = 1.0 / contact_samples;
        self.contact_phase = 0.0;
        self.contact_active = true;
        self.pulse_gain = exciter_gain * vel;

        let noise_decay_samples = (effective_contact_ms * 1.4 * 0.001 * self.sample_rate).max(4.0);
        self.noise_decay_coeff = 0.001_f32.powf(1.0 / noise_decay_samples);
        self.noise_env = exciter_gain * vel;
        self.noise_mix = 0.25;

        let nyquist = self.sample_rate * 0.42;
        let cutoff = knock_freq_hz.clamp(120.0, nyquist);
        let dt = 1.0 / self.sample_rate;
        let rc = 1.0 / (2.0 * PI * cutoff);
        self.lp_alpha = dt / (rc + dt);
    }

    #[inline(always)]
    fn next_noise(&mut self) -> f32 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng_state = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    #[inline]
    pub fn tick(&mut self) -> f32 {
        if !self.contact_active && self.noise_env < 1e-5 {
            return 0.0;
        }

        let pulse = if self.contact_active {
            let val = 0.5 * (1.0 - (2.0 * PI * self.contact_phase).cos()) * self.pulse_gain;
            self.contact_phase += self.contact_inc;
            if self.contact_phase >= 1.0 {
                self.contact_active = false;
            }
            val
        } else {
            0.0
        };

        let raw_noise = self.next_noise() * self.noise_env;
        self.noise_env *= self.noise_decay_coeff;

        let raw_exc = pulse * (1.0 - self.noise_mix) + raw_noise * self.noise_mix * 2.5;
        self.lp_state += self.lp_alpha * (raw_exc - self.lp_state);
        self.lp_state
    }
}

/// Stereo complex resonator bank with frequency-anchored pan + quadrature phase dispersion.
///
/// Stereo model:
/// - Mode 0 (fundamental) stays centered (pan = 0).
/// - Upper modes alternate left/right with a golden-ratio spread that grows with frequency.
/// - `z_im` (90°-shifted quadrature) is blended into L (+) and R (−) for natural radiation.
/// - Summing L+R cancels the quadrature term, so mono playback stays clean.
pub struct ModalVoice {
    sample_rate: f32,
    z_re: Vec<f32>,
    z_im: Vec<f32>,
    pole_re: Vec<f32>,
    pole_im: Vec<f32>,
    gains_l: Vec<f32>,
    gains_r: Vec<f32>,
    quad_spread: f32,
    mallet: MalletExciter,
    is_active: bool,
    release_damping: f32,
}

impl ModalVoice {
    pub fn new(profile: &ModalProfile, sample_rate: f32) -> Self {
        let n = profile.modes.len();
        let mut pole_re = Vec::with_capacity(n);
        let mut pole_im = Vec::with_capacity(n);
        let mut gains_l = Vec::with_capacity(n);
        let mut gains_r = Vec::with_capacity(n);
        let stereo_width = 0.65;

        for (i, mode) in profile.modes.iter().enumerate() {
            let omega = 2.0 * PI * mode.freq_hz / sample_rate;
            let r = 0.001_f32.powf(1.0 / (mode.decay_sec * sample_rate).max(1.0));
            pole_re.push(r * omega.cos());
            pole_im.push(r * omega.sin());

            // Frequency-anchored pan: fundamental centered, upper modes spread across stereo field.
            let pan = if i == 0 {
                0.0
            } else {
                let side = if i % 2 == 0 { 1.0 } else { -1.0 };
                let spread_factor = (i as f32 * 0.618_034).fract() * 0.5 + 0.5;
                let freq_anchor = ((mode.freq_hz - 120.0) / 600.0).clamp(0.0, 1.0);
                side * spread_factor * freq_anchor * stereo_width
            };

            // Constant-power pan law
            let angle = (pan + 1.0) * 0.25 * PI;
            let sqrt2 = std::f32::consts::SQRT_2;
            gains_l.push(mode.gain * angle.cos() * sqrt2);
            gains_r.push(mode.gain * angle.sin() * sqrt2);
        }

        Self {
            sample_rate,
            z_re: vec![0.0; n],
            z_im: vec![0.0; n],
            pole_re,
            pole_im,
            gains_l,
            gains_r,
            quad_spread: stereo_width * 0.22,
            mallet: MalletExciter::new(sample_rate),
            is_active: false,
            release_damping: 1.0,
        }
    }

    pub fn note_on(&mut self, profile: &ModalProfile, velocity: f32) {
        self.is_active = true;
        self.release_damping = 1.0;
        self.z_re.fill(0.0);
        self.z_im.fill(0.0);
        self.mallet.note_on(
            velocity,
            3.0,
            profile.mallet_cutoff_hz,
            profile.exciter_gain,
        );
    }

    pub fn note_off(&mut self, damper: f32) {
        self.release_damping = 1.0 - (damper.clamp(0.0, 1.0) * 0.003);
    }

    #[inline]
    pub fn tick(&mut self) -> (f32, f32) {
        if !self.is_active {
            return (0.0, 0.0);
        }

        let exc = self.mallet.tick();
        let damp = self.release_damping;
        let alpha_quad = self.quad_spread;
        let mut sum_l = 0.0;
        let mut sum_r = 0.0;

        for m in 0..self.z_re.len() {
            let zr = self.z_re[m] * damp;
            let zi = self.z_im[m] * damp;
            let pr = self.pole_re[m];
            let pi = self.pole_im[m];

            let next_re = pr * zr - pi * zi + exc;
            let next_im = pr * zi + pi * zr;

            self.z_re[m] = next_re;
            self.z_im[m] = next_im;

            // Quadrature phase: z_im is 90° shifted from z_re.
            // Blend into L (+) and R (−) for natural acoustic radiation angle.
            let quad = if m == 0 {
                0.0
            } else if m % 2 == 0 {
                next_im * alpha_quad
            } else {
                -next_im * alpha_quad
            };

            sum_l += (next_re + quad) * self.gains_l[m];
            sum_r += (next_re - quad) * self.gains_r[m];
        }

        let is_silent = sum_l.abs() + sum_r.abs() < 1e-5
            && self.mallet.noise_env < 1e-5
            && self.z_re[0].abs() < 1e-5;

        if is_silent {
            self.is_active = false;
        }

        (sum_l, sum_r)
    }

    pub fn render_offline(&mut self, num_samples: usize) -> Vec<(f32, f32)> {
        (0..num_samples).map(|_| self.tick()).collect()
    }
}

pub fn save_wav_mono(path: &str, samples: &[f32], sample_rate: f32) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: sample_rate as u32,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for &s in samples {
        writer.write_sample(s.clamp(-1.0, 1.0)).unwrap();
    }
    writer.finalize().unwrap();
}

pub fn save_wav_stereo(path: &str, samples: &[(f32, f32)], sample_rate: f32) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: sample_rate as u32,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for &(l, r) in samples {
        writer.write_sample(l.clamp(-1.0, 1.0)).unwrap();
        writer.write_sample(r.clamp(-1.0, 1.0)).unwrap();
    }
    writer.finalize().unwrap();
}
