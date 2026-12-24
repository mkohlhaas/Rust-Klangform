use dsp_core::{ModalProfile, ModalVoice, save_wav_stereo, SAMPLE_RATE};

fn main() {
    let profile = ModalProfile::default();
    let mut voice = ModalVoice::new(&profile, SAMPLE_RATE);
    voice.note_on(&profile, 1.0);

    let duration_sec = 3.0;
    let num_samples = (duration_sec * SAMPLE_RATE) as usize;
    let rendered = voice.render_offline(num_samples);

    let out = "test_bell_stereo.wav";
    save_wav_stereo(out, &rendered, SAMPLE_RATE);

    let peak_l = rendered.iter().map(|(l, _)| l.abs()).fold(0.0f32, f32::max);
    let peak_r = rendered.iter().map(|(_, r)| r.abs()).fold(0.0f32, f32::max);
    println!("Rendered {} samples to {}", num_samples, out);
    println!("Peak L: {:.4} | Peak R: {:.4}", peak_l, peak_r);
    println!("Done — listen to test_bell_stereo.wav");
}
