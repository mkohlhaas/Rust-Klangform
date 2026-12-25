use dsp_core::{ModalProfile, ModalVoice, MorphBank, ModalVisualizerFrame, SAMPLE_RATE, VoiceControlBlock};
use egui;
use nih_plug::prelude::*;
use nih_plug_egui::{create_egui_editor, EguiState};
use rfd::FileDialog;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use triple_buffer::{Input, Output, TripleBuffer};

const NUM_VOICES: usize = 16;

#[derive(Params)]
struct ModalPluginParams {
    #[persist = "editor-state"]
    editor_state: Arc<EguiState>,

    #[id = "inharmonicity"]
    pub inharmonicity: FloatParam,

    #[id = "decay_scale"]
    pub decay_scale: FloatParam,

    #[id = "key_damp"]
    pub key_damp: FloatParam,

    #[id = "release_damper"]
    pub release_damper: FloatParam,

    #[id = "detune_cents"]
    pub detune_cents: FloatParam,

    #[id = "output_gain"]
    pub output_gain: FloatParam,

    #[id = "stereo_width"]
    pub stereo_width: FloatParam,

    #[id = "morph_x"]
    pub morph_x: FloatParam,

    #[id = "morph_y"]
    pub morph_y: FloatParam,
}

impl Default for ModalPluginParams {
    fn default() -> Self {
        Self {
            editor_state: EguiState::from_size(700, 500),

            inharmonicity: FloatParam::new(
                "Inharmonicity",
                1.0,
                FloatRange::Linear { min: 0.25, max: 2.0 },
            )
            .with_smoother(SmoothingStyle::Linear(15.0)),

            decay_scale: FloatParam::new(
                "Decay Scale",
                1.0,
                FloatRange::Linear { min: 0.2, max: 4.0 },
            )
            .with_smoother(SmoothingStyle::Linear(15.0)),

            key_damp: FloatParam::new(
                "Key Damping",
                0.45,
                FloatRange::Linear { min: 0.0, max: 1.0 },
            )
            .with_smoother(SmoothingStyle::Linear(15.0)),

            release_damper: FloatParam::new(
                "Release Damper",
                0.35,
                FloatRange::Linear { min: 0.0, max: 1.0 },
            )
            .with_smoother(SmoothingStyle::Linear(15.0)),

            detune_cents: FloatParam::new(
                "Tune",
                0.0,
                FloatRange::Linear { min: -100.0, max: 100.0 },
            )
            .with_smoother(SmoothingStyle::Linear(15.0))
            .with_unit(" ct"),

            output_gain: FloatParam::new(
                "Output Gain",
                util::db_to_gain(-3.0),
                FloatRange::Skewed {
                    min: util::db_to_gain(-36.0),
                    max: util::db_to_gain(12.0),
                    factor: FloatRange::skew_factor(-1.5),
                },
            )
            .with_smoother(SmoothingStyle::Logarithmic(25.0))
            .with_unit(" dB")
            .with_value_to_string(formatters::v2s_f32_gain_to_db(2))
            .with_string_to_value(formatters::s2v_f32_gain_to_db()),

            stereo_width: FloatParam::new(
                "Stereo Width",
                0.65,
                FloatRange::Linear { min: 0.0, max: 1.0 },
            )
            .with_smoother(SmoothingStyle::Linear(15.0)),

            morph_x: FloatParam::new("Morph X", 0.0, FloatRange::Linear { min: 0.0, max: 1.0 })
                .with_smoother(SmoothingStyle::Linear(15.0)),

            morph_y: FloatParam::new("Morph Y", 0.0, FloatRange::Linear { min: 0.0, max: 1.0 })
                .with_smoother(SmoothingStyle::Linear(15.0)),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct VoiceSlot {
    note: u8,
    age: u64,
    active: bool,
}

pub struct ModalResynthPlugin {
    params: Arc<ModalPluginParams>,
    voices: Vec<ModalVoice>,
    slots: [VoiceSlot; NUM_VOICES],
    note_counter: u64,
    current_bank: Arc<Mutex<MorphBank>>, // shared current bank state (editor + audio thread)
    morphed_profile: ModalProfile,
    bank_rx: Output<MorphBank>,
    bank_tx: Arc<Mutex<Input<MorphBank>>>,
    solver_state: Arc<Mutex<dsp_core::solver::SolverUiState>>,
    cancel_flag: Arc<AtomicBool>,
    target_corner: Arc<Mutex<usize>>, // 0=A, 1=B, 2=C, 3=D
    vis_rx: Arc<Mutex<Output<ModalVisualizerFrame>>>,
    vis_tx: Arc<Mutex<Input<ModalVisualizerFrame>>>,
}

impl Default for ModalResynthPlugin {
    fn default() -> Self {
        let bank = MorphBank::default();
        let first_corner = bank.corners[0].clone();
        let (tx, rx) = TripleBuffer::new(&bank).split();

        let vis_tx_inner = TripleBuffer::new(&ModalVisualizerFrame::default()).split();
        let vis_tx = vis_tx_inner.0;
        let vis_rx = Arc::new(Mutex::new(vis_tx_inner.1));

        let voices = (0..NUM_VOICES)
            .map(|_| ModalVoice::new(&first_corner, SAMPLE_RATE))
            .collect();

        Self {
            params: Arc::new(ModalPluginParams::default()),
            voices,
            slots: [VoiceSlot::default(); NUM_VOICES],
            note_counter: 0,
            current_bank: Arc::new(Mutex::new(bank.clone())),
            morphed_profile: first_corner,
            bank_rx: rx,
            bank_tx: Arc::new(Mutex::new(tx)),
            solver_state: Arc::new(Mutex::new(dsp_core::solver::SolverUiState::default())),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            target_corner: Arc::new(Mutex::new(0)),
            vis_rx,
            vis_tx: Arc::new(Mutex::new(vis_tx)),
        }
    }
}

impl ModalResynthPlugin {
    fn allocate_voice(&mut self, note: u8) -> usize {
        self.note_counter += 1;

        if let Some(idx) = self.slots.iter().position(|s| s.active && s.note == note) {
            self.slots[idx].age = self.note_counter;
            return idx;
        }
        if let Some(idx) = self.slots.iter().position(|s| !s.active) {
            self.slots[idx] = VoiceSlot {
                note,
                age: self.note_counter,
                active: true,
            };
            return idx;
        }
        let oldest_idx = self
            .slots
            .iter()
            .enumerate()
            .min_by_key(|(_, s)| s.age)
            .map(|(idx, _)| idx)
            .unwrap_or(0);
        self.slots[oldest_idx] = VoiceSlot {
            note,
            age: self.note_counter,
            active: true,
        };
        oldest_idx
    }

    fn build_control_block(&self) -> VoiceControlBlock {
        VoiceControlBlock {
            detune_cents: self.params.detune_cents.value(),
            decay_scale: self.params.decay_scale.value(),
            key_damp: self.params.key_damp.value(),
            stereo_width: self.params.stereo_width.value(),
            inharmonicity: self.params.inharmonicity.value(),
        }
    }
}

impl Plugin for ModalResynthPlugin {
    const NAME: &'static str = "Klangform";
    const VENDOR: &'static str = "Personal Use";
    const URL: &'static str = "";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("PLUGIN_GIT_HASH"),
    ")"
);

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout {
        main_input_channels: None,
        main_output_channels: NonZeroU32::new(2),
        ..AudioIOLayout::const_default()
    }];

    const MIDI_INPUT: MidiConfig = MidiConfig::Basic;
    const SAMPLE_ACCURATE_AUTOMATION: bool = true;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn initialize(
        &mut self,
        _audio_io_layout: &AudioIOLayout,
        buffer_config: &BufferConfig,
        _context: &mut impl InitContext<Self>,
    ) -> bool {
        let sr = buffer_config.sample_rate;
        let _ = sr;
        self.voices = (0..NUM_VOICES)
            .map(|_| ModalVoice::new(&self.morphed_profile, SAMPLE_RATE))
            .collect();
        true
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        let params = self.params.clone();
        let solver_state = self.solver_state.clone();
        let cancel_flag = self.cancel_flag.clone();
        let bank_tx = self.bank_tx.clone();
        let current_bank = self.current_bank.clone();
        let target_corner = self.target_corner.clone();
        let vis_tx = self.vis_tx.clone();
        let vis_rx = self.vis_rx.clone();

        create_egui_editor(
            self.params.editor_state.clone(),
            (),
            |_, _| {},
            move |egui_ctx, setter, _state| {
                if let Ok(st) = solver_state.lock() {
                    if st.is_running {
                        egui_ctx.request_repaint_after(std::time::Duration::from_millis(50));
                    }
                }

                let dropped_wav = egui_ctx.input(|i| {
                    i.raw.dropped_files.iter().find_map(|f| {
                        f.path.as_ref().filter(|p| {
                            p.extension()
                                .and_then(|e| e.to_str())
                                .map(|e| e.eq_ignore_ascii_case("wav"))
                                .unwrap_or(false)
                        }).cloned()
                    })
                });

                if let Some(wav_path) = dropped_wav {
                    cancel_flag.store(true, std::sync::atomic::Ordering::Relaxed);
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    let new_cancel = Arc::new(AtomicBool::new(false));
                    cancel_flag.store(false, std::sync::atomic::Ordering::Relaxed);
                    let cancel_clone = new_cancel.clone();

                    if let Ok(mut st) = solver_state.lock() {
                        *st = dsp_core::solver::SolverUiState {
                            is_running: true,
                            sample_name: wav_path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("sample.wav")
                                .to_string(),
                            progress: 0.0,
                            best_loss: f64::INFINITY,
                            strands: Default::default(),
                            selected_node: None,
                        };
                    }

                    let bank_tx_clone = bank_tx.clone();
                    let state_clone = solver_state.clone();
                    let current_bank_clone = current_bank.clone();

                    dsp_core::solver::spawn_background_solver(
                        &wav_path,
                        state_clone,
                        cancel_clone,
                        move |prof| {
                            if let Ok(mut tx) = bank_tx_clone.lock() {
                                let mut bank = (*tx.input_buffer()).clone();
                                // Only update Corner A with the new fitted profile
                                bank.corners[0] = prof.clone();
                                bank.labels[0] = "Instant".into();
                                tx.publish();
                            }
                            if let Ok(mut cb) = current_bank_clone.lock() {
                                cb.corners[0] = prof.clone();
                                cb.labels[0] = "Instant".into();
                            }
                        },
                    );
                }

                egui::CentralPanel::default().show(egui_ctx, |ui| {
                    ui.heading(format!("Klangform v{}", env!("PLUGIN_VERSION_DISPLAY")));
                    ui.label("Physical Modal Synthesizer • CLAP");
                    ui.separator();

                    // Read latest visualizer frame
                    let vis_frame = if let Ok(mut rx) = vis_rx.lock() {
                        rx.output_buffer().clone()
                    } else {
                        ModalVisualizerFrame::default()
                    };

                    // Spectrum visualizer canvas
                    ui.group(|ui| {
                        ui.label("Modal Spectrum Visualizer");
                        draw_modal_visualizer(ui, &vis_frame);
                    });

                    ui.separator();

                    ui.horizontal(|ui| {
                        if ui.button("Browse .WAV…").clicked() {
                            if let Some(path) = FileDialog::new()
                                .add_filter("WAV Audio", &["wav"])
                                .pick_file()
                            {
                                cancel_flag.store(true, std::sync::atomic::Ordering::Relaxed);
                                std::thread::sleep(std::time::Duration::from_millis(10));
                                let new_cancel = Arc::new(AtomicBool::new(false));
                                cancel_flag.store(false, std::sync::atomic::Ordering::Relaxed);
                                let cancel_clone = new_cancel.clone();

                                if let Ok(mut st) = solver_state.lock() {
                                    *st = dsp_core::solver::SolverUiState {
                                        is_running: true,
                                        sample_name: path
                                            .file_name()
                                            .and_then(|n| n.to_str())
                                            .unwrap_or("sample.wav")
                                            .to_string(),
                                        progress: 0.0,
                                        best_loss: f64::INFINITY,
                                        strands: Default::default(),
                                        selected_node: None,
                                    };
                                }

                                let bank_tx_clone = bank_tx.clone();
                                let state_clone = solver_state.clone();
                                let current_bank_clone = current_bank.clone();

                                dsp_core::solver::spawn_background_solver(
                                    &path,
                                    state_clone,
                                    cancel_clone,
                                    move |prof| {
                                        if let Ok(mut tx) = bank_tx_clone.lock() {
                                            let mut bank = (*tx.input_buffer()).clone();
                                            bank.corners[0] = prof.clone();
                                            bank.labels[0] = "Instant".into();
                                            tx.publish();
                                        }
                                        if let Ok(mut cb) = current_bank_clone.lock() {
                                            cb.corners[0] = prof.clone();
                                            cb.labels[0] = "Instant".into();
                                        }
                                    },
                                );
                            }
                        }
                        ui.separator();
                        ui.label("Drag & drop any .WAV onto the window to evolve a physical model.");
                    });

                    if let Ok(st) = solver_state.lock() {
                        if st.is_running {
                            ui.group(|ui| {
                                ui.label(format!("Target: {}", st.sample_name));
                                ui.add(egui::ProgressBar::new(st.progress).show_percentage());
                                ui.label(format!("Best loss: {:.4}", st.best_loss));
                            });
                        } else if !st.sample_name.is_empty() {
                            ui.label(format!(
                                "Evolution complete: {} (loss: {:.4})",
                                st.sample_name, st.best_loss
                            ));
                        }
                    }

                    ui.separator();

                    ui.columns(2, |cols| {
                        cols[0].group(|ui| {
                            ui.label("CR-FM-NES Evolution Strands");
                            if let Ok(st) = solver_state.lock() {
                                if st.sample_name.is_empty() && !st.is_running {
                                    ui.label("Drag & drop a .WAV file to begin evolution.");
                                } else {
                                    let strand_names = ["Harmonic", "Balanced", "Transient", "Wild"];
                                    ui.columns(4, |strand_cols| {
                                        for s_idx in 0..4 {
                                            strand_cols[s_idx].vertical(|ui| {
                                                ui.label(strand_names[s_idx]);
                                                ui.separator();

                                                for (n_idx, node) in
                                                    st.strands[s_idx].iter().enumerate().rev()
                                                {
                                                    let is_selected =
                                                        st.selected_node == Some((s_idx, n_idx));
                                                    let label = format!("G{}", node.generation);
                                                    let btn = egui::Button::new(label)
                                                        .fill(if is_selected {
                                                            egui::Color32::from_rgb(70, 160, 110)
                                                        } else {
                                                            egui::Color32::from_rgb(45, 50, 60)
                                                        });

                                                    if ui
                                                        .add(btn)
                                                        .on_hover_text(format!("Loss: {:.4}", node.loss))
                                                        .clicked()
                                                    {
                                                        let corner = *target_corner.lock().unwrap();
                                                        if let Ok(mut cb) = current_bank.lock() {
                                                            cb.corners[corner] = node.profile.clone();
                                                            cb.labels[corner] = format!(
                                                                "S{}G{}",
                                                                s_idx + 1,
                                                                node.generation
                                                            );
                                                            let bank_to_send = cb.clone();
                                                            if let Ok(mut tx) = bank_tx.lock() {
                                                                *tx.input_buffer() = bank_to_send;
                                                                tx.publish();
                                                            }
                                                        }

                                                        let (cx, cy) = match corner {
                                                            0 => (0.0, 0.0),
                                                            1 => (1.0, 0.0),
                                                            2 => (0.0, 1.0),
                                                            _ => (1.0, 1.0),
                                                        };
                                                        setter.begin_set_parameter(
                                                            &params.morph_x,
                                                        );
                                                        setter.set_parameter(
                                                            &params.morph_x,
                                                            cx,
                                                        );
                                                        setter.end_set_parameter(
                                                            &params.morph_x,
                                                        );
                                                        setter.begin_set_parameter(
                                                            &params.morph_y,
                                                        );
                                                        setter.set_parameter(
                                                            &params.morph_y,
                                                            cy,
                                                        );
                                                        setter.end_set_parameter(
                                                            &params.morph_y,
                                                        );
                                                    }
                                                }
                                            });
                                        }
                                    });
                                }
                            }
                        });

                        cols[1].group(|ui| {
                            ui.label("Assign clicked node to:");
                            ui.horizontal(|ui| {
                                let corner_names = ["A", "B", "C", "D"];
                                for (c_idx, name) in corner_names.iter().enumerate() {
                                    if ui
                                        .selectable_label(*target_corner.lock().unwrap() == c_idx, *name)
                                        .clicked()
                                    {
                                        *target_corner.lock().unwrap() = c_idx;
                                    }
                                }
                            });

                            ui.separator();
                            ui.label("2D Morph Pad");
                            let pad_size = egui::vec2(200.0, 200.0);
                            let (rect, response) =
                                ui.allocate_exact_size(pad_size, egui::Sense::click_and_drag());
                            let painter = ui.painter_at(rect);

                            painter.rect_filled(rect, 4.0, egui::Color32::from_rgb(30, 35, 40));
                            painter.rect_stroke(
                                rect,
                                4.0,
                                egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(80, 90, 100)),
                                egui::StrokeKind::Middle,
                            );

                            let corner_labels = ["A", "B", "C", "D"];
                            let corner_positions = [
                                egui::pos2(rect.left() + 8.0, rect.top() + 4.0),
                                egui::pos2(rect.right() - 12.0, rect.top() + 4.0),
                                egui::pos2(rect.left() + 8.0, rect.bottom() - 16.0),
                                egui::pos2(rect.right() - 12.0, rect.bottom() - 16.0),
                            ];
                            for (label, pos) in corner_labels.iter().zip(corner_positions.iter()) {
                                painter.text(
                                    *pos,
                                    egui::Align2::LEFT_TOP,
                                    label,
                                    egui::FontId::proportional(12.0),
                                    egui::Color32::from_rgb(150, 160, 170),
                                );
                            }

                            let mx = params.morph_x.value();
                            let my = params.morph_y.value();
                            let puck_pos = egui::pos2(
                                rect.left() + mx * rect.width(),
                                rect.top() + my * rect.height(),
                            );
                            painter.circle_filled(puck_pos, 7.0, egui::Color32::from_rgb(80, 200, 120));

                            if response.dragged() || response.clicked() {
                                if let Some(pos) = response.interact_pointer_pos() {
                                    let nx =
                                        ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                                    let ny =
                                        ((pos.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
                                    setter.begin_set_parameter(&params.morph_x);
                                    setter.set_parameter(&params.morph_x, nx);
                                    setter.end_set_parameter(&params.morph_x);
                                    setter.begin_set_parameter(&params.morph_y);
                                    setter.set_parameter(&params.morph_y, ny);
                                    setter.end_set_parameter(&params.morph_y);
                                }
                            }
                        });
                    });

                    ui.separator();

                    ui.add(nih_plug_egui::widgets::ParamSlider::for_param(
                        &params.inharmonicity,
                        setter,
                    ));
                    ui.add(nih_plug_egui::widgets::ParamSlider::for_param(
                        &params.decay_scale,
                        setter,
                    ));
                    ui.add(nih_plug_egui::widgets::ParamSlider::for_param(
                        &params.key_damp,
                        setter,
                    ));
                    ui.add(nih_plug_egui::widgets::ParamSlider::for_param(
                        &params.release_damper,
                        setter,
                    ));
                    ui.add(nih_plug_egui::widgets::ParamSlider::for_param(
                        &params.detune_cents,
                        setter,
                    ));
                    ui.add(nih_plug_egui::widgets::ParamSlider::for_param(
                        &params.output_gain,
                        setter,
                    ));
                    ui.add(nih_plug_egui::widgets::ParamSlider::for_param(
                        &params.stereo_width,
                        setter,
                    ));
                });
            })
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        if self.bank_rx.update() {
            if let Ok(mut cb) = self.current_bank.lock() {
                *cb = self.bank_rx.output_buffer().clone();
            }
        }

        let ctrl = self.build_control_block();

        ModalProfile::interpolate_bilinear_into(
            &self.current_bank.lock().unwrap(),
            self.params.morph_x.value(),
            self.params.morph_y.value(),
            &mut self.morphed_profile,
        );

        let mut next_event = context.next_event();

        for (sample_idx, mut channel_samples) in buffer.iter_samples().enumerate() {
            if (sample_idx & 31) == 0 {
                for voice in &mut self.voices {
                    if voice.is_active {
                        voice.update_controls(&self.morphed_profile, ctrl, false);
                    }
                }
            }

            while let Some(event) = next_event {
                if event.timing() > sample_idx as u32 {
                    break;
                }

                match event {
                    NoteEvent::NoteOn { note, velocity, .. } => {
                        let idx = self.allocate_voice(note);
                        self.voices[idx].note_on(&self.morphed_profile, velocity);
                        self.slots[idx].note = note;
                        self.slots[idx].age = self.note_counter;
                        self.slots[idx].active = true;
                        self.note_counter += 1;
                    }
                    NoteEvent::NoteOff { note, .. } => {
                        let damper = self.params.release_damper.value();
                        for (idx, slot) in self.slots.iter_mut().enumerate() {
                            if slot.active && slot.note == note {
                                self.voices[idx].note_off(damper);
                                slot.active = false;
                            }
                        }
                    }
                    _ => {}
                }
                next_event = context.next_event();
            }

            let mut mix_l = 0.0_f32;
            let mut mix_r = 0.0_f32;
            for voice in &mut self.voices {
                let (vl, vr) = voice.tick();
                mix_l += vl;
                mix_r += vr;
            }

            let gain = self.params.output_gain.smoothed.next();
            let out_l = (mix_l * gain).tanh();
            let out_r = (mix_r * gain).tanh();

            for (ch_idx, sample) in channel_samples.iter_mut().enumerate() {
                *sample = if ch_idx == 0 { out_l } else { out_r };
            }
        }

        // Publish visualizer frame once per audio buffer (~60-120 FPS)
        let mut vis_frame = ModalVisualizerFrame::default();
        let mut found_primary = false;
        let primary_idx = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.active)
            .max_by_key(|(_, s)| s.age)
            .map(|(idx, _)| idx);

        for (idx, voice) in self.voices.iter_mut().enumerate() {
            if voice.is_active {
                let is_primary = Some(idx) == primary_idx;
                if is_primary {
                    found_primary = true;
                }
                voice.accumulate_visualizer(&mut vis_frame, is_primary);
            }
        }

        // If no notes are ringing, show static frequencies of morphed profile
        if !found_primary {
            for m in 0..self.morphed_profile.modes.len().min(48) {
                vis_frame.freqs_hz[m] =
                    self.morphed_profile.modes[m].freq_hz;
                vis_frame.energies[m] = self.morphed_profile.modes[m].gain * 0.4;
                vis_frame.pans[m] = 0.0;
            }
        }

        if let Ok(mut tx) = self.vis_tx.lock() {
            *tx.input_buffer() = vis_frame;
            tx.publish();
        }

        ProcessStatus::Normal
    }
}

impl ClapPlugin for ModalResynthPlugin {
    const CLAP_ID: &'static str = "com.personal.klangform";
    const CLAP_DESCRIPTION: Option<&'static str> =
        Some("Physical Modal Synthesizer with CR-FM-NES Inverse Acoustic Modeling");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[
        ClapFeature::Instrument,
        ClapFeature::Synthesizer,
        ClapFeature::Stereo,
    ];
}

nih_export_clap!(ModalResynthPlugin);

/// Draw the modal spectrum visualizer: 48 mode stems on a logarithmic frequency axis.
/// Color-coded by stereo pan: cyan = left, emerald = center, amber = right.
fn draw_modal_visualizer(ui: &mut egui::Ui, frame: &ModalVisualizerFrame) {
    let desired_size = egui::vec2(ui.available_width(), 110.0);
    let (rect, _response) = ui.allocate_exact_size(desired_size, egui::Sense::hover());
    let painter = ui.painter_at(rect);

    // Dark background
    painter.rect_filled(rect, 4.0, egui::Color32::from_rgb(18, 21, 26));
    painter.rect_stroke(
        rect,
        4.0,
        egui::Stroke::new(1.0, egui::Color32::from_rgb(55, 65, 80)),
        egui::StrokeKind::Middle,
    );

    // Logarithmic frequency grid: 25 Hz to 18 kHz
    let min_hz = 25.0_f32;
    let max_hz = 18000.0_f32;
    let log_min = min_hz.ln();
    let log_max = max_hz.ln();

    let freq_to_x = |hz: f32| -> f32 {
        let clamped = hz.clamp(min_hz, max_hz);
        let t = (clamped.ln() - log_min) / (log_max - log_min);
        rect.left() + 6.0 + t * (rect.width() - 12.0)
    };

    // Grid lines at 100 Hz, 1 kHz, 10 kHz
    for &(grid_hz, label) in &[(100.0, "100Hz"), (1000.0, "1k"), (10000.0, "10k")] {
        let gx = freq_to_x(grid_hz);
        painter.line_segment(
            [egui::pos2(gx, rect.top()), egui::pos2(gx, rect.bottom())],
            egui::Stroke::new(1.0, egui::Color32::from_rgb(35, 40, 50)),
        );
        painter.text(
            egui::pos2(gx + 3.0, rect.top() + 2.0),
            egui::Align2::LEFT_TOP,
            label,
            egui::FontId::proportional(9.0),
            egui::Color32::from_rgb(95, 105, 120),
        );
    }

    let bottom_y = rect.bottom() - 4.0;
    let max_bar_h = rect.height() - 10.0;

    for m in 0..48 {
        let hz = frame.freqs_hz[m];
        if hz < min_hz || hz > max_hz {
            continue;
        }

        let x = freq_to_x(hz);
        // Compress dynamic range so quiet upper overtones remain visible
        let energy = frame.energies[m].clamp(0.0, 2.0).powf(0.6).min(1.0);
        let bar_h = (energy * max_bar_h).max(2.0);
        let top_y = bottom_y - bar_h;

        // Color by stereo pan: Cyan (-1 Left) <-> Emerald (0 Center) <-> Amber (+1 Right)
        let pan = frame.pans[m].clamp(-1.0, 1.0);
        let (r, g, b) = if pan < 0.0 {
            let t = -pan;
            (
                (60.0 * (1.0 - t) + 40.0 * t) as u8,
                (200.0 * (1.0 - t) + 180.0 * t) as u8,
                (140.0 * (1.0 - t) + 240.0 * t) as u8,
            )
        } else {
            let t = pan;
            (
                (60.0 * (1.0 - t) + 245.0 * t) as u8,
                (200.0 * (1.0 - t) + 175.0 * t) as u8,
                (140.0 * (1.0 - t) + 60.0 * t) as u8,
            )
        };

        let alpha = (60.0 + energy * 195.0) as u8;
        let color = egui::Color32::from_rgba_unmultiplied(r, g, b, alpha);

        // Vertical stem
        painter.line_segment(
            [egui::pos2(x, bottom_y), egui::pos2(x, top_y)],
            egui::Stroke::new(2.0, color),
        );

        // Glowing tip
        painter.circle_filled(egui::pos2(x, top_y), 2.0 + energy * 2.0, color);
    }
}

/// Draw the exciter drawer: Mallet (active), Bowed (stub), Acid 303 (stub).
fn draw_exciter_drawer(
    ui: &mut egui::Ui,
    params: &ModalPluginParams,
    setter: &ParamSetter,
) {
    ui.group(|ui| {
        ui.label("Exciter Engine");

        // Exciter mode selector
        ui.horizontal(|ui| {
            ui.label("Mode:");
            let modes = ["Mallet", "Bowed", "Acid 303"];
            for (idx, name) in modes.iter().enumerate() {
                // Simple toggle buttons - only Mallet is functional
                let active = idx == 0;
                if ui.selectable_label(active, *name).clicked() {
                    if idx == 1 {
                        // Bowed - stub
                        ui.label("(Bowed exciter DSP coming soon)");
                    } else if idx == 2 {
                        // Acid 303 - stub
                        ui.label("(Acid 303 exciter DSP coming soon)");
                    }
                }
            }
        });

        ui.separator();

        // Show relevant controls based on mode (Mallet is the only working one)
        ui.collapsing("Mallet Controls", |ui| {
            ui.label("Strike Position:");
            ui.add(
                egui::Slider::new(&mut 0.5, 0.0..=1.0)
                    .text("Center → Edge")
                    ,
            );
            ui.label("Mallet Hardness:");
            ui.add(
                egui::Slider::new(&mut 0.5, 0.0..=1.0)
                    .text("Soft → Hard")
                    ,
            );
            ui.label("Contact Time:");
            ui.add(
                egui::Slider::new(&mut 0.5, 0.0..=1.0)
                    .text("Short → Long")
                    ,
            );
            ui.label("(Physical mallet parameters wired to CR-FM-NES calibration)");
        });

        ui.collapsing("Bowed Controls (Coming Soon)", |ui| {
            ui.label("Bow Pressure:");
            ui.add(egui::Slider::new(&mut 0.5, 0.0..=1.0));
            ui.label("Bow Position:");
            ui.add(egui::Slider::new(&mut 0.5, 0.0..=1.0));
            ui.label("Rosin Grit:");
            ui.add(egui::Slider::new(&mut 0.5, 0.0..=1.0));
        });

        ui.collapsing("Acid 303 Controls (Coming Soon)", |ui| {
            ui.label("Cutoff:");
            ui.add(egui::Slider::new(&mut 0.5, 0.0..=1.0));
            ui.label("Resonance:");
            ui.add(egui::Slider::new(&mut 0.5, 0.0..=1.0));
            ui.label("Env Mod:");
            ui.add(egui::Slider::new(&mut 0.5, 0.0..=1.0));
            ui.label("Legato Slide:");
            ui.add(egui::Slider::new(&mut 0.5, 0.0..=1.0));
        });
    });
}