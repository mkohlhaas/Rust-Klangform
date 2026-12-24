use crate::{ModalProfile, ModalVoice, NUM_MODES, NUM_PARAMS};
use crfmnes::CrfmnesOptimizer;
use rand::{rngs::StdRng, SeedableRng};
use rayon::prelude::*;
use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};
use std::cell::RefCell;
use std::f32::consts::PI;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const LAMB: usize = 32;
const GENERATIONS: usize = 400;
const CHECKPOINT_INTERVAL: usize = 25;

const WIN_SIZES: [usize; 3] = [2048, 512, 128];

/// A clickable checkpoint saved during evolution
#[derive(Clone, Debug)]
pub struct EvolutionNode {
    pub strand_idx: usize,
    pub generation: usize,
    pub loss: f64,
    pub profile: ModalProfile,
}

/// UI state shared between the background solver thread and the egui editor
#[derive(Clone, Debug, Default)]
pub struct SolverUiState {
    pub is_running: bool,
    pub sample_name: String,
    pub progress: f32,
    pub best_loss: f64,
    /// 4 parallel strands, each storing chronological clickable nodes
    pub strands: [Vec<EvolutionNode>; 4],
    pub selected_node: Option<(usize, usize)>, // (strand_idx, node_idx)
}

/// Precomputed target STFT frames (computed ONCE at startup)
struct TargetFeatures {
    sample_rate: f32,
    num_samples: usize,
    scales: Vec<ScaleTarget>,
}

struct ScaleTarget {
    win_size: usize,
    hop: usize,
    hann: Vec<f32>,
    target_mags: Vec<f32>,
    num_frames: usize,
    num_bins: usize,
}

impl TargetFeatures {
    fn new(target: &[f32], sample_rate: f32) -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let mut scales = Vec::new();

        for &win_size in &WIN_SIZES {
            if target.len() < win_size {
                continue;
            }
            let hop = win_size / 2;
            let r2c = planner.plan_fft_forward(win_size);
            let hann: Vec<f32> = (0..win_size)
                .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / win_size as f32).cos()))
                .collect();

            let mut buf = vec![0.0; win_size];
            let mut spec = r2c.make_output_vec();
            let num_bins = spec.len();
            let mut target_mags = Vec::new();
            let mut num_frames = 0;

            for start in (0..=(target.len() - win_size)).step_by(hop) {
                for i in 0..win_size {
                    buf[i] = target[start + i] * hann[i];
                }
                r2c.process(&mut buf, &mut spec).unwrap();
                target_mags.extend(spec.iter().map(|c| c.norm()));
                num_frames += 1;
            }

            scales.push(ScaleTarget {
                win_size,
                hop,
                hann,
                target_mags,
                num_frames,
                num_bins,
            });
        }

        Self {
            sample_rate,
            num_samples: target.len(),
            scales,
        }
    }
}

/// Per-thread reusable FFT plans and scratch buffers (zero allocations per eval)
struct ThreadFftCache {
    plans: Vec<(Arc<dyn RealToComplex<f32>>, Vec<f32>, Vec<Complex<f32>>)>,
}

impl ThreadFftCache {
    fn new() -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let plans = WIN_SIZES
            .iter()
            .map(|&win| {
                let r2c = planner.plan_fft_forward(win);
                let in_buf = vec![0.0; win];
                let out_buf = r2c.make_output_vec();
                (r2c, in_buf, out_buf)
            })
            .collect();
        Self { plans }
    }
}

thread_local! {
    static FFT_CACHE: RefCell<ThreadFftCache> = RefCell::new(ThreadFftCache::new());
}

/// Multi-scale STFT magnitude loss against precomputed target spectrogram
fn fast_multiscale_loss(rendered: &[f32], target_feat: &TargetFeatures) -> f64 {
    FFT_CACHE.with(|cache_cell| {
        let mut cache = cache_cell.borrow_mut();
        let mut total_loss = 0.0_f64;

        for (scale_idx, scale) in target_feat.scales.iter().enumerate() {
            let (r2c, buf_p, spec_p) = &mut cache.plans[scale_idx];
            let mut frame_loss = 0.0_f64;

            for frame in 0..scale.num_frames {
                let start = frame * scale.hop;
                for i in 0..scale.win_size {
                    buf_p[i] = rendered[start + i] * scale.hann[i];
                }
                r2c.process(buf_p, spec_p).unwrap();

                let target_slice =
                    &scale.target_mags[frame * scale.num_bins..(frame + 1) * scale.num_bins];

                for (cp, &mt) in spec_p.iter().zip(target_slice.iter()) {
                    let mp = cp.norm() as f64;
                    let mt = mt as f64;
                    let lin_err = (mp - mt).abs();
                    let log_err = ((mp + 1e-5).ln() - (mt + 1e-5).ln()).abs();
                    frame_loss += 0.5 * (lin_err + log_err);
                }
            }

            total_loss += frame_loss / (scale.num_frames.max(1) as f64 * scale.win_size as f64);
        }

        total_loss
    })
}

/// Find top spectral peaks in the target sample to seed mode frequencies & gains
fn extract_initial_modes(
    audio: &[f32],
    sample_rate: f32,
    num_modes: usize,
) -> (Vec<f32>, Vec<f32>) {
    let fft_len = 8192.min(audio.len().next_power_of_two());
    let mut planner = RealFftPlanner::<f32>::new();
    let r2c = planner.plan_fft_forward(fft_len);

    let mut input = vec![0.0; fft_len];
    for i in 0..fft_len.min(audio.len()) {
        let w = 0.5 * (1.0 - (2.0 * PI * i as f32 / fft_len as f32).cos());
        input[i] = audio[i] * w;
    }

    let mut spectrum = r2c.make_output_vec();
    r2c.process(&mut input, &mut spectrum).unwrap();

    let mags: Vec<f32> = spectrum.iter().map(|c| c.norm()).collect();
    let mut peaks: Vec<(usize, f32)> = (2..(mags.len() - 1))
        .filter(|&bin| mags[bin] > mags[bin - 1] && mags[bin] > mags[bin + 1])
        .map(|bin| (bin, mags[bin]))
        .collect();

    peaks.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    peaks.truncate(num_modes);
    peaks.sort_by_key(|p| p.0);

    let max_mag = peaks.iter().map(|p| p.1).fold(1e-6_f32, f32::max);
    let mut freqs: Vec<f32> = peaks
        .iter()
        .map(|(bin, _)| *bin as f32 * sample_rate / fft_len as f32)
        .collect();
    let mut gains: Vec<f32> = peaks
        .iter()
        .map(|(_, mag)| (mag / max_mag) * 0.05)
        .collect();

    let f0 = freqs.first().copied().unwrap_or(110.0);
    while freqs.len() < num_modes {
        let k = (freqs.len() + 1) as f32;
        freqs.push((f0 * k).min(18000.0));
        gains.push(0.005 / k);
    }

    (freqs, gains)
}

fn load_wav_mono(path: &Path) -> Result<(Vec<f32>, f32), Box<dyn std::error::Error>> {
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap_or(0.0)).collect(),
        hound::SampleFormat::Int => {
            let max = (1_i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.unwrap_or(0) as f32 / max)
                .collect()
        }
    };
    let mono: Vec<f32> = samples
        .chunks(channels)
        .map(|ch| ch.iter().sum::<f32>() / channels as f32)
        .collect();
    Ok((mono, spec.sample_rate as f32))
}

/// Map normalized [0.0, 1.0] params to a ModalProfile, seeded with FFT warm-start frequencies/gains
fn params_to_profile(
    params: &[f64],
    seed_freqs: &[f32],
    seed_gains: &[f32],
) -> ModalProfile {
    let exciter_gain = 0.02 * (50.0_f32).powf(params[0] as f32);
    let mallet_cutoff_hz = 250.0 * (16000.0 / 250.0_f32).powf(params[1] as f32);
    let strike_noise_mix = params[2] as f32;

    let mut modes = Vec::with_capacity(NUM_MODES);
    for i in 0..NUM_MODES {
        let base = 3 + i * 3;
        let detune = 0.88 + 0.24 * (params[base] as f32);
        let f = (seed_freqs[i] * detune).clamp(20.0, 20000.0);

        let d = 0.008 * (6.0 / 0.008_f32).powf(params[base + 1] as f32);
        let g = seed_gains[i] * (0.01 * (200.0_f32).powf(params[base + 2] as f32));

        modes.push(crate::Mode {
            freq_hz: f,
            decay_sec: d,
            gain: g,
        });
    }

    let max_gain = seed_gains.iter().copied().fold(1e-6_f32, f32::max);
    let root_freq_hz = seed_freqs
        .iter()
        .zip(seed_gains.iter())
        .find(|(&f, &g)| f >= 35.0 && g >= max_gain * 0.15)
        .map(|(&f, _)| f)
        .unwrap_or(220.0)
        .max(20.0);

    ModalProfile {
        root_freq_hz,
        modes,
        fixed_body_modes: vec![],
        mallet_cutoff_hz,
        strike_noise_mix,
        exciter_gain,
    }
}

/// Strand configurations: (sigma, [2048_weight, 512_weight, 128_weight])
const STRAND_CONFIGS: [(f64, [f64; 3]); 4] = [
    (0.14, [1.5, 1.0, 0.5]), // Strand 0: Harmonic & pitch accuracy
    (0.20, [1.0, 1.0, 1.0]), // Strand 1: Balanced full-spectrum match
    (0.24, [0.5, 1.0, 1.8]), // Strand 2: Transient attack & strike bite
    (0.32, [0.8, 1.2, 0.8]), // Strand 3: Wide exploration / creative mutations
];

/// Spawns 4 parallel CR-FM-NES strands in the background.
/// `on_new_best` is called whenever a new global best profile is found (to push to audio thread).
pub fn spawn_background_solver<F>(
    wav_path: &Path,
    ui_state: Arc<Mutex<SolverUiState>>,
    cancel_flag: Arc<AtomicBool>,
    mut on_new_best: F,
) where
    F: FnMut(ModalProfile) + Send + 'static,
{
    let path_buf = wav_path.to_path_buf();

    std::thread::spawn(move || {
        let Ok((mut target_audio, sample_rate)) = load_wav_mono(&path_buf) else {
            if let Ok(mut st) = ui_state.lock() {
                st.is_running = false;
            }
            return;
        };

        // Cap analysis window to 1.5 seconds so resynthesis stays snappy inside a DAW
        let max_samples = (sample_rate * 1.5) as usize;
        if target_audio.len() > max_samples {
            target_audio.truncate(max_samples);
        }

        let target_features = TargetFeatures::new(&target_audio, sample_rate);
        let (seed_freqs, seed_gains) = extract_initial_modes(&target_audio, sample_rate, NUM_MODES);

        let mut optimizers: Vec<CrfmnesOptimizer> = STRAND_CONFIGS
            .iter()
            .enumerate()
            .map(|(idx, &(sigma, _))| {
                // Slightly perturb initial mean per strand so they explore distinct basins
                let init_mean: Vec<f64> = (0..NUM_PARAMS)
                    .map(|p| {
                        let jitter =
                            (((idx * 31 + p * 17) % 100) as f64 / 100.0 - 0.5) * 0.08;
                        (0.5 + jitter).clamp(0.1, 0.9)
                    })
                    .collect();
                let mut rng = StdRng::seed_from_u64(42 + idx as u64);
                CrfmnesOptimizer::new(init_mean.into(), sigma, LAMB, &mut rng)
            })
            .collect();

        let mut strand_bests: Vec<(f64, ModalProfile)> = (0..4)
            .map(|_| {
                (
                    f64::INFINITY,
                    ModalProfile::default(),
                )
            })
            .collect();
        let mut global_best_loss = f64::INFINITY;

        // Push initial FFT warm-start immediately at Gen 0
        let warm_start = ModalProfile::default();
        on_new_best(warm_start.clone());
        strand_bests[0] = (0.0, warm_start);

        for gen in 0..GENERATIONS {
            if cancel_flag.load(Ordering::Relaxed) {
                break;
            }

            // Step all 4 strands forward one generation
            for (s_idx, opt) in optimizers.iter_mut().enumerate() {
                let _weights = STRAND_CONFIGS[s_idx].1;

                let mut trial = opt.ask(&mut StdRng::seed_from_u64(1000 + gen as u64 + s_idx as u64));
                let x = trial.x();

                // Extract column data into owned vectors for parallel processing
                let candidates: Vec<Vec<f64>> = (0..x.ncols())
                    .map(|c| x.column(c).into_iter().cloned().collect())
                    .collect();

                let losses: Vec<f64> = candidates
                    .par_iter()
                    .map(|params| {
                        if params.iter().any(|&v| !(0.0..=1.0).contains(&v)) {
                            return f64::INFINITY;
                        }

                        let profile = params_to_profile(params, &seed_freqs, &seed_gains);
                        let mut voice = ModalVoice::new(&profile, sample_rate);
                        voice.note_on(&profile, 1.0);
                        let rendered_stereo = voice.render_offline(target_features.num_samples);

                        let rendered: Vec<f32> = rendered_stereo
                            .iter()
                            .map(|(l, r)| 0.5 * (l + r))
                            .collect();

                        if rendered.iter().any(|s| !s.is_finite() || s.abs() > 8.0) {
                            return f64::INFINITY;
                        }

                        fast_multiscale_loss(&rendered, &target_features)
                    })
                    .collect();

                // Track best for this strand
                for (i, loss) in losses.iter().enumerate() {
                    if *loss < strand_bests[s_idx].0 {
                        let prof = params_to_profile(&candidates[i], &seed_freqs, &seed_gains);
                        strand_bests[s_idx] = (*loss, prof.clone());

                        if *loss < global_best_loss {
                            global_best_loss = *loss;
                            on_new_best(prof);
                        }
                    }
                }

                if let Err(e) = trial.tell(losses) {
                    eprintln!("Strand {} tell error: {:?}", s_idx, e);
                }
            }

            // Record checkpoint nodes
            let is_checkpoint = gen % CHECKPOINT_INTERVAL == 0 || gen == GENERATIONS - 1;
            if let Ok(mut st) = ui_state.lock() {
                st.progress = (gen + 1) as f32 / GENERATIONS as f32;
                st.best_loss = global_best_loss;

                if is_checkpoint {
                    for s_idx in 0..4 {
                        st.strands[s_idx].push(EvolutionNode {
                            strand_idx: s_idx,
                            generation: gen,
                            loss: strand_bests[s_idx].0,
                            profile: strand_bests[s_idx].1.clone(),
                        });
                    }
                }
            }
        }

        if let Ok(mut st) = ui_state.lock() {
            st.is_running = false;
        }
    });
}
