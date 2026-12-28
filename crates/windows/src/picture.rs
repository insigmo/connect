//! Pictures in memory.

#![allow(
    clippy::cast_possible_truncation,
    reason = "sizes of pictures, and sums that are scaled back to a byte"
)]

/// A picture in NV12: a plane of brightness, then a plane of pairs of colour with
/// half the width and height. No gaps between the lines.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    width: usize,
    height: usize,
    data: Vec<u8>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}x{})", self.width, self.height)
    }
}

/// Bytes of a picture of this size.
fn len(width: usize, height: usize) -> usize {
    width * height * 3 / 2
}

impl Picture {
    /// `None` if a side is odd or zero, or if `data` has another length.
    #[must_use]
    pub fn new(width: usize, height: usize, data: Vec<u8>) -> Option<Self> {
        let is_even =
            width > 0 && height > 0 && width.is_multiple_of(2) && height.is_multiple_of(2);
        (is_even && data.len() == len(width, height)).then_some(Self {
            width,
            height,
            data,
        })
    }

    /// Copies a picture whose lines are `stride` bytes apart and whose planes have
    /// `rows` lines, of which the first ones are visible. `None` if it does not fit.
    #[must_use]
    pub fn from_strided(
        width: usize,
        height: usize,
        source: &[u8],
        stride: usize,
        rows: usize,
    ) -> Option<Self> {
        if stride < width || rows < height || source.len() < len(stride, rows) {
            return None;
        }
        let (luma, chroma) = source.split_at(stride * rows);
        let mut data = Vec::with_capacity(len(width, height));
        for line in luma.chunks(stride).take(height) {
            data.extend_from_slice(&line[..width]);
        }
        for line in chroma.chunks(stride).take(height / 2) {
            data.extend_from_slice(line.get(..width)?);
        }
        Self::new(width, height, data)
    }

    /// Pixels in a line.
    #[must_use]
    pub fn width(&self) -> usize {
        self.width
    }

    /// Lines.
    #[must_use]
    pub fn height(&self) -> usize {
        self.height
    }

    /// Both planes.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The plane of brightness.
    #[must_use]
    pub fn luma(&self) -> &[u8] {
        &self.data[..self.width * self.height]
    }

    /// The same picture with another size. Every new pixel is the mean of the area
    /// that it covers, so that fine patterns do not flicker.
    ///
    /// # Panics
    ///
    /// Panics if a side is odd or zero.
    #[must_use]
    pub fn scaled(&self, width: usize, height: usize) -> Self {
        assert!(width > 0 && height > 0 && width.is_multiple_of(2) && height.is_multiple_of(2));
        if (width, height) == (self.width, self.height) {
            return self.clone();
        }
        let mut data = vec![0; len(width, height)];
        let (luma, chroma) = data.split_at_mut(width * height);
        let (from_luma, from_chroma) = self.data.split_at(self.width * self.height);
        scale::<1>(from_luma, (self.width, self.height), luma, (width, height));
        scale::<2>(
            from_chroma,
            (self.width / 2, self.height / 2),
            chroma,
            (width / 2, height / 2),
        );
        Self {
            width,
            height,
            data,
        }
    }
}

/// Weights add up to this.
const ONE: usize = 1 << 12;

/// Which old pixels a new one covers, and how much of it each of them is.
struct Cover {
    first: usize,
    weights: Vec<u32>,
}

fn covers(from: usize, to: usize) -> Vec<Cover> {
    let cover = |index: usize| {
        // In units of 1/to of an old pixel, the new one is `from` wide.
        let (start, end) = (index * from, (index + 1) * from);
        let first = start / to;
        let last = end.div_ceil(to);
        let mut left = ONE;
        let mut weights: Vec<u32> = (first..last)
            .map(|pixel| {
                let part = end.min((pixel + 1) * to) - start.max(pixel * to);
                let weight = (part * ONE / from).min(left);
                left -= weight;
                weight as u32
            })
            .collect();
        // What the divisions have cut off.
        weights[0] += left as u32;
        Cover { first, weights }
    };
    (0..to).map(cover).collect()
}

/// Scales a plane with `N` bytes for each pixel.
fn scale<const N: usize>(
    from: &[u8],
    (from_width, from_height): (usize, usize),
    to: &mut [u8],
    (width, height): (usize, usize),
) {
    let columns = covers(from_width, width);
    let lines = covers(from_height, height);
    let mut sums = vec![0_u32; from_width * N];
    for (line, out) in lines.iter().zip(to.chunks_exact_mut(width * N)) {
        sums.fill(0);
        let sources = from.chunks_exact(from_width * N).skip(line.first);
        for (weight, source) in line.weights.iter().zip(sources) {
            for (sum, byte) in sums.iter_mut().zip(source) {
                *sum += weight * u32::from(*byte);
            }
        }
        for (column, out) in columns.iter().zip(out.chunks_exact_mut(N)) {
            for (part, out) in out.iter_mut().enumerate() {
                let covered = sums[column.first * N + part..].iter().step_by(N);
                let sum: u64 = covered
                    .zip(&column.weights)
                    .map(|(sum, weight)| u64::from(*sum) * u64::from(*weight))
                    .sum();
                *out = (sum / (ONE * ONE) as u64) as u8;
            }
        }
    }
}

/// Bits of the number that [`test_picture`] draws.
const BITS: usize = 32;
/// Squares in a line of the number.
const SQUARES: usize = 8;

/// A picture for tests and for development without a camera: slow stripes, and
/// `number` as black and white squares that survive any codec.
///
/// # Panics
///
/// Panics if a side is odd or zero.
#[must_use]
pub fn test_picture(width: usize, height: usize, number: u32) -> Picture {
    let mut data = vec![128; len(width, height)];
    let moved = number as usize * 2;
    let line: Vec<u8> = (0..width + 256)
        .map(|x| 64 + ((x * 512 / width.max(1)) % 128) as u8)
        .collect();
    let (luma, chroma) = data.split_at_mut(width * height);
    for (y, out) in luma.chunks_exact_mut(width).enumerate() {
        let from = (moved + y / 4) % 256;
        out.copy_from_slice(&line[from..from + width]);
    }
    for (y, out) in chroma.chunks_exact_mut(width).enumerate() {
        for pair in out.chunks_exact_mut(2) {
            pair[0] = 96 + (y * 128 / height) as u8;
            pair[1] = 160 - (y * 128 / height) as u8;
        }
    }
    let side = square(width, height);
    for (index, corner) in squares(side).enumerate() {
        let is_set = number >> index & 1 == 1;
        for y in corner.1..corner.1 + side {
            let line = &mut luma[y * width..][corner.0..corner.0 + side];
            line.fill(if is_set { 235 } else { 16 });
        }
    }
    Picture::new(width, height, data).expect("both sides are even")
}

fn square(width: usize, height: usize) -> usize {
    (width / SQUARES).min(height / (BITS / SQUARES)) / 2
}

fn squares(side: usize) -> impl Iterator<Item = (usize, usize)> {
    (0..BITS).map(move |index| (index % SQUARES * side, index / SQUARES * side))
}

/// The number in a [`test_picture`] of any size, also after a codec. `None` if the
/// picture shows something else or is too damaged.
#[must_use]
pub fn number_of(picture: &Picture) -> Option<u32> {
    let (width, luma) = (picture.width, picture.luma());
    let side = square(width, picture.height);
    let mut number = 0;
    for (index, corner) in squares(side).enumerate() {
        let middle = side / 4..(side * 3 / 4).max(side / 4 + 1);
        let mut sum = 0_usize;
        for y in middle.clone() {
            let line = &luma[(corner.1 + y) * width + corner.0..];
            sum += line[middle.clone()]
                .iter()
                .map(|b| usize::from(*b))
                .sum::<usize>();
        }
        match sum / (middle.len() * middle.len()) {
            0..70 => {}
            180.. => number |= 1 << index,
            _ => return None,
        }
    }
    Some(number)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_pictures_are_accepted() {
        assert!(Picture::new(4, 2, vec![0; 12]).is_some());
        for (width, height, len) in [(4, 2, 11), (3, 2, 9), (4, 1, 6), (0, 0, 0)] {
            assert!(Picture::new(width, height, vec![0; len]).is_none());
        }
    }

    #[test]
    fn margins_are_cut_off() {
        // Two visible columns of four, two visible lines of four.
        #[rustfmt::skip]
        let source = [
            1, 2, 0, 0,  3, 4, 0, 0,  0, 0, 0, 0,  0, 0, 0, 0,
            5, 6, 0, 0,  0, 0, 0, 0,
        ];
        let picture = Picture::from_strided(2, 2, &source, 4, 4).unwrap();
        assert_eq!(picture.data(), [1, 2, 3, 4, 5, 6]);
        assert!(Picture::from_strided(2, 2, &source[1..], 4, 4).is_none());
        assert!(Picture::from_strided(6, 2, &source, 4, 4).is_none());
    }

    #[test]
    fn a_scaled_picture_keeps_its_brightness() {
        for (width, height) in [
            (1280, 720),
            (960, 540),
            (640, 360),
            (320, 180),
            (1922, 1082),
        ] {
            let grey = Picture::new(1920, 1080, vec![200; len(1920, 1080)]).unwrap();
            let scaled = grey.scaled(width, height);
            assert_eq!((scaled.width(), scaled.height()), (width, height));
            let (least, most) = (scaled.data().iter().min(), scaled.data().iter().max());
            assert!(
                least >= Some(&199) && most <= Some(&200),
                "{least:?} {most:?}"
            );
        }
        let halves = Picture::new(4, 2, vec![0, 100, 50, 150, 0, 100, 50, 150, 10, 20, 30, 40]);
        let scaled = halves.unwrap().scaled(2, 2);
        assert_eq!(scaled.data(), [50, 100, 50, 100, 20, 30]);
    }

    #[test]
    fn the_number_survives_scaling() {
        for number in [0, 1, 0xdead_beef, u32::MAX] {
            let picture = test_picture(1920, 1080, number);
            assert_eq!(number_of(&picture), Some(number));
            assert_eq!(number_of(&picture.scaled(320, 180)), Some(number));
        }
        let grey = Picture::new(320, 180, vec![128; len(320, 180)]).unwrap();
        assert_eq!(number_of(&grey), None);
    }
}
