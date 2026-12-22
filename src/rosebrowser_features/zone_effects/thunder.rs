use std::sync::{Arc, OnceLock};

use oddio::{Frames, FramesSignal, Gain, Handle, MonoToStereo, Stop};
use rand::Rng;

use crate::{
    audio::{OddioContext, SoundGain},
    components::SoundCategory,
    Config,
};

type ThunderSignal = MonoToStereo<Gain<FramesSignal<f32>>>;

#[derive(Default)]
pub(super) struct Thunder(Option<Handle<Stop<ThunderSignal>>>);

impl Thunder {
    pub(super) fn update(
        &mut self,
        cue: bool,
        config: Option<&Config>,
        audio: Option<&mut OddioContext>,
    ) {
        if !cue
            && self
                .0
                .as_mut()
                .map_or(true, |handle| handle.control::<Stop<_>, _>().is_stopped())
        {
            self.0 = None;
            return;
        }
        let Some((config, audio)) = config.zip(audio) else {
            self.stop();
            return;
        };
        let gain = match config.sound.gain(SoundCategory::NpcSounds) {
            SoundGain::Ratio(ratio) => ratio,
            SoundGain::Decibel(db) => 10.0_f32.powf(db / 20.0),
        } * 0.65;
        if !gain.is_finite() || gain <= 0.0 {
            self.stop();
        } else if cue {
            self.stop();
            let signal = Gain::with_amplitude_ratio(FramesSignal::new(thunder_frames(), 0.0), gain);
            self.0 = Some(audio.mixer.control().play(MonoToStereo::new(signal)));
        } else if let Some(handle) = &mut self.0 {
            handle.control::<Gain<_>, _>().set_amplitude_ratio(gain);
        }
    }

    fn stop(&mut self) {
        if let Some(mut handle) = self.0.take() {
            handle.control::<Stop<_>, _>().stop();
        }
    }
}

impl Drop for Thunder {
    fn drop(&mut self) {
        self.stop();
    }
}

fn thunder_frames() -> Arc<Frames<f32>> {
    static FRAMES: OnceLock<Arc<Frames<f32>>> = OnceLock::new();
    // Oddio resamples this cached mono signal to the output device's rate.
    FRAMES
        .get_or_init(|| {
            const RATE: u32 = 24_000;
            let rate = RATE as f32;
            let length = (3.4 * rate) as usize;
            let decay = (-1.0 / (0.9 * rate)).exp();
            let alpha = |hz: f32| 1.0 - (-std::f32::consts::TAU * hz / rate).exp();
            let low_pass = alpha(230.0);
            let sub_pass = alpha(28.0);
            let (mut low, mut rumble, mut sub, mut level) = (0.0, 0.0, 0.0, 1.0);
            let mut rng = rand::thread_rng();
            let samples: Vec<_> = (0..length)
                .map(|i| {
                    // As on web, two low-pass stages soften the crack and a third removes DC rumble.
                    low += low_pass * (rng.gen_range(-1.0..1.0) - low);
                    rumble += low_pass * (low - rumble);
                    sub += sub_pass * (rumble - sub);
                    let fade_in = (i as f32 / (0.09 * rate)).min(1.0);
                    let fade_out = ((length - 1 - i) as f32 / (0.3 * rate)).min(1.0);
                    let sample = (rumble - sub) * level * fade_in * fade_out;
                    level *= decay;
                    sample
                })
                .collect();
            Frames::from_slice(RATE, &samples)
        })
        .clone()
}
