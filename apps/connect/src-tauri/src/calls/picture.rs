//! The two formats of video, which the chips of the phones encode and decode.

/// How pictures are encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum VideoCodec {
    /// H.265, half the size for the same picture.
    H265,
    /// H.264, for devices without H.265.
    H264,
}

impl VideoCodec {
    /// Recognises the format of a keyframe, which begins with its parameters.
    /// `None` for anything that no encoder here would send.
    pub(super) fn of_keyframe(frame: &[u8]) -> Option<Self> {
        let unit = frame
            .strip_prefix(&[0, 0, 0, 1])
            .or_else(|| frame.strip_prefix(&[0, 0, 1]))?;
        let [first, second, ..] = *unit else {
            return None;
        };
        if first & 0x80 != 0 {
            return None;
        }
        // The first unit may be a delimiter instead of the parameters: 35 in
        // H.265 and 9 in H.264. An H.265 header ends with 1, as there are no
        // layers.
        match (first >> 1, first & 1, second) {
            (32 | 33 | 35, 0, 1) => Some(Self::H265),
            _ if matches!(first & 0x1f, 7 | 9) => Some(Self::H264),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_keyframe_tells_its_format() {
        let of = VideoCodec::of_keyframe;
        assert_eq!(of(&[0, 0, 0, 1, 0x40, 1, 0x0c]), Some(VideoCodec::H265));
        assert_eq!(of(&[0, 0, 1, 0x46, 1, 0x50]), Some(VideoCodec::H265));
        assert_eq!(of(&[0, 0, 0, 1, 0x67, 0x42, 0]), Some(VideoCodec::H264));
        assert_eq!(of(&[0, 0, 0, 1, 0x09, 0x10]), Some(VideoCodec::H264));
        for other in [
            &[][..],
            &[0, 0, 0, 1],
            &[0, 0, 0, 1, 0x40],
            &[1, 2, 3, 4, 0x40, 1],
            &[0, 0, 0, 1, 0xc0, 1, 0],
            // A picture without its parameters.
            &[0, 0, 0, 1, 0x02, 1, 0],
        ] {
            assert_eq!(of(other), None, "{other:?}");
        }
    }
}
