# Klangform

**Inverse Acoustic Modeling & 2D Physical Morphing Synthesizer**

A personal-use CLAP physical modeling instrument written in Rust. Drag any `.wav` sample onto the plugin, and an embedded **CR-FM-NES** evolutionary solver reconstructs a playable 48-mode physical resonator model. Morph between up to four evolved corners on a 2D XY pad, drive them with swappable exciters (Mallet, Bowed, 303 Acid, External Sidechain), and play with full MPE expressiveness.

Built for **CodeBeat** (Rust-native DAW hosting CLAP via JACK/PipeWire). Personal use only — no commercial release, no code-signing, no installers.

---

## Milestones

| Milestone | Primary Output |
|-----------|----------------|
| 1. Workspace & DSP Core | `dsp-core` crate compiling cleanly |
| 2. Offline Calibrator CLI | `matched_preset.json` + `resynthesized.wav` |
| 3. CLAP Plugin MVP | Playable plugin in CodeBeat |
| 4. Live Evolution & Morphing | Drag-and-drop sample evolution + XY morph pad |
| 5. Visualizer & Exciters | Spectrum canvas + contextual exciter drawer |
| 6. Personal Presets & Self-Test | 20–50 presets + stable DAW sessions |
| 7. (Post-MVP v1.1) Noise Exciter | Bandpassed noise for snare/shaker/cymbal/Foley |

See `MILESTONES.md` for the full plan.

---

## Project Structure

```
Rust-Klangform/
├── Cargo.toml              # Workspace root
├── .cargo/config.toml      # target-cpu=native, cargo xtask alias
├── MILESTONES.md           # Full milestone plan
├── README.md               # This file
├── dsp-core/               # Modal engine, exciters, morphing, solver
├── calibrator/             # CLI: .wav → CR-FM-NES → preset JSON
├── plugin/                 # nih-plug CLAP instrument
└── xtask/                  # cargo xtask bundler
```

---

## Quick Start

### 1. Test the DSP core (mono / stereo bell)

```sh
cargo run --example render_test --release -p dsp-core
```

This renders `test_bell.wav` / `test_bell_stereo.wav` from a default bell profile.

### 2. Build the CLAP plugin

```sh
cargo xtask bundle modal-resynth-plugin --release
```

Then copy `target/bundled/k langform.clap` into `~/.clap/` (or your host's plugin path).

### 3. Test in CodeBeat

```sh
codebeat params ~/.clap/k langform.clap
codebeat probe ~/.clap/k langform.clap
codebeat play --bundle ~/.clap/k langform.clap --duration 10
```

Pair with **Surge XT Effects** (already installed on this machine) for saturation/filtering/compression:

```
Klangform (CLAP) → Surge XT Effects (CLAP) → JACK/PipeWire output
```

---

## Requirements

- Rust 1.100.1 / Cargo
- Linux with PipeWire-JACK (for CodeBeat host)
- CLAP host (CodeBeat, Bitwig, Ableton, etc.)

---

## License

Personal use only. Not a commercial product.
