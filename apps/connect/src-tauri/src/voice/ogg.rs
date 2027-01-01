//! The container of a voice message: Opus in Ogg, by RFC 7845 and RFC 3533.
//!
//! What [`read`] gets comes from other people, so nothing in it is believed: every
//! length is checked, and the duration is counted from the packets.

/// Samples in a second. All positions in such a file count these, whatever was recorded.
pub(super) const RATE: u32 = 48_000;
/// Bars of the picture of a voice message.
pub(super) const BARS: usize = 64;
/// The highest bar.
pub(super) const HIGHEST: u8 = 31;
/// The comment with the bars. Other players ignore it.
const WAVE: &[u8] = b"CONNECT_WAVE=";
const VENDOR: &[u8] = b"Connect";

/// Packets of one page. A player can jump to the beginning of each page.
const PAGE_PACKETS: usize = 50;
const MAX_SEGMENTS: usize = 255;
/// Header of a page without its list of segments.
const PAGE_HEADER: usize = 27;
/// The list of comments of a strange file is not read any further.
const MAX_COMMENTS: u32 = 1024;
/// Names the only stream of our files.
const SERIAL: u32 = 1;

const CONTINUED: u8 = 1;
const FIRST: u8 = 2;
const LAST: u8 = 4;

/// Sound in packets of Opus.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Sound {
    pub(super) packets: Vec<Vec<u8>>,
    /// Samples at the beginning that only the decoder needs.
    pub(super) skip: u16,
    /// Samples that are heard.
    pub(super) samples: u64,
    /// How loud it is from the beginning to the end, [`BARS`] numbers up to [`HIGHEST`].
    /// Empty if the file does not say so.
    pub(super) wave: Vec<u8>,
}

/// The content of a file with this sound.
pub(super) fn write(sound: &Sound) -> Vec<u8> {
    let mut pages = Pages::default();
    pages.add(FIRST, 0, &[&head(sound.skip)]);
    pages.add(0, 0, &[&tags(&sound.wave)]);

    let end = u64::from(sound.skip) + sound.samples;
    let (mut position, mut page, mut segments) = (0, Vec::new(), 0);
    let mut packets = sound.packets.iter().peekable();
    while let Some(packet) = packets.next() {
        position += duration(packet).unwrap_or(0);
        page.push(packet.as_slice());
        segments += segments_of(packet);
        let Some(next) = packets.peek() else {
            break;
        };
        if page.len() == PAGE_PACKETS || segments + segments_of(next) > MAX_SEGMENTS {
            pages.add(0, position, &page);
            page.clear();
            segments = 0;
        }
    }
    // The position of the last page cuts off what nobody should hear.
    pages.add(LAST, end.min(position), &page);
    pages.bytes
}

fn head(skip: u16) -> Vec<u8> {
    let mut head = b"OpusHead\x01\x01".to_vec();
    head.extend(skip.to_le_bytes());
    head.extend(RATE.to_le_bytes());
    // No gain, and the usual order of channels.
    head.extend([0, 0, 0]);
    head
}

fn tags(wave: &[u8]) -> Vec<u8> {
    let mut tags = b"OpusTags".to_vec();
    let mut add = |text: &[u8]| {
        tags.extend(u32::try_from(text.len()).unwrap_or(0).to_le_bytes());
        tags.extend(text);
    };
    add(VENDOR);
    let comment: Vec<u8> = WAVE
        .iter()
        .copied()
        .chain(wave.iter().map(|bar| letter(*bar)))
        .collect();
    let count = u32::from(!wave.is_empty());
    tags.extend(count.to_le_bytes());
    if count > 0 {
        tags.extend(u32::try_from(comment.len()).unwrap_or(0).to_le_bytes());
        tags.extend(comment);
    }
    tags
}

/// One letter for each height, so that the comment is a text as the format demands.
fn letter(bar: u8) -> u8 {
    match bar.min(HIGHEST) {
        small @ 0..=9 => b'0' + small,
        large => b'a' + large - 10,
    }
}

fn height(letter: u8) -> Option<u8> {
    match letter {
        b'0'..=b'9' => Some(letter - b'0'),
        b'a'..=b'v' => Some(letter - b'a' + 10),
        _ => None,
    }
}

/// How many pieces of at most 255 bytes a packet needs. The last one is shorter than that.
fn segments_of(packet: &[u8]) -> usize {
    packet.len() / 255 + 1
}

#[derive(Default)]
struct Pages {
    bytes: Vec<u8>,
    count: u32,
}

impl Pages {
    /// Adds a page with whole packets. They have to fit.
    fn add(&mut self, flags: u8, position: u64, packets: &[&[u8]]) {
        let start = self.bytes.len();
        self.bytes.extend(b"OggS\0");
        self.bytes.push(flags);
        self.bytes.extend(position.to_le_bytes());
        self.bytes.extend(SERIAL.to_le_bytes());
        self.bytes.extend(self.count.to_le_bytes());
        // The checksum is made with zeros in its place.
        self.bytes.extend([0; 4]);
        let segments: Vec<u8> = packets
            .iter()
            .flat_map(|packet| {
                let rest = u8::try_from(packet.len() % 255).unwrap_or(0);
                std::iter::repeat_n(255, packet.len() / 255).chain([rest])
            })
            .collect();
        self.bytes.push(u8::try_from(segments.len()).unwrap_or(0));
        self.bytes.extend(segments);
        for packet in packets {
            self.bytes.extend(*packet);
        }
        let sum = checksum(&self.bytes[start..]);
        self.bytes[start + 22..start + 26].copy_from_slice(&sum.to_le_bytes());
        self.count += 1;
    }
}

/// The CRC of Ogg: not reversed, and it begins with zero.
fn checksum(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let (mut table, mut index) = ([0; 256], 0);
        while index < 256 {
            #[allow(clippy::cast_possible_truncation, reason = "below 256")]
            let mut value = (index as u32) << 24;
            let mut bit = 0;
            while bit < 8 {
                let carry = value >> 31;
                value = (value << 1) ^ (carry * 0x04c1_1db7);
                bit += 1;
            }
            table[index] = value;
            index += 1;
        }
        table
    };
    bytes.iter().fold(0, |sum, byte| {
        (sum << 8) ^ TABLE[((sum >> 24) as u8 ^ byte) as usize]
    })
}

/// How long a packet sounds, in samples. `None` if it is not one of Opus.
fn duration(packet: &[u8]) -> Option<u64> {
    let samples = opus::packet::get_nb_samples(packet, RATE).ok()?;
    (samples > 0).then_some(samples as u64)
}

/// Reads a file. `None` if it is not sound in Opus with one or two channels.
pub(super) fn read(bytes: &[u8]) -> Option<Sound> {
    let (packets, end) = packets(bytes)?;
    let mut packets = packets.into_iter();
    let skip = read_head(&packets.next()?)?;
    let wave = read_wave(&packets.next()?)?;
    let packets: Vec<_> = packets.collect();
    let sum: Option<u64> = packets.iter().map(|packet| duration(packet)).sum();
    Some(Sound {
        samples: sum?.min(end).checked_sub(u64::from(skip))?,
        packets,
        skip,
        wave,
    })
}

/// All packets of the first stream, and the position at which it ends.
fn packets(mut bytes: &[u8]) -> Option<(Vec<Vec<u8>>, u64)> {
    let (mut packets, mut open, mut stream, mut end) = (Vec::new(), None, None, 0);
    while !bytes.is_empty() {
        let header = bytes.get(..PAGE_HEADER)?;
        if !header.starts_with(b"OggS\0") {
            return None;
        }
        let count = usize::from(header[26]);
        let segments = bytes.get(PAGE_HEADER..PAGE_HEADER + count)?;
        let start = PAGE_HEADER + count;
        let len: usize = segments.iter().map(|len| usize::from(*len)).sum();
        let (page, rest) = bytes.split_at_checked(start + len)?;
        bytes = rest;

        let mut zeroed = page.to_vec();
        zeroed[22..26].fill(0);
        if checksum(&zeroed).to_le_bytes() != page[22..26] {
            return None;
        }
        if *stream.get_or_insert(&page[14..18]) != &page[14..18] {
            continue;
        }
        if (page[5] & CONTINUED != 0) != open.is_some() {
            return None;
        }
        let position = u64::from_le_bytes(page[6..14].try_into().ok()?);
        let mut content = &page[start..];
        for len in segments {
            let (piece, rest) = content.split_at_checked(usize::from(*len))?;
            content = rest;
            open.get_or_insert_with(Vec::new).extend(piece);
            if *len < 255 {
                packets.extend(open.take());
                // A page in which no packet ends has no position.
                end = position;
            }
        }
    }
    open.is_none().then_some((packets, end))
}

/// The samples to skip.
fn read_head(head: &[u8]) -> Option<u16> {
    let rest = head.strip_prefix(b"OpusHead")?;
    let &[version, channels, skip_low, skip_high, ..] = rest else {
        return None;
    };
    // The last byte says how more than two channels would be arranged.
    let is_known = version & 0xf0 == 0 && matches!(channels, 1 | 2) && rest.get(10) == Some(&0);
    is_known.then(|| u16::from_le_bytes([skip_low, skip_high]))
}

/// The bars, or nothing if the comments have none that can be used.
fn read_wave(tags: &[u8]) -> Option<Vec<u8>> {
    fn number(bytes: &mut &[u8]) -> Option<u32> {
        let (number, rest) = bytes.split_first_chunk()?;
        *bytes = rest;
        Some(u32::from_le_bytes(*number))
    }
    fn text<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
        let len = usize::try_from(number(bytes)?).ok()?;
        let (text, rest) = bytes.split_at_checked(len)?;
        *bytes = rest;
        Some(text)
    }
    let mut rest = tags.strip_prefix(b"OpusTags")?;
    text(&mut rest)?;
    for _ in 0..number(&mut rest)?.min(MAX_COMMENTS) {
        if let Some(wave) = text(&mut rest)?.strip_prefix(WAVE) {
            let bars: Option<Vec<_>> = wave.iter().map(|letter| height(*letter)).collect();
            return Some(bars.filter(|bars| bars.len() == BARS).unwrap_or_default());
        }
    }
    Some(Vec::new())
}

#[cfg(test)]
#[allow(clippy::cast_possible_truncation, reason = "numbers for a test")]
mod tests {
    use super::*;

    /// 20 ms, by its first byte. The rest is never looked at.
    fn packet(len: usize) -> Vec<u8> {
        let mut packet = vec![7; len];
        packet[0] = 0x78;
        packet
    }

    fn sound(packets: usize, len: usize) -> Sound {
        Sound {
            packets: (0..packets).map(|n| packet(len + n % 300)).collect(),
            skip: 312,
            samples: packets as u64 * 960 - 312 - 100,
            wave: (0..BARS).map(|bar| (bar % 32) as u8).collect(),
        }
    }

    fn pages(file: &[u8]) -> usize {
        file.windows(5).filter(|part| *part == b"OggS\0").count()
    }

    #[test]
    fn a_written_file_is_read_back() {
        for sound in [sound(1, 80), sound(50, 1), sound(51, 100), sound(700, 1000)] {
            let file = write(&sound);
            assert_eq!(read(&file), Some(sound));
        }
        // Two pages with the headers, then one for each second.
        assert_eq!(pages(&write(&sound(149, 80))), 5);
        let silent = Sound {
            wave: Vec::new(),
            ..sound(3, 80)
        };
        assert_eq!(read(&write(&silent)), Some(silent));
    }

    #[test]
    fn the_checksum_is_that_of_ogg() {
        assert_eq!(checksum(b""), 0);
        // The check value of CRC-32/POSIX, which only turns the result over at the end.
        assert_eq!(checksum(b"123456789"), 0x89a1_897f);
    }

    #[test]
    fn the_length_of_a_packet_follows_from_its_beginning() {
        let length = |packet: &[u8]| duration(packet);
        assert_eq!(length(&[0x78]), Some(960));
        assert_eq!(length(&[0x18]), Some(2_880));
        assert_eq!(length(&[0x80]), Some(120));
        assert_eq!(length(&[0x79, 1]), Some(1_920));
        assert_eq!(length(&[0x7b, 3]), Some(2_880));
        // None at all, more than 120 ms, and no number of frames.
        for wrong in [&[][..], &[0x7b, 0], &[0x7b, 7], &[0x7b]] {
            assert_eq!(length(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn a_strange_file_is_refused() {
        let good = write(&sound(120, 90));
        for len in [0, 3, 26, 40, good.len() / 2, good.len() - 1] {
            assert_eq!(read(&good[..len]), None, "{len}");
        }
        for index in [0, 5, 14, 22, 26, 27, 40, 200, good.len() - 1] {
            let mut damaged = good.clone();
            damaged[index] ^= 0x41;
            assert_eq!(read(&damaged), None, "{index}");
        }
        assert_eq!(read(b"RIFF\0\0\0\0WAVEfmt "), None);
        // Another codec in the same container.
        let mut pages = Pages::default();
        pages.add(FIRST, 0, &[b"\x01vorbis and more"]);
        assert_eq!(read(&pages.bytes), None);
    }

    #[test]
    fn nothing_in_a_file_is_believed() {
        // It claims to last for ever, with a picture that is too long.
        let mut pages = Pages::default();
        pages.add(FIRST, 0, &[&head(312)]);
        pages.add(0, 0, &[&tags(&[5; 65])]);
        pages.add(LAST, u64::MAX, &[&packet(80), &packet(80)]);
        let read_back = read(&pages.bytes).unwrap();
        assert_eq!(read_back.samples, 2 * 960 - 312);
        assert!(read_back.wave.is_empty());

        // Comments that claim to be longer than they are.
        let mut pages = Pages::default();
        pages.add(FIRST, 0, &[&head(0)]);
        pages.add(0, 0, &[b"OpusTags\xff\xff\xff\xff"]);
        assert_eq!(read(&pages.bytes), None);

        // Less sound than has to be skipped.
        let mut pages = Pages::default();
        pages.add(FIRST, 0, &[&head(5_000)]);
        pages.add(0, 0, &[&tags(&[])]);
        pages.add(LAST, 960, &[&packet(80)]);
        assert_eq!(read(&pages.bytes), None);
    }

    #[test]
    fn a_packet_may_go_on_in_the_next_page() {
        // Written by hand, because our own files never do that.
        let long = packet(600);
        let mut pages = Pages::default();
        pages.add(FIRST, 0, &[&head(0)]);
        pages.add(0, 0, &[&tags(&[])]);
        let mut add = |flags, position: u64, segments: &[u8], content: &[u8]| {
            let start = pages.bytes.len();
            pages.bytes.extend(b"OggS\0");
            pages.bytes.push(flags);
            pages.bytes.extend(position.to_le_bytes());
            pages.bytes.extend(SERIAL.to_le_bytes());
            pages.bytes.extend([0; 8]);
            pages.bytes.push(segments.len() as u8);
            pages.bytes.extend(segments);
            pages.bytes.extend(content);
            let sum = checksum(&pages.bytes[start..]);
            pages.bytes[start + 22..start + 26].copy_from_slice(&sum.to_le_bytes());
        };
        add(0, u64::MAX, &[255, 255], &long[..510]);
        add(CONTINUED | LAST, 960, &[90], &long[510..]);
        let read_back = read(&pages.bytes).unwrap();
        assert_eq!((read_back.packets, read_back.samples), (vec![long], 960));
    }
}
