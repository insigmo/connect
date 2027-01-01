//! Removes from the microphone what the loudspeaker plays, and noise.
//!
//! It is part of the app, because Windows cancels echo only with some drivers and does
//! not say so reliably. It is the canceller of `WebRTC`, translated to Rust.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use sonora::{
    AudioProcessing, Config, StreamConfig,
    config::{EchoCanceller, HighPassFilter, MaxProcessingRate, NoiseSuppression, Pipeline},
};

use super::hardware::SAMPLES;

/// It works on 10 ms at a time.
const PART: usize = SAMPLES / 2;
/// The loudspeaker is listened to if something came within this time.
const FRESH: Duration = Duration::from_millis(200);

fn processing(echo_canceller: Option<EchoCanceller>) -> AudioProcessing {
    let format = StreamConfig::new(48_000, 1);
    let config = Config {
        pipeline: Pipeline {
            maximum_internal_processing_rate: MaxProcessingRate::Rate48kHz,
            ..Pipeline::default()
        },
        high_pass_filter: Some(HighPassFilter::default()),
        echo_canceller,
        noise_suppression: Some(NoiseSuppression::default()),
        ..Config::default()
    };
    AudioProcessing::builder()
        .config(config)
        .capture_config(format)
        .render_config(format)
        .build()
}

fn capture(processing: &mut AudioProcessing, part: &mut [i16]) {
    let recorded: [i16; PART] = std::array::from_fn(|index| part[index]);
    let _ = processing.process_capture_i16(&recorded, part);
}

/// Removes only noise, for a voice message, while nobody is heard from the loudspeaker.
pub(super) struct Cleaner(AudioProcessing);

impl Cleaner {
    pub(super) fn new() -> Self {
        Self(processing(None))
    }

    pub(super) fn clean(&mut self, samples: &mut [i16; SAMPLES]) {
        for part in samples.chunks_exact_mut(PART) {
            capture(&mut self.0, part);
        }
    }
}

pub(super) struct Echo(AudioProcessing);

impl Echo {
    pub(super) fn new() -> Self {
        Self(processing(Some(EchoCanceller::default())))
    }

    /// The loudspeaker is about to play this.
    pub(super) fn played(&mut self, samples: &[i16; SAMPLES]) {
        let mut unused = [0; PART];
        for part in samples.chunks_exact(PART) {
            // It refuses only another length or format.
            let _ = self.0.process_render_i16(part, &mut unused);
        }
    }

    /// Cleans what the microphone has recorded. `delay` is the time from
    /// [`played`](Self::played) until the same sound is heard, plus the time from the
    /// recording until now.
    pub(super) fn clean(&mut self, samples: &mut [i16; SAMPLES], delay: Duration) {
        let delay = i32::try_from(delay.as_millis()).unwrap_or(i32::MAX);
        for part in samples.chunks_exact_mut(PART) {
            // A delay beyond its limit is cut, and it searches for the right one anyway.
            let _ = self.0.set_stream_delay_ms(delay);
            capture(&mut self.0, part);
        }
    }
}

/// Everything that came out of the loudspeaker, on its way to the canceller.
///
/// Without that the canceller would know only the sound of the call, and the contact would
/// hear the music and the films of this computer through the microphone.
#[derive(Default)]
pub(super) struct Heard {
    samples: VecDeque<i16>,
    last: Option<Instant>,
}

impl Heard {
    pub(super) fn add(&mut self, samples: &[i16]) {
        if samples.is_empty() {
            return;
        }
        self.samples.extend(samples);
        self.last = Some(Instant::now());
        // Nobody takes it while the microphone is being opened.
        let extra = self.samples.len().saturating_sub(SAMPLES * 10);
        self.samples.drain(..extra);
    }

    /// Whether somebody listens at present.
    pub(super) fn is_fresh(&self) -> bool {
        self.last.is_some_and(|last| last.elapsed() < FRESH)
    }

    /// The next 20 ms, if they are complete.
    pub(super) fn next(&mut self) -> Option<[i16; SAMPLES]> {
        if self.samples.len() < SAMPLES {
            return None;
        }
        let mut part = [0; SAMPLES];
        for (sample, heard) in part.iter_mut().zip(self.samples.drain(..SAMPLES)) {
            *sample = heard;
        }
        Some(part)
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "sound for a test"
)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    /// Noise in syllables of changing loudness and pitch, a little like speech.
    struct Voice {
        random: u32,
        low: f64,
        at: usize,
        /// Samples in a syllable. Two voices need different ones.
        syllable: usize,
    }

    impl Voice {
        fn new(random: u32, syllable: usize) -> Self {
            Self {
                random,
                low: 0.0,
                at: 0,
                syllable,
            }
        }

        fn next(&mut self) -> f64 {
            self.random = self
                .random
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
            let noise = f64::from(self.random >> 16) / 32_768.0 - 1.0;
            let phase = (self.at % self.syllable) as f64 / self.syllable as f64;
            let number = self.at / self.syllable;
            self.at += 1;
            // Every fourth syllable is a pause.
            let loudness = match number % 4 {
                3 => 0.0,
                _ => (phase * std::f64::consts::PI).sin(),
            };
            self.low += (noise - self.low) * (0.05 + 0.05 * (number % 3) as f64);
            self.low * loudness * 25_000.0
        }

        fn frame(&mut self) -> [f64; SAMPLES] {
            std::array::from_fn(|_| self.next())
        }
    }

    fn power(samples: &[i16]) -> f64 {
        samples.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / samples.len() as f64
    }

    fn decibels(one: f64, other: f64) -> f64 {
        10.0 * (one.max(1.0) / other.max(1.0)).log10()
    }

    /// Plays the voice of the other person in a room, `delay` samples from the
    /// loudspeaker to the microphone. Returns the powers of the echo, of what is left of
    /// it, of the own voice and of what is left of that.
    fn room(delay: usize, told: Duration, own: bool) -> [f64; 4] {
        let mut echo = Echo::new();
        let (mut far, mut near) = (Voice::new(1, 9_000), Voice::new(7, 11_000));
        // The sound comes straight and from two walls.
        let mut air: VecDeque<f64> = vec![0.0; delay + 1_500].into();
        let mut powers = [0.0; 4];
        for number in 0..500 {
            let voice = far.frame();
            let played = voice.map(|sample| sample as i16);
            echo.played(&played);
            let own_voice = if own { near.frame() } else { [0.0; SAMPLES] };
            let mut heard = [0; SAMPLES];
            for (index, heard) in heard.iter_mut().enumerate() {
                air.push_back(voice[index]);
                air.pop_front();
                let last = air.len() - 1;
                let at = |later: usize| air[last - delay - later];
                *heard = (0.4 * at(0) + 0.15 * at(400) + 0.08 * at(1_300)) as i16;
            }
            let only_echo = power(&heard);
            for (heard, own) in heard.iter_mut().zip(own_voice) {
                *heard = heard.saturating_add(own as i16);
            }
            echo.clean(&mut heard, told);
            // The first seconds are for learning.
            if number >= 250 {
                powers[0] += only_echo;
                powers[1] += power(&heard);
                powers[2] += power(&own_voice.map(|sample| sample as i16));
                powers[3] += power(&heard);
            }
        }
        powers
    }

    #[test]
    fn the_echo_disappears() {
        for (delay, told) in [(2_400, 50), (7_200, 150), (7_200, 40)] {
            let [echo, left, ..] = room(delay, Duration::from_millis(told), false);
            let less = decibels(echo, left);
            println!("{delay} samples, told {told} ms: {less:.0} dB less");
            assert!(less > 25.0, "{less:.0} dB");
        }
    }

    #[test]
    fn a_voice_message_keeps_the_voice_and_loses_the_noise() {
        let (mut cleaner, mut voice) = (Cleaner::new(), Voice::new(7, 11_000));
        let mut random = 3_u32;
        let mut hiss = || {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from(random >> 16) / 65_536.0 * 200.0 - 100.0
        };
        let (mut spoken, mut kept, mut noise, mut left) = (0.0, 0.0, 0.0, 0.0);
        for number in 0..500 {
            // The person begins at once and is silent from the middle on.
            let own = if number < 250 {
                voice.frame()
            } else {
                [0.0; SAMPLES]
            };
            let mut samples = own.map(|sample| (sample + hiss()) as i16);
            let before = power(&samples);
            cleaner.clean(&mut samples);
            if number < 250 {
                spoken += before;
                kept += power(&samples);
            } else if number >= 300 {
                noise += before;
                left += power(&samples);
            }
        }
        let (change, less) = (decibels(kept, spoken), decibels(noise, left));
        println!("the voice changes by {change:.1} dB, the noise is {less:.1} dB less");
        assert!(change.abs() < 3.0, "{change:.1} dB");
        assert!(less > 6.0, "{less:.1} dB");
    }

    #[test]
    fn the_own_voice_stays_while_both_talk() {
        let [.., own, left] = room(2_400, Duration::from_millis(50), true);
        let change = decibels(left, own);
        println!("the own voice changes by {change:.1} dB");
        assert!(change.abs() < 6.0, "{change:.1} dB");
    }
}
