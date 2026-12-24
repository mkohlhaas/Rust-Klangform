use dsp_core::{ModalProfile, ModalVoice, MorphBank, SAMPLE_RATE, VoiceControlBlock};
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
}

impl Default for ModalResynthPlugin {
    fn default() -> Self {
        let bank = MorphBank::default();
        let first_corner = bank.corners[0].clone();
        let (tx, rx) = TripleBuffer::new(&bank).split();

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
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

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
                                bank.corners = [
                                    prof.clone(),
                                    prof.clone(),
                                    prof.clone(),
                                    prof.clone(),
                                ];
                                bank.labels = [
                                    "Instant".into(),
                                    "Instant".into(),
                                    "Instant".into(),
                                    "Instant".into(),
                                ];
                                tx.publish();
                            }
                            if let Ok(mut cb) = current_bank_clone.lock() {
                                *cb = bank_all_corners(prof.clone());
                            }
                        },
                    );
                }

                egui::CentralPanel::default().show(egui_ctx, |ui| {
                    ui.heading("Klangform");
                    ui.label("Physical Modal Synthesizer • CLAP");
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
                                            bank.corners = [
                                                prof.clone(),
                                                prof.clone(),
                                                prof.clone(),
                                                prof.clone(),
                                            ];
                                            bank.labels = [
                                                "Instant".into(),
                                                "Instant".into(),
                                                "Instant".into(),
                                                "Instant".into(),
                                            ];
                                            tx.publish();
                                        }
                                        if let Ok(mut cb) = current_bank_clone.lock() {
                                            *cb = bank_all_corners(prof.clone());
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
            },
        )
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

fn bank_all_corners(profile: ModalProfile) -> MorphBank {
    MorphBank {
        corners: [
            profile.clone(),
            profile.clone(),
            profile.clone(),
            profile,
        ],
        labels: [
            "Instant".into(),
            "Instant".into(),
            "Instant".into(),
            "Instant".into(),
        ],
    }
}
