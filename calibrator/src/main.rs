use crfmnes::CrfmnesOptimizer;
use dsp_core::{ModalProfile, ModalVoice};
use nalgebra::DVector;
use rand::{rngs::StdRng, SeedableRng};
use rayon::prelude::*;
use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};
use std::cell::RefCell;
use std::env;
use std::f32::consts::PI;
use std::path::Path;
use std::sync::Arc;

/// 3 global exciter params + 3 per-mode params (freq_detune, decay, gain)
const NUM_PARAMS: usize = 3 + dsp_core::NUM_MODES * 3;
/// Population size per generation
const LAMB: usize = 32;

const WIN_SIZES: [usize; 3] = [2048, 512, 128];

/// Precomputed target STFT frames (computed ONCE at startup, shared read-only across threads)
struct TargetFeatures {
    sample_rate: f32,
    num_samples: usize,
    scales: Vec<ScaleTarget>,
}

struct ScaleTarget {
    win_size: usize,
    hop: usize,
    hann: Vec<f32>,
    /// Flattened STFT magnitudes: [frame_0_bins..., frame_1_bins...]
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

    // Pad remaining modes with harmonic multiples if fewer peaks were found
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

fn save_wav_mono(
    path: &str,
    samples: &[f32],
    sample_rate: f32,
) -> Result<(), Box<dyn std::error::Error>> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: sample_rate as u32,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec)?;
    for &s in samples {
        writer.write_sample(s.clamp(-1.0, 1.0))?;
    }
    writer.finalize()?;
    Ok(())
}

/// Map normalized [0.0, 1.0] params to a ModalProfile, seeded with FFT warm-start frequencies/gains
fn params_to_profile(
    params: &[f64],
    seed_freqs: &[f32],
    seed_gains: &[f32],
) -> ModalProfile {
    // Global exciter params (indices 0..3)
    let exciter_gain = 0.003 * (10.0_f32).powf(params[0] as f32);
    let mallet_cutoff_hz = 250.0 * (16000.0 / 250.0_f32).powf(params[1] as f32);
    let strike_noise_mix = params[2] as f32;

    let mut modes = Vec::with_capacity(dsp_core::NUM_MODES);
    for i in 0..dsp_core::NUM_MODES {
        let base = 3 + i * 3;
        // Allow +/- 12% fine detuning around the FFT-seeded peak frequency
        let detune = 0.88 + 0.24 * (params[base] as f32);
        let f = (seed_freqs[i] * detune).clamp(20.0, 20000.0);

        // Logarithmic decay time from 8ms to 6.0s
        let d = 0.008 * (6.0 / 0.008_f32).powf(params[base + 1] as f32);

        // Gain multiplier around the FFT peak amplitude
        let g = seed_gains[i] * (0.002 * (50.0_f32).powf(params[base + 2] as f32));

        modes.push(dsp_core::Mode {
            freq_hz: f,
            decay_sec: d,
            gain: g,
        });
    }

    // Estimate fundamental from lowest prominent mode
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

fn main() {
    let args: Vec<String> = env::args().collect();
    let wav_path = args
        .get(1)
        .expect("Usage: calibrator <target.wav>");

    let (target_audio, sample_rate) = load_wav_mono(Path::new(&wav_path)).expect("Failed to load WAV");
    let target_features = TargetFeatures::new(&target_audio, sample_rate);

    let (seed_freqs, seed_gains) = extract_initial_modes(&target_audio, sample_rate, dsp_core::NUM_MODES);
    println!(
        "Loaded {} ({} samples @ {} Hz, {} threads, {} modes)",
        wav_path,
        target_audio.len(),
        sample_rate,
        rayon::current_num_threads(),
        dsp_core::NUM_MODES
    );
    println!("Seed fundamental ~{:.1} Hz", seed_freqs[0]);

    // Configure CR-FM-NES over normalized [0.0, 1.0]^NUM_PARAMS
    let init_mean: DVector<f64> = vec![0.5; NUM_PARAMS].into();
    let sigma = 0.20;
    let lamb = LAMB;
    let mut rng = StdRng::seed_from_u64(42);

    let mut optimizer = CrfmnesOptimizer::new(init_mean, sigma, lamb, &mut rng);

    let generations = 400;
    let mut best_loss = f64::INFINITY;
    let mut best_params = vec![0.5; NUM_PARAMS];

    println!(
        "Running CR-FM-NES optimization ({} parameters, lambda={}, {} generations)...",
        NUM_PARAMS, lamb, generations
    );

    for gen in 0..generations {
        // 1. Ask for a new set of candidate sample points
        let mut trial = optimizer.ask(&mut rng);
        let x = trial.x();

        // Extract column data into owned vectors for parallel processing
        let candidates: Vec<Vec<f64>> = (0..x.ncols())
            .map(|c| x.column(c).into_iter().cloned().collect())
            .collect();

        // 2. Evaluate all candidates in parallel across CPU cores
        let losses: Vec<f64> = candidates
            .par_iter()
            .map(|params| {
                // Enforce [0.0, 1.0] box bounds via native infinite penalty
                if params.iter().any(|&v| !(0.0..=1.0).contains(&v)) {
                    return f64::INFINITY;
                }

                let profile = params_to_profile(params, &seed_freqs, &seed_gains);
                let mut voice = ModalVoice::new(&profile, sample_rate);
                voice.note_on(&profile, 1.0);
                let rendered_stereo = voice.render_offline(target_features.num_samples);

                // Mix to mono for comparison with target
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

        // Track best solution before telling
        for (i, loss) in losses.iter().enumerate() {
            if *loss < best_loss {
                best_loss = *loss;
                best_params = candidates[i].clone();
            }
        }

        // 3. Tell CR-FM-NES the fitness scores to update covariance
        if let Err(e) = trial.tell(losses) {
            eprintln!("Trial tell error: {:?}", e);
        }

        if gen % 50 == 0 || gen == generations - 1 {
            println!(
                "Gen {:>3}/{} | Best Loss: {:.5}",
                gen, generations, best_loss
            );
        }
    }

    // 4. Export calibrated JSON preset + resynthesized WAV
    let best_profile = params_to_profile(&best_params, &seed_freqs, &seed_gains);
    let json = serde_json::to_string_pretty(&best_profile).unwrap();
    std::fs::write("matched_preset.json", &json).unwrap();

    let mut final_voice = ModalVoice::new(&best_profile, sample_rate);
    final_voice.note_on(&best_profile, 1.0);
    let rendered_stereo = final_voice.render_offline(target_audio.len());
    let rendered_mono: Vec<f32> = rendered_stereo
        .iter()
        .map(|(l, r)| 0.5 * (l + r))
        .collect();
    save_wav_mono("resynthesized.wav", &rendered_mono, sample_rate).unwrap();

    println!("Done! Saved matched_preset.json and resynthesized.wav");
    println!("Best loss: {:.5}", best_loss);
}
