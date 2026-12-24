use nih_plug::nih_export_clap;

nih_export_clap!(ModalResynthPlugin);

#[derive(Default)]
pub struct ModalResynthPlugin;

impl nih_plug::prelude::Plugin for ModalResynthPlugin {
    const NAME: &'static str = "Klangform";
    const VENDOR: &'static str = "Personal Use";
    const URL: &'static str = "";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [nih_plug::prelude::AudioIOLayout] = &[];

    const MIDI_INPUT: nih_plug::prelude::MidiConfig = nih_plug::prelude::MidiConfig::None;
    const SAMPLE_ACCURATE_AUTOMATION: bool = false;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> std::sync::Arc<dyn nih_plug::prelude::Params> {
        unimplemented!()
    }

    fn initialize(
        &mut self,
        _audio_io_layout: &nih_plug::prelude::AudioIOLayout,
        _buffer_config: &nih_plug::prelude::BufferConfig,
        _context: &mut impl nih_plug::prelude::InitContext<Self>,
    ) -> bool {
        false
    }

    fn editor(&mut self, _async_executor: nih_plug::prelude::AsyncExecutor<Self>) -> Option<Box<dyn nih_plug::prelude::Editor>> {
        None
    }

    fn process(
        &mut self,
        _buffer: &mut nih_plug::prelude::Buffer,
        _aux: &mut nih_plug::prelude::AuxiliaryBuffers,
        _context: &mut impl nih_plug::prelude::ProcessContext<Self>,
    ) -> nih_plug::prelude::ProcessStatus {
        nih_plug::prelude::ProcessStatus::Normal
    }
}

impl nih_plug::prelude::ClapPlugin for ModalResynthPlugin {
    const CLAP_ID: &'static str = "com.personal.klangform";
    const CLAP_DESCRIPTION: Option<&'static str> = None;
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [nih_plug::prelude::ClapFeature] = &[];
}
