//! Every encoder of this computer, not only the preferred one.

use super::*;
use crate::picture::test_picture;

/// A picture with grain, which a codec keeps or drops as the bitrate allows.
fn grain(number: u32, state: &mut u32) -> Picture {
    let (width, height) = (1280, 720);
    let mut data = test_picture(width, height, number).data().to_vec();
    for byte in &mut data[..width * height] {
        *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *byte = byte.saturating_add((*state >> 28) as u8);
    }
    Picture::new(width, height, data).unwrap()
}

fn all(codec: Codec) -> Vec<IMFActivate> {
    let find = |flags| {
        let format = Some(codec.format());
        find(MFT_CATEGORY_VIDEO_ENCODER, flags, PICTURES, format).unwrap()
    };
    let mut all = find(MFT_ENUM_FLAG_HARDWARE);
    all.extend(find(MFT_ENUM_FLAG_SYNCMFT));
    all
}

fn settings(codec: Codec, bitrate: u32) -> Settings {
    Settings {
        codec,
        width: 1280,
        height: 720,
        frame_rate: 30,
        bitrate,
        max_keyframe_len: 100_000,
    }
}

/// Bits per second of the second of the two seconds that it encodes.
fn rate(encoder: &mut Encoder, at: &mut Instant, state: &mut u32) -> usize {
    let mut bytes = 0;
    for number in 0..60 {
        *at += Duration::from_secs(1) / 30;
        let encoded = encoder.encode(&grain(number, state), *at, false).unwrap();
        if number >= 30 {
            bytes += encoded.iter().map(|one| one.data.len()).sum::<usize>();
        }
    }
    bytes * 8
}

#[test]
fn every_chip_follows_the_bitrate_or_says_that_it_does_not() {
    if start_media().is_err() {
        println!("SKIPPED: no Media Foundation");
        return;
    }
    for codec in [Codec::H265, Codec::H264] {
        for activate in all(codec) {
            let name = name(&activate);
            let mut encoder = match Encoder::try_open(&activate, settings(codec, 3_000_000)) {
                Ok(encoder) => encoder,
                Err(error) => {
                    println!("{name}: does not open, {:?}", error.code());
                    continue;
                }
            };
            let (mut at, mut state) = (Instant::now(), 1);
            let mut rates = vec![rate(&mut encoder, &mut at, &mut state)];
            let mut accepted = true;
            for bitrate in [800_000, 5_000_000] {
                accepted &= encoder.set_bitrate(bitrate);
                rates.push(rate(&mut encoder, &mut at, &mut state));
            }
            let is_hardware = encoder.is_hardware();
            println!("{name}: hardware {is_hardware}, accepted {accepted}, {rates:?} bit/s");
            if is_hardware && accepted {
                assert!(rates[1] < 1_200_000, "{name}: {rates:?}");
                assert!(
                    (3_500_000..6_500_000).contains(&rates[2]),
                    "{name}: {rates:?}"
                );
            }
        }
    }
}

/// The bitrate of a call begins low and grows quickly.
#[test]
fn no_change_of_the_bitrate_stops_the_encoder() {
    for codec in [Codec::H265, Codec::H264] {
        let of = |bitrate| Settings {
            width: 640,
            height: 360,
            max_keyframe_len: bitrate as usize * 3 / 80,
            ..settings(codec, bitrate)
        };
        let Ok(mut encoder) = Encoder::new(of(170_000)) else {
            println!("SKIPPED {codec:?}");
            continue;
        };
        let (mut at, mut state, mut renewed) = (Instant::now(), 1, 0);
        let bitrates = [
            430_000, 455_000, 510_000, 1_300_000, 9_000_000, 12_000_000, 100_000,
        ];
        for bitrate in bitrates {
            if !encoder.set_bitrate(bitrate) {
                drop(encoder);
                encoder = Encoder::new(of(bitrate)).unwrap();
                renewed += 1;
            }
            assert_eq!(encoder.settings().bitrate, bitrate);
            for number in 0..12 {
                at += Duration::from_secs(1) / 30;
                let picture = grain(number, &mut state).scaled(640, 360);
                encoder.encode(&picture, at, false).unwrap();
            }
        }
        println!(
            "{codec:?}: {renewed} new encoders for {} changes",
            bitrates.len()
        );
    }
}
