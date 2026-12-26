//! Opus: 48 kHz, one channel, 20 ms at a time.

use connect_call::media::{AudioPlayout, MAX_AUDIO_FRAME};
use opus::{Application, Bitrate, Channels, Decoder, Encoder};

const RATE: u32 = 48_000;
/// Samples in 20 ms.
pub(super) const FRAME: usize = 960;
/// Until the call has decided.
const FIRST_BITRATE: u32 = 24_000;

pub(super) struct SoundEncoder(Encoder);

impl SoundEncoder {
    /// `None` only if there is no memory for it.
    pub(super) fn new() -> Option<Self> {
        let encoder = Encoder::new(RATE, Channels::Mono, Application::Voip).ok()?;
        let mut encoder = Self(encoder);
        encoder.set_bitrate(FIRST_BITRATE);
        Some(encoder)
    }

    pub(super) fn set_bitrate(&mut self, bits: u32) {
        let bits = i32::try_from(bits).unwrap_or(i32::MAX);
        // It accepts everything that a call asks for.
        let _ = self.0.set_bitrate(Bitrate::Bits(bits));
    }

    /// `None` if this is not a frame of 20 ms.
    pub(super) fn encode(&mut self, samples: &[i16]) -> Option<Vec<u8>> {
        if samples.len() != FRAME {
            return None;
        }
        self.0.encode_vec(samples, MAX_AUDIO_FRAME).ok()
    }
}

pub(super) struct SoundDecoder(Decoder);

impl SoundDecoder {
    /// `None` only if there is no memory for it.
    pub(super) fn new() -> Option<Self> {
        Decoder::new(RATE, Channels::Mono).ok().map(Self)
    }

    /// Fills `samples`, which is 20 ms. The peer decides what is in a frame, so a
    /// bad one becomes silence.
    pub(super) fn play(&mut self, playout: &AudioPlayout, samples: &mut [i16]) {
        let decoded = match playout {
            // An empty frame is silence on purpose, for example a muted phone.
            AudioPlayout::Frame { data, .. } if !data.is_empty() => {
                self.0.decode(data, samples, false)
            }
            // Without data the decoder continues what it heard, more and more
            // quietly.
            AudioPlayout::Conceal => self.0.decode(&[], samples, false),
            _ => Ok(0),
        };
        let filled = decoded.unwrap_or(0).min(samples.len());
        samples[filled..].fill(0);
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "sound for a test"
)]
mod tests {
    use super::*;

    fn tone(from: usize) -> Vec<i16> {
        let sample = |n: usize| (n as f64 * 440.0 / 48_000.0 * std::f64::consts::TAU).sin();
        (from..from + FRAME)
            .map(|n| (sample(n) * 8000.0) as i16)
            .collect()
    }

    fn loudness(samples: &[i16]) -> f64 {
        let sum: f64 = samples.iter().map(|s| f64::from(*s).powi(2)).sum();
        (sum / samples.len() as f64).sqrt()
    }

    fn frame(data: Vec<u8>) -> AudioPlayout {
        AudioPlayout::Frame { data, speed: 1.0 }
    }

    #[test]
    fn sound_survives_and_a_gap_is_concealed() {
        let mut encoder = SoundEncoder::new().unwrap();
        let mut decoder = SoundDecoder::new().unwrap();
        encoder.set_bitrate(64_000);
        let mut out = vec![0; FRAME];
        for n in 0..20 {
            let data = encoder.encode(&tone(n * FRAME)).unwrap();
            assert!(!data.is_empty() && data.len() <= MAX_AUDIO_FRAME);
            decoder.play(&frame(data), &mut out);
        }
        // The loudness of the tone is 8000 / sqrt(2).
        assert!(
            (4500.0..6500.0).contains(&loudness(&out)),
            "{}",
            loudness(&out)
        );
        decoder.play(&AudioPlayout::Conceal, &mut out);
        assert!(loudness(&out) > 2000.0, "{}", loudness(&out));
    }

    #[test]
    fn silence_and_nonsense_are_silent() {
        // The second one claims 60 ms, which do not fit.
        let nonsense = [vec![], vec![0x18, 1, 2, 3], vec![0xff; 40]];
        for playout in nonsense.map(frame).iter().chain([&AudioPlayout::Idle]) {
            let mut decoder = SoundDecoder::new().unwrap();
            let mut out = vec![7; FRAME];
            decoder.play(playout, &mut out);
            assert!(out.iter().all(|sample| *sample == 0), "{playout:?}");
        }
        let mut encoder = SoundEncoder::new().unwrap();
        assert_eq!(encoder.encode(&[0; FRAME - 1]), None);
    }

    #[test]
    fn the_bitrate_follows_the_call() {
        let mut encoder = SoundEncoder::new().unwrap();
        // Noise needs all the bits it can get.
        let mut state = 1_u32;
        let mut size = |bitrate| {
            encoder.set_bitrate(bitrate);
            let mut bytes = 0;
            for _ in 0..50 {
                let noise = std::array::from_fn::<i16, FRAME, _>(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (state >> 18) as i16
                });
                bytes += encoder.encode(&noise).unwrap().len();
            }
            bytes
        };
        let (large, small) = (size(96_000), size(24_000));
        assert!(small * 2 < large, "{small} and {large} bytes");
    }
}
