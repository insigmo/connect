//! From samples to a voice message and back.

use opus::{Application, Bitrate, Channels, Decoder, Encoder};

use super::ogg::{self, BARS, HIGHEST, RATE, Sound};

/// Samples in 20 ms.
pub(crate) const FRAME: usize = 960;
/// Enough for speech. An hour needs 14 MB.
const BITRATE: i32 = 32_000;
/// No packet of 20 ms can be larger.
const MAX_PACKET: usize = 1275;
/// Anything quieter has no bar. This is the noise of a silent room.
const QUIET_DB: f32 = -50.0;
/// Loud speech reaches it.
const LOUD_DB: f32 = -14.0;
/// Of the decoded sound. Speech has nothing above 12 kHz that anybody would miss, and it
/// halves the size.
const PLAIN_RATE: u32 = 24_000;
/// Longer files of strangers are cut when they are decoded. Ours end earlier.
const MAX_PLAIN: u64 = 60 * 60 * PLAIN_RATE as u64;

/// What has been recorded so far.
pub(crate) struct Take {
    encoder: Encoder,
    packets: Vec<Vec<u8>>,
    /// The loudness of every 20 ms, from 0 to 1.
    levels: Vec<f32>,
}

impl Take {
    /// `None` only if there is no memory for it.
    pub(crate) fn new() -> Option<Self> {
        let mut encoder = Encoder::new(RATE, Channels::Mono, Application::Voip).ok()?;
        encoder.set_bitrate(Bitrate::Bits(BITRATE)).ok()?;
        Some(Self {
            encoder,
            packets: Vec::new(),
            levels: Vec::new(),
        })
    }

    /// Adds the next 20 ms and returns how loud they are, from 0 to 1.
    pub(crate) fn add(&mut self, samples: &[i16; FRAME]) -> f32 {
        let level = loudness(samples);
        // It refuses only another length.
        if let Ok(packet) = self.encoder.encode_vec(samples, MAX_PACKET) {
            self.packets.push(packet);
            self.levels.push(level);
        }
        level
    }

    pub(crate) fn millis(&self) -> u64 {
        self.packets.len() as u64 * 20
    }

    /// The content of the file.
    pub(crate) fn finish(mut self) -> Vec<u8> {
        let samples = (self.packets.len() * FRAME) as u64;
        // The encoder is late by this much, so the end is still in it.
        let skip = self.encoder.get_lookahead().unwrap_or(0);
        self.packets
            .extend(self.encoder.encode_vec(&[0; FRAME], MAX_PACKET));
        ogg::write(&Sound {
            packets: self.packets,
            skip: u16::try_from(skip).unwrap_or(0),
            samples,
            wave: bars(&self.levels),
        })
    }
}

/// From 0 for silence to 1 for loud speech, as people hear it.
fn loudness(samples: &[i16]) -> f32 {
    let sum: f64 = samples
        .iter()
        .map(|sample| (f64::from(*sample) / 32_768.0).powi(2))
        .sum();
    #[allow(clippy::cast_precision_loss, reason = "a few hundred")]
    let power = sum / samples.len().max(1) as f64;
    #[allow(clippy::cast_possible_truncation, reason = "a small number")]
    let decibels = (10.0 * power.max(1e-12).log10()) as f32;
    ((decibels - QUIET_DB) / (LOUD_DB - QUIET_DB)).clamp(0.0, 1.0)
}

/// The picture of the whole recording. Its loudest place gets the highest bar, so that one
/// can also see something if the person was far away.
fn bars(levels: &[f32]) -> Vec<u8> {
    let most = levels.iter().copied().fold(0.0, f32::max);
    if most <= 0.0 {
        return vec![0; BARS];
    }
    let bar = |index: usize| {
        let start = index * levels.len() / BARS;
        let end = ((index + 1) * levels.len()).div_ceil(BARS);
        let part = levels[start..end].iter().copied();
        let highest = part.fold(0.0, f32::max) / most * f32::from(HIGHEST);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "from 0 to the highest bar"
        )]
        let bar = highest.round() as u8;
        bar
    };
    (0..BARS).map(bar).collect()
}

/// What the interface shows before anybody listens.
pub(super) struct Look {
    pub(super) millis: u64,
    pub(super) wave: Vec<u8>,
}

/// `None` if the file is not sound in Opus.
pub(super) fn look(file: &[u8]) -> Option<Look> {
    let sound = ogg::read(file)?;
    Some(Look {
        millis: sound.samples * 1000 / u64::from(RATE),
        wave: sound.wave,
    })
}

/// The same sound without any codec, as a WAV file, for a webview that cannot play Opus in
/// Ogg. `None` if the file is not sound in Opus.
pub(super) fn decode(file: &[u8]) -> Option<Vec<u8>> {
    let sound = ogg::read(file)?;
    // A decoder for one channel mixes two of them.
    let mut decoder = Decoder::new(PLAIN_RATE, Channels::Mono).ok()?;
    let in_plain = |samples: u64| samples * u64::from(PLAIN_RATE) / u64::from(RATE);
    let mut skip = usize::try_from(in_plain(sound.skip.into())).ok()?;
    let wanted = usize::try_from(in_plain(sound.samples).min(MAX_PLAIN)).ok()?;
    let mut samples: Vec<i16> = Vec::new();
    // The longest packet has 120 ms.
    let mut part = [0; PLAIN_RATE as usize * 120 / 1000];
    for packet in &sound.packets {
        if samples.len() >= wanted {
            break;
        }
        // Something that only looks like a packet becomes silence.
        let len = decoder
            .decode(packet, &mut part, false)
            .unwrap_or_else(|_| {
                part.fill(0);
                opus::packet::get_nb_samples(packet, PLAIN_RATE).unwrap_or(0)
            });
        let first = skip.min(len);
        skip -= first;
        samples.extend(&part[first..len]);
    }
    samples.truncate(wanted);
    Some(wav(&samples))
}

/// A WAV file with one channel of [`PLAIN_RATE`].
fn wav(samples: &[i16]) -> Vec<u8> {
    const HEADER: u32 = 36;
    let len = u32::try_from(samples.len() * 2).unwrap_or(0);
    let mut file = Vec::with_capacity(samples.len() * 2 + 44);
    file.extend(b"RIFF");
    file.extend((HEADER + len).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16_u32.to_le_bytes());
    // Plain samples, one channel.
    file.extend([1, 0, 1, 0]);
    file.extend(PLAIN_RATE.to_le_bytes());
    file.extend((PLAIN_RATE * 2).to_le_bytes());
    // Two bytes for each.
    file.extend([2, 0, 16, 0]);
    file.extend(b"data");
    file.extend(len.to_le_bytes());
    file.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    file
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "sound for a test"
)]
mod tests {
    use super::*;

    /// A tone that is silent in the second half.
    fn tone(frames: usize, loudness: f64) -> Vec<[i16; FRAME]> {
        let sample = |n: usize| {
            let wave = (n as f64 * 440.0 / 48_000.0 * std::f64::consts::TAU).sin();
            (wave * loudness) as i16
        };
        (0..frames)
            .map(|frame| {
                let is_on = frame * 2 < frames;
                std::array::from_fn(|n| if is_on { sample(frame * FRAME + n) } else { 0 })
            })
            .collect()
    }

    fn take(frames: &[[i16; FRAME]]) -> Take {
        let mut take = Take::new().unwrap();
        for frame in frames {
            take.add(frame);
        }
        take
    }

    fn samples_of(wav: &[u8]) -> Vec<i16> {
        assert_eq!((&wav[..4], &wav[8..12]), (&b"RIFF"[..], &b"WAVE"[..]));
        let pairs = wav[44..].chunks_exact(2);
        pairs
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect()
    }

    #[test]
    fn a_recording_keeps_its_length_and_its_picture() {
        let take = take(&tone(250, 8_000.0));
        assert_eq!(take.millis(), 5_000);
        let file = take.finish();
        // 32 kbit/s are 20 kB for this.
        assert!((5_000..30_000).contains(&file.len()), "{}", file.len());
        let look = look(&file).unwrap();
        assert_eq!(look.millis, 5_000);
        assert_eq!(look.wave.len(), BARS);
        assert!(look.wave[..30].iter().all(|bar| *bar == HIGHEST));
        assert!(look.wave[34..].iter().all(|bar| *bar == 0));
    }

    #[test]
    fn it_sounds_the_same_without_the_codec() {
        let file = take(&tone(100, 8_000.0)).finish();
        let samples = samples_of(&decode(&file).unwrap());
        // Two seconds, to the sample.
        assert_eq!(samples.len(), 48_000);
        let level = |range: std::ops::Range<usize>| loudness(&samples[range]);
        let expected = loudness(&tone(2, 8_000.0)[0]);
        assert!((level(2_000..22_000) - expected).abs() < 0.03);
        assert!(level(26_000..48_000) < 0.01);
        // It begins at once: nothing of the delay of the encoder is left.
        assert!((level(0..480) - expected).abs() < 0.15, "{}", level(0..480));
    }

    #[test]
    fn a_short_or_silent_recording_has_a_picture_too() {
        let short = take(&tone(4, 3_000.0)).finish();
        let wave = look(&short).unwrap().wave;
        assert_eq!((wave.len(), wave[0], wave[63]), (BARS, HIGHEST, 0));
        let silent = take(&vec![[0; FRAME]; 100]).finish();
        assert_eq!(look(&silent).unwrap().wave, [0; BARS]);
        // Somebody far away is as visible as somebody near.
        let quiet = look(&take(&tone(100, 300.0)).finish()).unwrap();
        assert_eq!(quiet.wave[10], HIGHEST);
        assert_eq!(look(&take(&[]).finish()).unwrap().millis, 0);
    }

    #[test]
    fn other_files_are_no_voice_messages() {
        for other in [
            &b""[..],
            b"OggS",
            b"\xFF\xFB\x90\x00",
            b"<svg onload=alert(1)>",
        ] {
            assert!(look(other).is_none() && decode(other).is_none());
        }
    }

    #[test]
    fn nonsense_in_the_right_container_is_silent() {
        let sound = Sound {
            // 20 ms each, by their first byte.
            packets: vec![[&[0x78][..], &[0xff; 40]].concat(); 10],
            skip: 312,
            samples: 9_000,
            wave: Vec::new(),
        };
        let file = ogg::write(&sound);
        assert!(look(&file).unwrap().wave.is_empty());
        assert_eq!(samples_of(&decode(&file).unwrap()).len(), 4_500);
    }
}
