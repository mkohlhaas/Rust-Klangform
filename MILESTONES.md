# Klangform — Milestone Plan (Personal Use)

**Project:** Klangform — Inverse Acoustic Modeling & 2D Physical Morphing Synthesizer  
**Engine:** Rust + `nih-plug` + `crfmnes` + `rayon`  
**Formats:** CLAP only (build locally, install manually)  
**Status:** Planned — not yet implemented  
**Usage:** Personal only — no commercial release, no code-signing, no installers

---

## Overview

Klangform is a CLAP physical modeling instrument built around **Real-Time Inverse Acoustic Modeling**. Drag any `.wav` sample onto the plugin, and an embedded **CR-FM-NES** evolutionary solver reconstructs a playable 48-mode physical resonator model. Morph between up to four evolved corners on a 2D XY pad, drive them with swappable exciters (Mallet, Bowed, 303 Acid, External Sidechain), and play with full MPE expressiveness — all for your own DAW.

---

## Milestone 1: Workspace & DSP Core Foundation

### Goal
Set up the Rust workspace and build the zero-allocation modal engine with all four exciters, 2D morphing, and the fixed body cavity.

### Deliverables
- Cargo workspace crates: `dsp-core`, `calibrator`, `plugin`, `xtask`
- `.cargo/config.toml` with `target-cpu=native` and `cargo xtask` alias
- `dsp-core/src/lib.rs`: `ModalProfile`, `MorphBank`, `ModalVoice`, `AcousticBody`, `VoiceControlBlock`, `ModalVisualizerFrame`
- `dsp-core/src/mallet_exciter.rs`: Hertzian raised-cosine contact pulse + bandpass knock noise
- `dsp-core/src/bow_exciter.rs`: Helmholtz stick-slip + rosin friction noise
- `dsp-core/src/acid_exciter.rs`: PolyBLEP Saw/Square + 4-pole Zero-Delay Feedback (ZDF) ladder filter with TB-303 Accent and Slide
- `dsp-core/src/body_cavity.rs`: 4-mode fixed acoustic body resonator (shared on the master voice bus)
- `ModalProfile::interpolate_bilinear_into()` for logarithmic 2D XY morphing
- Strict ascending sort of `freq_ratios` inside `from_normalized()` so morphing never crosses harmonics

### Definition of Done
- `cargo check -p dsp-core` passes cleanly
- `ModalVoice::tick_stereo_with_ext()` performs zero heap allocations per audio sample

---

## Milestone 2: Offline Calibrator CLI — Proof of Sound

### Goal
Prove CR-FM-NES can fit a real `.wav` sample into a playable modal preset and resynthesize it convincingly.

### Deliverables
- `calibrator/src/main.rs`: Load mono `.wav`, FFT peak-pick warm-start (64 modes)
- 4 parallel CR-FM-NES strands with `rayon` + `thread_local!` FFT cache
- Multi-scale STFT (2048/512/128) + RMS envelope loss with precomputed target spectrogram
- Export `matched_preset.json` and `resynthesized.wav`
- Strict `[0.0, 1.0]` box bounds with `f64::INFINITY` penalty for NaN/Inf renders

### Definition of Done
- Run `cargo run --release -p calibrator -- samples/kalimba.wav`
- Listen to `resynthesized.wav`: pitch locks in, transient attack recognizable, no clicks or aliasing

---

## Milestone 3: CLAP Plugin MVP

### Goal
Get a playable instrument into your personal DAW with basic presets, macro knobs, and lock-free preset swapping.

### Deliverables
- `plugin/src/lib.rs`: `nih-plug` + `nih_plug_egui` plugin, CLAP export
- Polyphonic voice manager (16 voices), MIDI note on/off
- `TripleBuffer<ModalProfile>` for lock-free preset updates from background threads
- `ModalPluginParams`: Inharmonicity, Decay Stretch, Key Damping, Release Damper, Tune, Output Gain, Stereo Width
- Default metallic bell profile so the plugin makes sound immediately on launch
- `rfd` file dialog: Load `matched_preset.json` / Save preset
- `cargo xtask bundle` outputs `.clap` bundle

### Definition of Done
- Copy `.clap` bundle into your local plugin folder (`~/.clap`, or CodeBeat's plugin scan path)
- Load plugin in CodeBeat: `codebeat play --bundle ~/.clap/k langform.clap --duration 10`
- Play a 4-note chord with the default bell
- Voices decay smoothly; no audio-thread allocations (`assert_process_allocs` clean in debug)

---

## CLAP Parameters Exposed by Klangform

These are the automatable parameters hosts (CodeBeat, Bitwig, Ableton, etc.) will see. `codebeat params ~/.clap/k langform.clap` lists them at runtime.

### 1. Real-Time Automatable Macros (`ModalPluginParams`)

| Parameter | Type | Range | Description |
|-----------|------|-------|-------------|
| `inharmonicity` | Float | 0.25 – 2.0 | Warps mode frequency ratios around 1.0 (harmonic ↔ metallic stretch) |
| `decay_scale` | Float | 0.2 – 4.0 (skewed) | Global stretch/shrink of all modal decay times |
| `key_damp` | Float | 0.0 – 1.0 | Frequency-dependent decay scaling (high notes decay faster) |
| `release_damper` | Float | 0.0 – 1.0 | How fast notes mute on `note_off` (felt damper behavior) |
| `detune_cents` | Float | -100 – +100 ct | Global fine tuning |
| `output_gain` | Float | -36 – +12 dB (skewed/log) | Output level with dB metering |
| `stereo_width` | Float | 0.0 – 1.0 | 3D acoustic dispersion across stereo field |
| `morph_x` | Float | 0.0 – 1.0 | XY morph pad X position |
| `morph_y` | Float | 0.0 – 1.0 | XY morph pad Y position |
| `exciter_mode` | Enum | Mallet / Bowed / Acid 303 | Switches the excitation engine per voice |
| `strike_pos_offset` | Float | -0.40 – +0.40 | Shifts strike position on the struck surface |
| `bow_pressure` | Float | 0.05 – 1.0 | Bow hair pressure (Bowed mode only) |
| `bow_position` | Float | 0.06 – 0.48 | Sul ponticello (bridge) to sul tasto (fingerboard) |
| `rosin_grit` | Float | 0.0 – 1.0 | Friction noise texture (Bowed mode only) |
| `legato_slide` | Bool | on / off | 303-style mono legato glide on overlapping notes |
| `wave_morph` | Float | 0.0 – 1.0 | Saw ↔ Square crossfade (Acid 303 mode) |
| `acid_cutoff` | Float | 35 – 5000 Hz (skewed) | ZDF ladder filter base cutoff |
| `acid_res` | Float | 0.0 – 0.96 (skewed) | Filter resonance (squelch zone) |
| `acid_env_mod` | Float | 0.0 – 1.0 | Envelope modulation depth on filter |
| `acid_drive` | Float | 1.0 – 6.0 | Pre-filter saturation drive |
| `acid_body_mix` | Float | 0.0 – 1.0 | Dry ZDF acid ↔ through modal resonator body |
| `sidechain_drive` | Float | 0.0 – +18 dB | How much external audio excites the resonators |
| `sidechain_dry` | Float | 0.0 – 1.0 | Blend dry sidechain audio with resonated output |

### 2. Preset / Profile Data (`ModalProfile`)

Stored inside each morph corner (`MorphBank.corners[4]`) and persisted with DAW project state via `#[persist = "morph-bank"]`. These are **not** separate automation lanes; they move together when you sweep `morph_x` / `morph_y`.

| Parameter | Description |
|-----------|-------------|
| `root_freq_hz` | Detected or assigned fundamental frequency |
| `freq_ratios[48]` | Mode frequency ratios relative to root (strictly ascending) |
| `decays_sec[48]` | T60 decay time per mode |
| `gains[48]` | Relative amplitude per mode |
| `mallet_cutoff_hz` | Mallet felt/wood brightness |
| `strike_contact_ms` | Mallet contact pulse duration |
| `strike_noise_mix` | Contact pulse vs. knock noise balance |
| `knock_freq_hz` | Resonant frequency of transient knock/scrape |
| `strike_position` | Where on the bar/string the mallet hits (0.5 = center) |
| `exciter_gain` | Overall exciter loudness |
| `exciter_morph` | Mallet ↔ Bowed ↔ Acid 303 blend |
| `acid_cutoff_hz` | Filter base cutoff (Hz) |
| `acid_resonance` | Filter resonance |
| `acid_env_mod` | Envelope depth |
| `acid_env_decay_ms` | Filter envelope decay |
| `acid_body_mix` | Dry acid vs. modal body mix |
| `morph_bank.labels[4]` | Corner name strings for XY pad display |

### 3. CLAP Note Expression Events (Received, Not Parameters)

| Event | Maps to |
|-------|---------|
| `PolyPressure` / `ChannelAftertouch` | `slot.pressure` → bow pressure / morph X offset |
| `PolyBrightness` / CC 74 | `slot.slide` → morph Y offset |
| `PolyTuning` / `MidiPitchBend` | `slot.pitch_bend_st` → per-voice detune |
| `NoteOn` velocity | Exciter gain / mallet strike force / bow start |

---

## CodeBeat Integration (Personal DAW)

CodeBeat is a pure-Rust, YAML-driven live music engine that hosts CLAP plugins through JACK/PipeWire. Since Klangform targets CLAP only, CodeBeat is a natural host for personal use.

### Install Klangform for CodeBeat

```sh
cargo xtask bundle modal-resynth-plugin --release
cp -r target/bundled/k langform.clap ~/.clap/
```

### Test standalone

```sh
# List Klangform's exposed CLAP parameters
codebeat params ~/.clap/k langform.clap

# Probe timing profile (run once per plugin version)
codebeat probe ~/.clap/k langform.clap

# Play a test note sequence through Klangform into JACK/PipeWire
codebeat play --bundle ~/.clap/k langform.clap --duration 10

# If auto-connect fails, connect manually
pw-link codebeat:out_l system:playback_1
pw-link codebeat:out_r system:playback_2
```

### Effects chain with Surge XT Effects

CodeBeat already has `Surge XT Effects.clap` installed (`/usr/lib/clap/Surge XT Effects.clap`). Use it as the effects processor after Klangform:

```
Klangform (CLAP) → Surge XT Effects (CLAP) → JACK/PipeWire output
```

This gives you saturation, filtering, compression, and limiting for club-ready sound without modifying Klangform's code.

Once CodeBeat reaches M12 (Effects and note routing), you'll be able to chain them in a single project YAML. Until then, test them separately with `codebeat play`.

---

## Milestone 4: Live Evolution & 2D Morphing

### Goal
Embed the CR-FM-NES background solver and 4-corner XY material morph pad directly in the plugin GUI.

### Deliverables
- `dsp-core/src/solver.rs`: 4 parallel `CrfmnesOptimizer` strands (*Harmonic*, *Balanced*, *Transient*, *Wild*)
- Checkpoint nodes every 25 generations (`EvolutionNode`, `SolverUiState`)
- Background thread with `Arc<AtomicBool>` cancel flag; dropping a new `.wav` aborts the running search
- `TripleBuffer<MorphBank>` sync from solver to audio thread
- egui UI: Drag-and-drop `.wav` onto plugin window, 4-strand evolution canvas with clickable nodes (`G0`…`G225`)
- 2D XY morph pad (corners A–D), assign nodes to corners

### Definition of Done
- Drag a `.wav` into the plugin, play MIDI while strands evolve
- Click a node into Corner A, sweep the XY puck, hear timbre morph mid-note with no zipper noise

---

## Milestone 5: Spectrum Visualizer & Exciter Drawer

### Goal
Make the synth visually tactile and exciter-switchable.

### Deliverables
- `TripleBuffer<ModalVisualizerFrame>` published once per audio buffer (~60 FPS)
- egui logarithmic frequency canvas (20 Hz–20 kHz): 48 glowing mode stems, color-coded by stereo pan (cyan/emerald/amber), track primary voice frequency
- Contextual Exciter Drawer: segmented buttons `Mallet | Bowed | Acid 303`; show/hide relevant sliders (strike position, bow pressure/grit, 303 cutoff/res/drive, legato slide)
- `303 Mono Legato Slide` overlapping-note glide
- External Sidechain input bus + `sidechain_drive` / `sidechain_dry` knobs

### Definition of Done
- Visualizer bars move live as you play and morph
- Switch exciter from Mallet to Acid 303 without clicking or popping
- Route a drum loop into sidechain and hear resonated percussion

---

## Milestone 6: Personal Preset Library & Self-Testing

### Goal
Build a small library of presets you actually use and validate the plugin works in your own DAW sessions.

### Deliverables
- 20–50 personal presets generated with the `calibrator` CLI from your own recordings (no licensing concerns)
- Preset categories that matter to you (e.g., bells, marimba, acoustic guitar, Foley objects, acid leads)
- Each preset JSON includes `labels: [String; 4]` for corner names on the XY pad
- Self-testing: load plugin, drop a sample, evolve a preset, save it inside a DAW project, reopen project, verify recall

### Definition of Done
- Plugin runs stably in your DAW sessions without crashes
- CPU usage reasonable (≤10% single core for 8-voice chords on your machine)
- You have a handful of presets that inspire you to make music

---

## Milestone 7 (Post-MVP v1.1): Noise Exciter & Broadband Percussion

### Goal
Add a dedicated **noise exciter** so Klangform can model broadband, noise-rich sounds (snare, shaker, tambourine, cymbal, industrial Foley) that pure modal resonators struggle to capture.

### Deliverables
- `dsp-core/src/noise_exciter.rs`: Bandpassed noise generator with envelope, center frequency, bandwidth, and decay controls
- `ModalProfile`: Add `noise_mix`, `noise_band_hz`, `noise_decay_ms` fields; interpolate them inside `interpolate_bilinear_into` so the XY pad can morph between tonal and noisy textures
- `VoiceControlBlock`: Route through `ExciterMode::Noise` alongside Mallet, Bowed, Acid303
- Calibrator support: For drum-like `.wav` targets, the solver optimizes both the 48 modal resonators *and* the noise parameters

### Definition of Done
- Dropping a snare or shaker `.wav` into the calibrator produces a recognizable percussive match
- XY pad can morph between a struck metal bar and a noisy shaker hit smoothly

---

## What Is NOT Included (Personal Use)

Since this is for yourself, the following commercial release items are intentionally **omitted**:

- Code-signing / notarization (macOS/Windows)
- Signed installers (`.pkg`, `.exe`)
- GitHub Actions CI/CD
- License key activation / DRM
- Landing page, pricing, demo version
- External beta testers
- Trademark / domain checks
- 120+ factory presets for sale

### Distribution
Simply run `cargo xtask bundle modal-resynth-plugin --release` and copy the resulting `.clap` bundle into your system's plugin folder. No installers, no Gatekeeper, no SmartScreen.

---

## Success Metrics for Personal Use

| Metric | Target |
|--------|--------|
| CPU usage (16 voices, 48 modes) | < 5% single core on your machine |
| Startup time | < 500 ms |
| `.wav` evolution time (4 strands, 250 generations) | 2–4 seconds |
| Personal presets | 20–50 |
| Formats | CLAP (local build) |

---

## Recommended Starting Point

Begin with **Milestone 1**. The entire project hinges on `dsp-core` compiling cleanly and `ModalVoice` sounding good in isolation. Once `cargo check -p dsp-core` is green, move to the `calibrator` CLI (Milestone 2) to hear your first resynthesis before touching any plugin code.

---

## Quick Reference

| Milestone | Primary Output |
|-----------|----------------|
| 1. Workspace & DSP Core | `dsp-core` crate compiling cleanly |
| 2. Offline Calibrator CLI | `matched_preset.json` + `resynthesized.wav` |
| 3. CLAP Plugin MVP | Playable plugin in your DAW |
| 4. Live Evolution & Morphing | Drag-and-drop sample evolution + XY morph pad |
| 5. Visualizer & Exciters | Spectrum canvas + contextual exciter drawer |
| 6. Personal Presets & Self-Test | 20–50 presets + stable DAW sessions |
| 7. (Post-MVP v1.1) Noise Exciter | Bandpassed noise for snare/shaker/cymbal/Foley |
