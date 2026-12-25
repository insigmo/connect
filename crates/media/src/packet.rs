//! Wire format of the datagrams.
//!
//! Integers are big-endian. Every datagram starts with
//!
//! | bytes | content |
//! |---|---|
//! | 1 | version in the high half, kind in the low half |
//! | 2 | call tag |
//! | 4 | transport number, one per datagram in each direction |
//!
//! Decoding allocates only for lists whose length is limited here.

use crate::time::{LIMIT, Micros};

/// Version of the format. A datagram of another version is refused.
pub(crate) const VERSION: u8 = 1;

/// Largest encoded audio frame, in bytes: 200 kbit/s at 20 ms.
pub const MAX_AUDIO_FRAME: usize = 500;

/// Largest encoded video frame, in bytes.
pub const MAX_VIDEO_FRAME: usize = 512 * 1024;

/// Smallest supported datagram size. QUIC guarantees more than that.
pub const MIN_DATAGRAM: usize = 600;

/// Largest datagram that is built or read.
pub const MAX_DATAGRAM: usize = 1500;

pub(crate) const HEADER: usize = 7;
const TRANSPORT_OFFSET: usize = 3;
pub(crate) const VIDEO_HEADER: usize = HEADER + 16;
pub(crate) const AUDIO_HEADER: usize = HEADER + 9;
pub(crate) const COPY_HEADER: usize = 3;
const FEEDBACK_HEADER: usize = HEADER + 22;
const REPAIR_LEN: usize = 6;

/// Earlier frames repeated in one audio datagram.
pub(crate) const MAX_COPIES: usize = 3;
/// How far back a repeated frame may lie.
pub(crate) const MAX_COPY_OFFSET: u8 = 16;

/// Data shards in one error correction block.
pub(crate) const BLOCK_DATA: usize = 64;
/// Parity shards that exist for one block. Both sides must use the same number,
/// because the code depends on it. Only a part of them is sent.
pub(crate) const BLOCK_PARITY: usize = 64;
/// Data shards of one frame.
pub(crate) const MAX_SHARDS: usize = 1024;

/// Datagrams described by one feedback report.
pub(crate) const MAX_REPORT: usize = 500;
/// Repair requests in one feedback report.
pub(crate) const MAX_REPAIRS: usize = 16;
/// Resolution of the reported arrival times, in microseconds.
pub(crate) const ARRIVAL_UNIT: Micros = 32;
const NOT_ARRIVED: u16 = u16::MAX;

const KIND_AUDIO: u8 = 1;
const KIND_VIDEO: u8 = 2;
const KIND_FEEDBACK: u8 = 3;
const KIND_PADDING: u8 = 4;

const FEEDBACK_VIDEO_ON: u8 = 1;
const FEEDBACK_KEYFRAME: u8 = 2;
const KEYFRAME_BIT: u32 = 1 << 31;

/// Why a received datagram was refused. The call goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PacketError {
    /// The peer uses another version of the format.
    #[error("unsupported media format version {0}")]
    Version(u8),
    /// It belongs to another call, usually the previous one.
    #[error("datagram belongs to another call")]
    OtherCall,
    /// It does not follow the format or exceeds a limit.
    #[error("malformed media datagram")]
    Malformed,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Packet<'a> {
    pub call: u16,
    pub transport: u32,
    pub body: Body<'a>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Body<'a> {
    Audio(Audio<'a>),
    Video(Video<'a>),
    Feedback(Feedback),
    Padding,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Audio<'a> {
    /// Number of the frame: one per 20 ms.
    pub frame: u32,
    pub capture_ms: u32,
    pub data: &'a [u8],
    /// Earlier frames: how many frames back, and the frame.
    pub copies: Vec<(u8, &'a [u8])>,
}

/// What all datagrams of one video frame have in common.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameInfo {
    pub frame: u32,
    pub capture_ms: u32,
    pub keyframe: bool,
    /// Bytes in the frame.
    pub len: u32,
    /// Data shards in the frame. Shard `i` belongs to block `i % blocks`, so a
    /// burst of losses is spread over the blocks.
    pub shards: u16,
}

impl FrameInfo {
    /// Shard size: the smallest even one that fits, as the code needs it even.
    pub fn shard_len(&self) -> usize {
        (self.len as usize)
            .div_ceil(usize::from(self.shards).max(1))
            .next_multiple_of(2)
    }

    pub fn blocks(&self) -> usize {
        usize::from(self.shards).div_ceil(BLOCK_DATA)
    }

    /// Data shards in one block.
    pub fn block_data(&self, block: usize) -> usize {
        usize::from(self.shards)
            .saturating_sub(block)
            .div_ceil(self.blocks().max(1))
    }

    fn is_valid(&self) -> bool {
        (1..=MAX_VIDEO_FRAME).contains(&(self.len as usize))
            && (1..=MAX_SHARDS).contains(&usize::from(self.shards))
            && u32::from(self.shards) <= self.len
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Video<'a> {
    pub info: FrameInfo,
    pub block: u8,
    /// Position in the block: first the data shards, then the parity.
    pub index: u8,
    pub shard: &'a [u8],
}

/// Asks for more shards of a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Repair {
    pub frame: u32,
    pub block: u8,
    /// Missing shards. Zero: nothing of the frame has arrived.
    pub missing: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Feedback {
    /// The sender of this report is sending video.
    pub video_on: bool,
    /// Decoding is stuck and needs a keyframe newer than this frame.
    pub keyframe_after: Option<u32>,
    pub repairs: Vec<Repair>,
    /// Time from the newest arrival to this report.
    pub hold: Micros,
    /// Transport number of the first entry in `arrivals`.
    pub first: u32,
    /// Arrival times on the reporter's clock. `None`: not arrived.
    pub arrivals: Vec<Option<Micros>>,
}

fn header(kind: u8, call: u16, capacity: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(capacity);
    out.push(VERSION << 4 | kind);
    out.extend(call.to_be_bytes());
    out.extend([0; 4]);
    out
}

/// Writes the transport number, which is known only when the datagram leaves.
pub(crate) fn set_transport(datagram: &mut [u8], transport: u32) {
    if let Some(field) = datagram.get_mut(TRANSPORT_OFFSET..HEADER) {
        field.copy_from_slice(&transport.to_be_bytes());
    }
}

fn low_u8(value: usize) -> u8 {
    u8::try_from(value).unwrap_or(u8::MAX)
}

fn low_u16(value: usize) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}

pub(crate) fn encode_audio(call: u16, audio: &Audio<'_>) -> Vec<u8> {
    let copies: usize = audio
        .copies
        .iter()
        .map(|(_, copy)| copy.len() + COPY_HEADER)
        .sum();
    let mut out = header(KIND_AUDIO, call, AUDIO_HEADER + copies + audio.data.len());
    out.extend(audio.frame.to_be_bytes());
    out.extend(audio.capture_ms.to_be_bytes());
    out.push(low_u8(audio.copies.len()));
    for (offset, data) in &audio.copies {
        out.push(*offset);
        out.extend(low_u16(data.len()).to_be_bytes());
    }
    for (_, data) in &audio.copies {
        out.extend(*data);
    }
    out.extend(audio.data);
    out
}

pub(crate) fn encode_video(call: u16, video: &Video<'_>) -> Vec<u8> {
    let info = &video.info;
    let keyframe = if info.keyframe { KEYFRAME_BIT } else { 0 };
    let mut out = header(KIND_VIDEO, call, VIDEO_HEADER + video.shard.len());
    out.extend(info.frame.to_be_bytes());
    out.extend(info.capture_ms.to_be_bytes());
    out.extend((info.len | keyframe).to_be_bytes());
    out.extend(info.shards.to_be_bytes());
    out.push(video.block);
    out.push(video.index);
    out.extend(video.shard);
    out
}

pub(crate) fn encode_padding(call: u16, len: usize) -> Vec<u8> {
    let len = len.clamp(HEADER, MAX_DATAGRAM);
    let mut out = header(KIND_PADDING, call, len);
    out.resize(len, 0);
    out
}

/// Arrivals that fit into a report of at most `max_len` bytes.
pub(crate) fn report_capacity(max_len: usize, repairs: usize) -> usize {
    (max_len.saturating_sub(FEEDBACK_HEADER + repairs * REPAIR_LEN) / 2).min(MAX_REPORT)
}

pub(crate) fn encode_feedback(call: u16, feedback: &Feedback) -> Vec<u8> {
    let len = FEEDBACK_HEADER + feedback.repairs.len() * REPAIR_LEN + feedback.arrivals.len() * 2;
    let mut out = header(KIND_FEEDBACK, call, len);
    let mut flags = 0;
    if feedback.video_on {
        flags |= FEEDBACK_VIDEO_ON;
    }
    if feedback.keyframe_after.is_some() {
        flags |= FEEDBACK_KEYFRAME;
    }
    out.push(flags);
    out.extend(feedback.keyframe_after.unwrap_or(0).to_be_bytes());
    out.push(low_u8(feedback.repairs.len()));
    for repair in &feedback.repairs {
        out.extend(repair.frame.to_be_bytes());
        out.push(repair.block);
        out.push(repair.missing);
    }
    let hold = u32::try_from(feedback.hold.max(0)).unwrap_or(u32::MAX);
    out.extend(hold.to_be_bytes());
    out.extend(feedback.first.to_be_bytes());
    let base = feedback.arrivals.iter().flatten().min().copied();
    let base = base.unwrap_or(0).max(0);
    out.extend(base.to_be_bytes());
    for arrival in &feedback.arrivals {
        let offset = arrival.map_or(NOT_ARRIVED, |at| {
            // Too far apart for the field: better unreported than wrong.
            u16::try_from((at - base) / ARRIVAL_UNIT).unwrap_or(NOT_ARRIVED)
        });
        out.extend(offset.to_be_bytes());
    }
    out
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, len: usize) -> Result<&'a [u8], PacketError> {
        let (head, tail) = self.0.split_at_checked(len).ok_or(PacketError::Malformed)?;
        self.0 = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], PacketError> {
        self.bytes(N)?
            .try_into()
            .map_err(|_| PacketError::Malformed)
    }

    fn u8(&mut self) -> Result<u8, PacketError> {
        Ok(u8::from_be_bytes(self.array()?))
    }

    fn u16(&mut self) -> Result<u16, PacketError> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32, PacketError> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, PacketError> {
        Ok(u64::from_be_bytes(self.array()?))
    }
}

fn ensure(condition: bool) -> Result<(), PacketError> {
    condition.then_some(()).ok_or(PacketError::Malformed)
}

pub(crate) fn decode(datagram: &[u8]) -> Result<Packet<'_>, PacketError> {
    ensure(datagram.len() <= MAX_DATAGRAM)?;
    let mut reader = Reader(datagram);
    let first = reader.u8()?;
    if first >> 4 != VERSION {
        return Err(PacketError::Version(first >> 4));
    }
    let call = reader.u16()?;
    let transport = reader.u32()?;
    let body = match first & 0xf {
        KIND_AUDIO => Body::Audio(decode_audio(reader)?),
        KIND_VIDEO => Body::Video(decode_video(reader)?),
        KIND_FEEDBACK => Body::Feedback(decode_feedback(reader)?),
        KIND_PADDING => Body::Padding,
        _ => return Err(PacketError::Malformed),
    };
    Ok(Packet {
        call,
        transport,
        body,
    })
}

fn decode_audio(mut reader: Reader<'_>) -> Result<Audio<'_>, PacketError> {
    let frame = reader.u32()?;
    let capture_ms = reader.u32()?;
    let count = usize::from(reader.u8()?);
    ensure(count <= MAX_COPIES)?;
    let mut entries = [(0, 0); MAX_COPIES];
    let mut previous = 0;
    for entry in entries.iter_mut().take(count) {
        let (offset, len) = (reader.u8()?, usize::from(reader.u16()?));
        ensure(offset > previous && offset <= MAX_COPY_OFFSET && u32::from(offset) <= frame)?;
        ensure(len <= MAX_AUDIO_FRAME)?;
        previous = offset;
        *entry = (offset, len);
    }
    let copies = entries
        .iter()
        .take(count)
        .map(|&(offset, len)| Ok((offset, reader.bytes(len)?)))
        .collect::<Result<_, PacketError>>()?;
    ensure(reader.0.len() <= MAX_AUDIO_FRAME)?;
    Ok(Audio {
        frame,
        capture_ms,
        data: reader.0,
        copies,
    })
}

fn decode_video(mut reader: Reader<'_>) -> Result<Video<'_>, PacketError> {
    let frame = reader.u32()?;
    let capture_ms = reader.u32()?;
    let len = reader.u32()?;
    let shards = reader.u16()?;
    let block = reader.u8()?;
    let index = reader.u8()?;
    let info = FrameInfo {
        frame,
        capture_ms,
        keyframe: len & KEYFRAME_BIT != 0,
        len: len & !KEYFRAME_BIT,
        shards,
    };
    ensure(info.is_valid())?;
    ensure(usize::from(block) < info.blocks())?;
    ensure(usize::from(index) < info.block_data(block.into()) + BLOCK_PARITY)?;
    ensure(reader.0.len() == info.shard_len())?;
    Ok(Video {
        info,
        block,
        index,
        shard: reader.0,
    })
}

fn decode_feedback(mut reader: Reader<'_>) -> Result<Feedback, PacketError> {
    let flags = reader.u8()?;
    let after = reader.u32()?;
    let count = usize::from(reader.u8()?);
    ensure(count <= MAX_REPAIRS)?;
    let repairs = (0..count)
        .map(|_| {
            Ok(Repair {
                frame: reader.u32()?,
                block: reader.u8()?,
                missing: reader.u8()?,
            })
        })
        .collect::<Result<_, PacketError>>()?;
    let hold = Micros::from(reader.u32()?);
    let first = reader.u32()?;
    let base = i64::try_from(reader.u64()?).map_err(|_| PacketError::Malformed)?;
    ensure(base <= LIMIT)?;
    let entries = reader.0;
    ensure(entries.len().is_multiple_of(2) && entries.len() / 2 <= MAX_REPORT)?;
    let arrivals = entries
        .chunks_exact(2)
        .map(|pair| match u16::from_be_bytes([pair[0], pair[1]]) {
            NOT_ARRIVED => None,
            offset => Some(base + Micros::from(offset) * ARRIVAL_UNIT),
        })
        .collect();
    Ok(Feedback {
        video_on: flags & FEEDBACK_VIDEO_ON != 0,
        keyframe_after: (flags & FEEDBACK_KEYFRAME != 0).then_some(after),
        repairs,
        hold,
        first,
        arrivals,
    })
}

#[cfg(test)]
mod tests {
    use proptest::{collection::vec, prelude::*};

    use super::*;

    fn round_trip(mut datagram: Vec<u8>, transport: u32, body: &Body<'_>) {
        set_transport(&mut datagram, transport);
        let packet = decode(&datagram).expect("own datagram is valid");
        assert_eq!((packet.call, packet.transport), (7, transport));
        assert_eq!(&packet.body, body);
    }

    proptest! {
        #[test]
        fn audio_survives(
            frame in 16u32.., capture_ms: u32, transport: u32,
            data in vec(any::<u8>(), 0..=MAX_AUDIO_FRAME),
            older in vec(vec(any::<u8>(), 0..200), 0..=MAX_COPIES),
        ) {
            let copies = older.iter().zip(1..).map(|(c, i)| (i * 2, c.as_slice())).collect();
            let audio = Audio { frame, capture_ms, data: &data, copies };
            round_trip(encode_audio(7, &audio), transport, &Body::Audio(audio));
        }

        #[test]
        fn video_survives(
            frame: u32, capture_ms: u32, keyframe: bool, transport: u32,
            shards in 1u16..=1024, size in 1u32..=500,
        ) {
            let len = u32::from(shards) * size;
            let info = FrameInfo { frame, capture_ms, keyframe, len, shards };
            let shard = vec![5; info.shard_len()];
            let last = info.blocks() - 1;
            let video = Video {
                info,
                block: low_u8(last),
                index: low_u8(info.block_data(last) + BLOCK_PARITY - 1),
                shard: &shard,
            };
            round_trip(encode_video(7, &video), transport, &Body::Video(video));
            let total: usize = (0..info.blocks()).map(|b| info.block_data(b)).sum();
            prop_assert_eq!(total, usize::from(shards));
        }

        #[test]
        fn feedback_survives(
            video_on: bool, keyframe_after: Option<u32>, first: u32, base in 0i64..LIMIT,
            hold in 0i64..1 << 30,
            repairs in vec((any::<u32>(), any::<u8>(), any::<u8>()), 0..=MAX_REPAIRS),
            offsets in vec(proptest::option::of(0i64..60_000), 0..=MAX_REPORT),
        ) {
            let least = offsets.iter().flatten().min().copied().unwrap_or(0);
            let arrivals = offsets.iter()
                .map(|o| o.map(|o| base + (o - least) * ARRIVAL_UNIT))
                .collect();
            let repairs = repairs.into_iter()
                .map(|(frame, block, missing)| Repair { frame, block, missing })
                .collect();
            let feedback = Feedback { video_on, keyframe_after, repairs, hold, first, arrivals };
            let datagram = encode_feedback(7, &feedback);
            round_trip(datagram, 1, &Body::Feedback(feedback));
        }

        #[test]
        fn garbage_is_refused_without_panic(
            mut bytes in vec(any::<u8>(), 0..1600), kind in 0u8..6,
        ) {
            let _ = decode(&bytes);
            if let Some(first) = bytes.first_mut() {
                *first = VERSION << 4 | kind;
            }
            let _ = decode(&bytes);
        }
    }

    #[test]
    fn a_report_never_exceeds_its_size() {
        for (max, repairs) in [(MIN_DATAGRAM, MAX_REPAIRS), (1100, 0), (MAX_DATAGRAM, 3)] {
            let repair = Repair {
                frame: 1,
                block: 1,
                missing: 1,
            };
            let feedback = Feedback {
                repairs: vec![repair; repairs],
                arrivals: vec![Some(1); report_capacity(max, repairs)],
                ..Feedback::default()
            };
            assert!(encode_feedback(1, &feedback).len() <= max);
        }
    }

    #[test]
    fn other_versions_are_named() {
        assert_eq!(decode(&[0x21; 20]), Err(PacketError::Version(2)));
        assert_eq!(decode(&[]), Err(PacketError::Malformed));
    }
}
