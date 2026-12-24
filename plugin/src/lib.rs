use dsp_core::{ModalProfile, ModalVoice, MorphBank, SAMPLE_RATE, VoiceControlBlock};
use egui;
use nih_plug::prelude::*;
use nih_plug_egui::{create_egui_editor, EguiState};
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
            editor_state: EguiState::from_size(600, 400),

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

/// Per-voice slot tracking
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
    active_bank: MorphBank,
    morphed_profile: ModalProfile,
    bank_rx: Output<MorphBank>,
    bank_tx: Arc<Mutex<Input<MorphBank>>>,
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
            active_bank: bank,
            morphed_profile: first_corner,
            bank_rx: rx,
            bank_tx: Arc::new(Mutex::new(tx)),
        }
    }
}

impl ModalResynthPlugin {
    fn allocate_voice(&mut self, note: u8) -> usize {
        self.note_counter += 1;

        // Reuse same note if already ringing
        if let Some(idx) = self.slots.iter().position(|s| s.active && s.note == note) {
            self.slots[idx].age = self.note_counter;
            return idx;
        }
        // Find idle voice
        if let Some(idx) = self.slots.iter().position(|s| !s.active) {
            self.slots[idx] = VoiceSlot {
                note,
                age: self.note_counter,
                active: true,
            };
            return idx;
        }
        // Steal oldest voice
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
        // Re-create voices at the actual sample rate
        // Note: ModalVoice uses SAMPLE_RATE const; for now we assume 44.1k
        // In production, ModalVoice should take sample_rate into account properly
        let _ = sr;
        self.voices = (0..NUM_VOICES)
            .map(|_| ModalVoice::new(&self.morphed_profile, SAMPLE_RATE))
            .collect();
        true
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        let params = self.params.clone();

        create_egui_editor(
            self.params.editor_state.clone(),
            (),
            |_, _| {},
            move |egui_ctx, setter, _state| {
                egui::CentralPanel::default().show(egui_ctx, |ui| {
                    ui.heading("Klangform");
                    ui.label("Physical Modal Synthesizer • CLAP");
                    ui.separator();

                    // Morph pad
                    ui.group(|ui| {
                        ui.label("2D Morph Pad");
                        let pad_size = egui::vec2(200.0, 200.0);
                        let (rect, response) =
                            ui.allocate_exact_size(pad_size, egui::Sense::click_and_drag());
                        let painter = ui.painter_at(rect);

                        // Draw corners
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

                        // Draw morph puck
                        let mx = params.morph_x.value();
                        let my = params.morph_y.value();
                        let puck_pos = egui::pos2(
                            rect.left() + mx * rect.width(),
                            rect.top() + my * rect.height(),
                        );
                        painter.circle_filled(puck_pos, 7.0, egui::Color32::from_rgb(80, 200, 120));

                        // Handle drag
                        if response.dragged() || response.clicked() {
                            if let Some(pos) = response.interact_pointer_pos() {
                                let nx = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                                let ny = ((pos.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
                                setter.begin_set_parameter(&params.morph_x);
                                setter.set_parameter(&params.morph_x, nx);
                                setter.end_set_parameter(&params.morph_x);
                                setter.begin_set_parameter(&params.morph_y);
                                setter.set_parameter(&params.morph_y, ny);
                                setter.end_set_parameter(&params.morph_y);
                            }
                        }
                    });

                    ui.separator();

                    // Parameter sliders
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
        // Check for new morph bank from background thread
        if self.bank_rx.update() {
            self.active_bank = self.bank_rx.output_buffer().clone();
        }

        let ctrl = self.build_control_block();

        // Recompute morphed profile from bank + XY position
        ModalProfile::interpolate_bilinear_into(
            &self.active_bank,
            self.params.morph_x.value(),
            self.params.morph_y.value(),
            &mut self.morphed_profile,
        );

        let mut next_event = context.next_event();

        for (sample_idx, mut channel_samples) in buffer.iter_samples().enumerate() {
            // Control-rate update every 32 samples
            if (sample_idx & 31) == 0 {
                for voice in &mut self.voices {
                    if voice.is_active {
                        voice.update_controls(&self.morphed_profile, ctrl, false);
                    }
                }
            }

            // Process MIDI events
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

            // Mix voices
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
