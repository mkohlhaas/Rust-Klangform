use serde::{Deserialize, Serialize};
use std::f32::consts::PI;

pub const SAMPLE_RATE: f32 = 44100.0;
pub const NUM_MODES: usize = 46;
/// 3 global exciter params + 3 per-mode params (freq_detune, decay, gain)
pub const NUM_PARAMS: usize = 3 + NUM_MODES * 3;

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
    /// Fixed body cavity modes — stay at constant Hz regardless of MIDI pitch
    pub fixed_body_modes: Vec<Mode>,
    pub mallet_cutoff_hz: f32,
    pub strike_noise_mix: f32,
    pub exciter_gain: f32,
}

impl Default for ModalProfile {
    fn default() -> Self {
        // Metallic bell: 44 pitched modes + 4 fixed body cavity modes
        let root = 220.0;

        // 46 pitched modes with diverse inharmonic ratios (bell-like)
        let ratios: [f32; 46] = [
            1.00, 1.50, 2.00, 2.41, 2.98, 3.56, 4.01, 4.49,
            4.99, 5.42, 5.87, 6.34, 6.81, 7.30, 7.81, 8.25,
            8.71, 9.20, 9.71, 10.24, 10.79, 11.36, 11.95, 12.56,
            13.19, 13.84, 14.51, 15.20, 15.91, 16.64, 17.39, 18.16,
            18.95, 19.76, 20.59, 21.44, 22.31, 23.20, 24.11, 25.04,
            25.99, 26.96, 27.95, 28.96, 29.99, 31.04,
        ];
        let decays: [f32; 46] = [
            2.5, 2.2, 2.0, 1.8, 1.6, 1.5, 1.4, 1.3,
            1.2, 1.1, 1.0, 0.95, 0.9, 0.85, 0.8, 0.75,
            0.7, 0.65, 0.6, 0.55, 0.5, 0.45, 0.4, 0.35,
            0.32, 0.30, 0.28, 0.26, 0.24, 0.22, 0.20, 0.18,
            0.16, 0.14, 0.12, 0.10, 0.08, 0.07, 0.06, 0.05,
            0.04, 0.035, 0.03, 0.025, 0.02, 0.015,
        ];
        let gains: [f32; 46] = [
            1.0, 0.7, 0.5, 0.4, 0.35, 0.3, 0.25, 0.22,
            0.20, 0.18, 0.16, 0.14, 0.12, 0.11, 0.10, 0.09,
            0.08, 0.07, 0.06, 0.05, 0.04, 0.035, 0.03, 0.025,
            0.022, 0.020, 0.018, 0.016, 0.014, 0.012, 0.010, 0.008,
            0.007, 0.006, 0.005, 0.004, 0.003, 0.002, 0.0015, 0.001,
            0.0008, 0.0006, 0.0004, 0.0002, 0.0001, 0.00005,
        ];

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

        // 4 fixed body cavity modes — wooden/metallic body resonance that stays constant
        let fixed_body_modes = vec![
            Mode { freq_hz: 98.0,  decay_sec: 0.30, gain: 0.45 }, // Helmholtz air mode
            Mode { freq_hz: 196.0, decay_sec: 0.20, gain: 0.35 }, // top plate
            Mode { freq_hz: 415.0, decay_sec: 0.12, gain: 0.25 }, // upper bout
            Mode { freq_hz: 890.0, decay_sec: 0.08, gain: 0.15 }, // lower bout
        ];

        Self {
            root_freq_hz: root,
            modes,
            fixed_body_modes,
            mallet_cutoff_hz: 4000.0,
            strike_noise_mix: 0.25,
            exciter_gain: 0.005,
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
    // Pitched modes (transpose with MIDI note)
    z_re: Vec<f32>,
    z_im: Vec<f32>,
    pole_re: Vec<f32>,
    pole_im: Vec<f32>,
    gains_l: Vec<f32>,
    gains_r: Vec<f32>,
    // Fixed body cavity modes (constant Hz regardless of pitch)
    body_z_re: Vec<f32>,
    body_z_im: Vec<f32>,
    body_pole_re: Vec<f32>,
    body_pole_im: Vec<f32>,
    body_gains_l: Vec<f32>,
    body_gains_r: Vec<f32>,
    quad_spread: f32,
    mallet: MalletExciter,
    pub is_active: bool,
    release_damping: f32,
}

impl ModalVoice {
    pub fn new(profile: &ModalProfile, sample_rate: f32) -> Self {
        let n = profile.modes.len();
        let bn = profile.fixed_body_modes.len();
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

        // Fixed body cavity modes — pan is subtle, centered around stereo image
        let mut body_pole_re = Vec::with_capacity(bn);
        let mut body_pole_im = Vec::with_capacity(bn);
        let mut body_gains_l = Vec::with_capacity(bn);
        let mut body_gains_r = Vec::with_capacity(bn);

        for (i, mode) in profile.fixed_body_modes.iter().enumerate() {
            let omega = 2.0 * PI * mode.freq_hz / sample_rate;
            let r = 0.001_f32.powf(1.0 / (mode.decay_sec * sample_rate).max(1.0));
            body_pole_re.push(r * omega.cos());
            body_pole_im.push(r * omega.sin());

            // Body modes have gentle stereo spread
            let pan = (i as f32 - 1.5) * 0.25; // -0.375 to +0.375
            let angle = (pan + 1.0) * 0.25 * PI;
            let sqrt2 = std::f32::consts::SQRT_2;
            body_gains_l.push(mode.gain * angle.cos() * sqrt2);
            body_gains_r.push(mode.gain * angle.sin() * sqrt2);
        }

        Self {
            sample_rate,
            z_re: vec![0.0; n],
            z_im: vec![0.0; n],
            pole_re,
            pole_im,
            gains_l,
            gains_r,
            body_z_re: vec![0.0; bn],
            body_z_im: vec![0.0; bn],
            body_pole_re,
            body_pole_im,
            body_gains_l,
            body_gains_r,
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
        self.body_z_re.fill(0.0);
        self.body_z_im.fill(0.0);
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

        // Pitched modes (transpose with MIDI note)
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

        // Fixed body cavity modes (constant Hz, excited by same mallet strike)
        for m in 0..self.body_z_re.len() {
            let zr = self.body_z_re[m] * damp;
            let zi = self.body_z_im[m] * damp;
            let pr = self.body_pole_re[m];
            let pi = self.body_pole_im[m];

            let next_re = pr * zr - pi * zi + exc * 0.4; // body gets less exciter energy
            let next_im = pr * zi + pi * zr;

            self.body_z_re[m] = next_re;
            self.body_z_im[m] = next_im;

            sum_l += next_re * self.body_gains_l[m];
            sum_r += next_re * self.body_gains_r[m];
        }

        let is_silent = sum_l.abs() + sum_r.abs() < 1e-5
            && self.mallet.noise_env < 1e-5
            && self.z_re[0].abs() < 1e-5
            && (self.body_z_re.is_empty() || self.body_z_re[0].abs() < 1e-5);

        if is_silent {
            self.is_active = false;
        }

        (sum_l, sum_r)
    }

    /// Accumulate per-mode visualization data into the provided frame.
    /// Called once per audio buffer from the plugin's process() loop.
    pub fn accumulate_visualizer(&self, frame: &mut ModalVisualizerFrame, is_primary: bool) {
        if !self.is_active {
            return;
        }

        let sample_rate = self.sample_rate;

        for m in 0..self.z_re.len().min(frame.energies.len()) {
            // Instantaneous amplitude of complex resonator state z = z_re + i*z_im
            let mag = (self.z_re[m] * self.z_re[m] + self.z_im[m] * self.z_im[m]).sqrt();
            let avg_gain = 0.5 * (self.gains_l[m] + self.gains_r[m]);
            frame.energies[m] += mag * avg_gain * 4.0;

            if is_primary {
                // Recover frequency from complex pole angle: omega = atan2(pole_im, pole_re)
                let omega = self.pole_im[m].atan2(self.pole_re[m]).abs();
                frame.freqs_hz[m] = omega * sample_rate / (2.0 * PI);

                let total_lr = (self.gains_l[m] + self.gains_r[m]).max(1e-6);
                frame.pans[m] = (self.gains_r[m] - self.gains_l[m]) / total_lr;
            }
        }
    }

    pub fn render_offline(&mut self, num_samples: usize) -> Vec<(f32, f32)> {
        (0..num_samples).map(|_| self.tick()).collect()
    }
}

impl ModalVoice {
    /// Update control parameters without recreating the voice.
    /// Called at note-on and at control rate (~32 samples) for smooth glides.
    pub fn update_controls(&mut self, profile: &ModalProfile, ctrl: VoiceControlBlock, snap: bool) {
        // Apply inharmonicity warp to pitched mode frequencies around root
        let root = profile.root_freq_hz.max(20.0);
        let nyquist = self.sample_rate * 0.45;

        for (i, mode) in profile.modes.iter().enumerate() {
            if i >= self.z_re.len() {
                break;
            }

            // Warp ratio around 1.0 using inharmonicity
            let ratio = mode.freq_hz / root;
            let warped = 1.0 + (ratio - 1.0) * ctrl.inharmonicity;
            let freq = (root * warped).clamp(15.0, nyquist);

            let omega = 2.0 * PI * freq / self.sample_rate;

            // Decay scaling: higher pitches decay faster with key_damp
            let pitch_ratio = freq / root;
            let scaled_decay = (mode.decay_sec * ctrl.decay_scale)
                * pitch_ratio.powf(-ctrl.key_damp).clamp(0.15, 3.0);

            let r = 0.001_f32.powf(1.0 / (scaled_decay * self.sample_rate).max(1.0));

            self.pole_re[i] = r * omega.cos();
            self.pole_im[i] = r * omega.sin();

            // Pan: fundamental centered, upper modes spread
            let pan = if i == 0 {
                0.0
            } else {
                let side = if i % 2 == 0 { 1.0 } else { -1.0 };
                let spread = (i as f32 * 0.618_034).fract() * 0.5 + 0.5;
                let anchor = ((freq - 120.0) / 600.0).clamp(0.0, 1.0);
                side * spread * anchor * ctrl.stereo_width
            };

            let angle = (pan + 1.0) * 0.25 * PI;
            let sqrt2 = std::f32::consts::SQRT_2;
            self.gains_l[i] = mode.gain * angle.cos() * sqrt2;
            self.gains_r[i] = mode.gain * angle.sin() * sqrt2;

            if snap {
                self.z_re[i] = 0.0;
                self.z_im[i] = 0.0;
            }
        }

        // Fixed body cavity modes stay at constant Hz — only update pan/gain, not frequency
        let sqrt2 = std::f32::consts::SQRT_2;
        for (i, mode) in profile.fixed_body_modes.iter().enumerate() {
            if i >= self.body_z_re.len() {
                break;
            }

            let omega = 2.0 * PI * mode.freq_hz / self.sample_rate;
            let r = 0.001_f32.powf(1.0 / (mode.decay_sec * self.sample_rate).max(1.0));
            self.body_pole_re[i] = r * omega.cos();
            self.body_pole_im[i] = r * omega.sin();

            // Gentle stereo spread for body modes
            let pan = (i as f32 - 1.5) * 0.25 * ctrl.stereo_width;
            let angle = (pan + 1.0) * 0.25 * PI;
            self.body_gains_l[i] = mode.gain * angle.cos() * sqrt2;
            self.body_gains_r[i] = mode.gain * angle.sin() * sqrt2;

            if snap {
                self.body_z_re[i] = 0.0;
                self.body_z_im[i] = 0.0;
            }
        }

        self.quad_spread = ctrl.stereo_width * 0.22;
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

pub mod solver;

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

/// Four-corner morph bank. Corner order:
/// [0] = Top-Left (0,0), [1] = Top-Right (1,0),
/// [2] = Bottom-Left (0,1), [3] = Bottom-Right (1,1)
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MorphBank {
    pub corners: [ModalProfile; 4],
    pub labels: [String; 4],
}

impl Default for MorphBank {
    fn default() -> Self {
        // Corner A: Small brass bell — high pitch, bright, short decay
        let bell = ModalProfile {
            root_freq_hz: 330.0,
            modes: (0..46).map(|i| {
                let ratio = 1.0 + (i as f32) * 1.13;
                Mode {
                    freq_hz: 330.0 * ratio,
                    decay_sec: 1.2 / (1.0 + i as f32 * 0.15),
                    gain: 0.8 / (1.0 + i as f32 * 0.4),
                }
            }).collect(),
            fixed_body_modes: vec![
                Mode { freq_hz: 220.0, decay_sec: 0.4, gain: 0.5 },
                Mode { freq_hz: 440.0, decay_sec: 0.25, gain: 0.35 },
                Mode { freq_hz: 880.0, decay_sec: 0.12, gain: 0.2 },
                Mode { freq_hz: 1760.0, decay_sec: 0.05, gain: 0.1 },
            ],
            mallet_cutoff_hz: 6000.0,
            strike_noise_mix: 0.3,
            exciter_gain: 0.04,
        };

        // Corner B: Large bronze bell — low pitch, rich, long sustain
        let metal_bell = ModalProfile {
            root_freq_hz: 110.0,
            modes: (0..46).map(|i| {
                let ratio = 1.0 + (i as f32) * 0.85;
                Mode {
                    freq_hz: 110.0 * ratio,
                    decay_sec: 3.5 / (1.0 + i as f32 * 0.08),
                    gain: 1.0 / (1.0 + i as f32 * 0.3),
                }
            }).collect(),
            fixed_body_modes: vec![
                Mode { freq_hz: 55.0, decay_sec: 1.5, gain: 0.6 },
                Mode { freq_hz: 110.0, decay_sec: 0.9, gain: 0.45 },
                Mode { freq_hz: 220.0, decay_sec: 0.4, gain: 0.3 },
                Mode { freq_hz: 440.0, decay_sec: 0.18, gain: 0.15 },
            ],
            mallet_cutoff_hz: 4000.0,
            strike_noise_mix: 0.45,
            exciter_gain: 0.06,
        };

        // Corner C: Wooden marimba — harmonic, warm, percussive
        let wood_marimba = ModalProfile {
            root_freq_hz: 130.0,
            modes: (0..46).map(|i| {
                // Near-harmonic series (1:2:3:4...)
                let ratio = (i + 1) as f32 * 0.98;
                Mode {
                    freq_hz: 130.0 * ratio,
                    decay_sec: 0.9 / (1.0 + i as f32 * 0.25),
                    gain: 0.7 / (1.0 + i as f32 * 0.35),
                }
            }).collect(),
            fixed_body_modes: vec![
                Mode { freq_hz: 65.0, decay_sec: 0.3, gain: 0.5 },
                Mode { freq_hz: 130.0, decay_sec: 0.18, gain: 0.4 },
                Mode { freq_hz: 260.0, decay_sec: 0.1, gain: 0.25 },
                Mode { freq_hz: 520.0, decay_sec: 0.05, gain: 0.12 },
            ],
            mallet_cutoff_hz: 1500.0,
            strike_noise_mix: 0.15,
            exciter_gain: 0.03,
        };

        // Corner D: Crystal wine glass — inharmonic, very long, shimmering
        let glass_harmonica = ModalProfile {
            root_freq_hz: 440.0,
            modes: (0..46).map(|i| {
                // Inharmonic glass ratios
                let ratio = 1.0 + (i as f32) * 1.45;
                Mode {
                    freq_hz: 440.0 * ratio,
                    decay_sec: 6.0 / (1.0 + i as f32 * 0.06),
                    gain: 0.5 / (1.0 + i as f32 * 0.5),
                }
            }).collect(),
            fixed_body_modes: vec![
                Mode { freq_hz: 330.0, decay_sec: 2.0, gain: 0.4 },
                Mode { freq_hz: 660.0, decay_sec: 1.2, gain: 0.3 },
                Mode { freq_hz: 1320.0, decay_sec: 0.6, gain: 0.2 },
                Mode { freq_hz: 2640.0, decay_sec: 0.25, gain: 0.1 },
            ],
            mallet_cutoff_hz: 12000.0,
            strike_noise_mix: 0.05,
            exciter_gain: 0.08,
        };

        Self {
            corners: [bell, metal_bell, wood_marimba, glass_harmonica],
            labels: ["Bell".into(), "Metal".into(), "Marimba".into(), "Glass".into()],
        }
    }
}

/// Real-time modal spectrum visualization frame.
/// Published once per audio buffer (~60 FPS) via TripleBuffer for the egui editor.
#[derive(Clone, Copy, Debug)]
pub struct ModalVisualizerFrame {
    pub freqs_hz: [f32; 48],
    pub energies: [f32; 48],
    pub pans: [f32; 48],
}

impl Default for ModalVisualizerFrame {
    fn default() -> Self {
        Self {
            freqs_hz: [0.0; 48],
            energies: [0.0; 48],
            pans: [0.0; 48],
        }
    }
}

impl ModalProfile {
    /// Bilinear interpolation across 4 corner profiles.
    /// x = 0..1 (left to right), y = 0..1 (top to bottom)
    /// Frequencies/decays interpolate logarithmically; gains linearly.
    pub fn interpolate_bilinear_into(bank: &MorphBank, x: f32, y: f32, out: &mut ModalProfile) {
        let [a, b, c, d] = &bank.corners;
        let x = x.clamp(0.0, 1.0);
        let y = y.clamp(0.0, 1.0);

        let w_a = (1.0 - x) * (1.0 - y);
        let w_b = x * (1.0 - y);
        let w_c = (1.0 - x) * y;
        let w_d = x * y;

        let lin = |va: f32, vb: f32, vc: f32, vd: f32| -> f32 {
            va * w_a + vb * w_b + vc * w_c + vd * w_d
        };

        let log = |va: f32, vb: f32, vc: f32, vd: f32| -> f32 {
            (va.max(1e-5).ln() * w_a
                + vb.max(1e-5).ln() * w_b
                + vc.max(1e-5).ln() * w_c
                + vd.max(1e-5).ln() * w_d)
                .exp()
        };

        out.root_freq_hz = log(a.root_freq_hz, b.root_freq_hz, c.root_freq_hz, d.root_freq_hz);
        out.mallet_cutoff_hz = log(
            a.mallet_cutoff_hz,
            b.mallet_cutoff_hz,
            c.mallet_cutoff_hz,
            d.mallet_cutoff_hz,
        );
        out.strike_noise_mix = lin(
            a.strike_noise_mix,
            b.strike_noise_mix,
            c.strike_noise_mix,
            d.strike_noise_mix,
        );
        out.exciter_gain = lin(a.exciter_gain, b.exciter_gain, c.exciter_gain, d.exciter_gain);

        // Interpolate pitched modes
        let n = out.modes.len().min(a.modes.len()).min(b.modes.len()).min(c.modes.len()).min(d.modes.len());
        for i in 0..n {
            out.modes[i].freq_hz = log(
                a.modes[i].freq_hz,
                b.modes[i].freq_hz,
                c.modes[i].freq_hz,
                d.modes[i].freq_hz,
            );
            out.modes[i].decay_sec = log(
                a.modes[i].decay_sec,
                b.modes[i].decay_sec,
                c.modes[i].decay_sec,
                d.modes[i].decay_sec,
            );
            out.modes[i].gain = lin(
                a.modes[i].gain,
                b.modes[i].gain,
                c.modes[i].gain,
                d.modes[i].gain,
            );
        }

        // Interpolate fixed body cavity modes
        let bn = out.fixed_body_modes.len().min(a.fixed_body_modes.len()).min(b.fixed_body_modes.len()).min(c.fixed_body_modes.len()).min(d.fixed_body_modes.len());
        for i in 0..bn {
            out.fixed_body_modes[i].freq_hz = log(
                a.fixed_body_modes[i].freq_hz,
                b.fixed_body_modes[i].freq_hz,
                c.fixed_body_modes[i].freq_hz,
                d.fixed_body_modes[i].freq_hz,
            );
            out.fixed_body_modes[i].decay_sec = log(
                a.fixed_body_modes[i].decay_sec,
                b.fixed_body_modes[i].decay_sec,
                c.fixed_body_modes[i].decay_sec,
                d.fixed_body_modes[i].decay_sec,
            );
            out.fixed_body_modes[i].gain = lin(
                a.fixed_body_modes[i].gain,
                b.fixed_body_modes[i].gain,
                c.fixed_body_modes[i].gain,
                d.fixed_body_modes[i].gain,
            );
        }
    }
}

/// Real-time control block applied at note-on and control-rate updates.
#[derive(Clone, Copy, Debug)]
pub struct VoiceControlBlock {
    pub detune_cents: f32,
    pub decay_scale: f32,
    pub key_damp: f32,
    pub stereo_width: f32,
    pub inharmonicity: f32,
}

impl Default for VoiceControlBlock {
    fn default() -> Self {
        Self {
            detune_cents: 0.0,
            decay_scale: 1.0,
            key_damp: 0.45,
            stereo_width: 0.65,
            inharmonicity: 1.0,
        }
    }
}
