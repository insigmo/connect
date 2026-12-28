//! The codecs of this computer with made-up pictures. No camera is used.
//!
//! A computer without a codec, such as a server that runs tests, skips what it cannot
//! do and says so.

#![cfg(windows)]
#![allow(clippy::cast_precision_loss, reason = "numbers for people")]

use std::{
    thread::sleep,
    time::{Duration, Instant},
};

use connect_windows::{
    Codec, CodecError, Decoder, Encoded, Encoder, Graphics, Settings,
    picture::{number_of, test_picture},
};

fn settings(codec: Codec, width: u32, height: u32) -> Settings {
    Settings {
        codec,
        width,
        height,
        frame_rate: 30,
        bitrate: 3_000_000,
        max_keyframe_len: 100_000,
    }
}

/// Encoder and decoder, if this computer has both.
fn pair(settings: Settings) -> Option<(Encoder, Decoder)> {
    let graphics = Graphics::new().ok();
    let encoder = Encoder::new(settings);
    let decoder = Decoder::new(settings.codec, graphics.as_ref());
    match (encoder, decoder) {
        (Ok(encoder), Ok(decoder)) => Some((encoder, decoder)),
        (encoder, decoder) => {
            println!(
                "SKIPPED {settings:?}: {:?}, {:?}",
                encoder.err(),
                decoder.err()
            );
            None
        }
    }
}

/// Encodes the test picture with this number in the size of the encoder.
fn encode(encoder: &mut Encoder, number: u32, keyframe: bool) -> Vec<Encoded> {
    let Settings { width, height, .. } = encoder.settings();
    let picture = test_picture(width as usize, height as usize, number);
    encoder.encode(&picture, Instant::now(), keyframe).unwrap()
}

#[test]
fn every_picture_comes_through() {
    for codec in [Codec::H265, Codec::H264] {
        for (width, height) in [(1920, 1080), (640, 360), (320, 180), (1080, 1920)] {
            let Some((mut encoder, mut decoder)) = pair(settings(codec, width, height)) else {
                continue;
            };
            let (mut seen, mut keyframes) = (Vec::new(), 0);
            for number in 0..40 {
                for encoded in encode(&mut encoder, number, false) {
                    keyframes += u32::from(encoded.keyframe);
                    assert!(encoded.keyframe || number > 0);
                    for image in decoder.decode(&encoded.data).unwrap() {
                        assert_eq!(image.size(), (width, height));
                        seen.push(number_of(&image.to_picture().unwrap()).expect("a number"));
                    }
                }
            }
            println!(
                "{codec:?} {width}x{height}: {} pictures, {} by {encoder:?}, {decoder:?}",
                seen.len(),
                keyframes
            );
            // In order and without gaps. The last ones may still be inside.
            assert!(seen.len() >= 36, "{} pictures", seen.len());
            assert!(
                seen.iter()
                    .copied()
                    .eq(0..u32::try_from(seen.len()).unwrap())
            );
            assert_eq!(keyframes, 1, "keyframes nobody asked for");
        }
    }
}

#[test]
fn a_keyframe_comes_when_it_is_asked_for() {
    for codec in [Codec::H265, Codec::H264] {
        let Some((mut encoder, _)) = pair(settings(codec, 1280, 720)) else {
            continue;
        };
        let mut all = Vec::new();
        for number in 0..30 {
            all.extend(encode(&mut encoder, number, number == 15));
        }
        let keyframes: Vec<_> = (0..all.len()).filter(|i| all[*i].keyframe).collect();
        assert_eq!(keyframes, [0, 15], "{codec:?}");
        // Whoever joins at the second one sees something.
        let mut late = Decoder::new(codec, None).unwrap();
        let images: Vec<_> = (all[15..].iter())
            .flat_map(|encoded| late.decode(&encoded.data).unwrap())
            .collect();
        let first = images.first().expect("a picture").to_picture().unwrap();
        assert_eq!(number_of(&first), Some(15), "{codec:?}");
        assert_eq!(all[15].data[..4], [0, 0, 0, 1], "{codec:?}");
    }
}

#[test]
fn the_decoder_follows_a_new_size() {
    for codec in [Codec::H265, Codec::H264] {
        let Some((_, mut decoder)) = pair(settings(codec, 640, 360)) else {
            continue;
        };
        let sizes = [(1920, 1080), (640, 360), (1080, 1920), (1280, 720)];
        for (round, (width, height)) in (0..).zip(sizes) {
            let mut encoder = Encoder::new(settings(codec, width, height)).unwrap();
            let mut last = None;
            for number in round * 100..round * 100 + 8 {
                for encoded in encode(&mut encoder, number, false) {
                    last = decoder.decode(&encoded.data).unwrap().pop().or(last);
                }
            }
            let last = last.expect("a picture");
            assert_eq!(last.size(), (width, height), "{codec:?}");
            let number = number_of(&last.to_picture().unwrap()).expect("a number");
            assert_eq!(number / 100, round, "{codec:?}");
        }
    }
}

#[test]
fn nonsense_is_an_error_or_nothing_but_no_crash() {
    for codec in [Codec::H265, Codec::H264] {
        let Ok(mut decoder) = Decoder::new(codec, Graphics::new().ok().as_ref()) else {
            continue;
        };
        for data in [&[0_u8; 1][..], &[0, 0, 0, 1, 0x40, 1, 255, 255], &[7; 5000]] {
            match decoder.decode(data) {
                Ok(images) => assert!(images.is_empty(), "{codec:?}"),
                Err(CodecError::Failed(_)) => decoder = Decoder::new(codec, None).unwrap(),
                Err(error) => panic!("{error}"),
            }
        }
    }
}

/// For `docs/measurements.md`.
#[test]
#[ignore = "a measurement"]
fn measure() {
    println!("{:?}", connect_windows::codecs());
    for codec in [Codec::H265, Codec::H264] {
        for (height, width, frame_rate) in [(1080, 1920, 60), (720, 1280, 30)] {
            let settings = Settings {
                frame_rate,
                bitrate: 8_000_000,
                ..settings(codec, width, height)
            };
            let Some((mut encoder, mut decoder)) = pair(settings) else {
                continue;
            };
            let pictures: Vec<_> = (0..60)
                .map(|number| test_picture(width as usize, height as usize, number))
                .collect();
            let (mut encoding, mut decoding) = (Vec::new(), Vec::new());
            let (start, mut next) = (Instant::now(), Instant::now());
            for number in 0..300 {
                next += Duration::from_secs(1) / frame_rate;
                sleep(next.saturating_duration_since(Instant::now()));
                let picture = &pictures[number % pictures.len()];
                for encoded in encoder.encode(picture, Instant::now(), false).unwrap() {
                    encoding.push(encoded.captured.elapsed());
                    let begin = Instant::now();
                    let images = decoder.decode(&encoded.data).unwrap();
                    if !images.is_empty() {
                        decoding.push(begin.elapsed());
                    }
                }
            }
            let rate = 300.0 / start.elapsed().as_secs_f64();
            encoding.sort();
            decoding.sort();
            let at = |all: &[Duration], share: usize| {
                all.get(all.len().saturating_sub(1) * share / 100).copied()
            };
            println!(
                "{} {codec:?} {height}p{frame_rate}: {rate:.1}/s, encode p50 {:?} p95 {:?}, \
                 decode p50 {:?} p95 {:?}, {} and {} of 300",
                encoder.name(),
                at(&encoding, 50),
                at(&encoding, 95),
                at(&decoding, 50),
                at(&decoding, 95),
                encoding.len(),
                decoding.len(),
            );
        }
    }
}
