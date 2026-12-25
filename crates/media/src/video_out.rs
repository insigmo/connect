//! Splits video frames into protected datagrams and answers repair requests.

use std::collections::VecDeque;

use crate::{
    encoder::{PACKET_OVERHEAD, Protection},
    fec::Codec,
    packet::{BLOCK_DATA, BLOCK_PARITY, FrameInfo, Repair, Video, encode_video},
    time::{MS, Micros},
};

/// Spare parity shards kept per block for repairs.
const SPARE: usize = 16;
/// Later than that a repair is of no use on a short path.
const HISTORY: Micros = 600 * MS;
const MAX_HISTORY_BYTES: usize = 4 * 1024 * 1024;
/// Repairs waiting to be sent. The peer decides how many it asks for.
const MAX_REPAIR_QUEUE: usize = 256;

/// A sent frame that can still be repaired.
#[derive(Debug)]
struct SentFrame {
    at: Micros,
    info: FrameInfo,
    /// The frame, padded to whole shards.
    data: Vec<u8>,
    blocks: Vec<SentBlock>,
}

#[derive(Debug)]
struct SentBlock {
    /// Unsent parity with its index in the block.
    spare: Vec<(usize, Vec<u8>)>,
    /// Shards sent for repairs so far.
    repaired: usize,
}

impl SentFrame {
    fn size(&self) -> usize {
        let spare = self.blocks.iter().flat_map(|block| &block.spare);
        self.data.len() + spare.map(|(_, shard)| shard.len()).sum::<usize>()
    }

    /// The next shard for a repair: unsent parity first, then the data again.
    fn repair(&mut self, call: u16, block: usize) -> Option<Vec<u8>> {
        let len = self.info.shard_len();
        let data = self.info.block_data(block);
        let step = self.info.blocks();
        let sent = self.blocks.get_mut(block)?;
        let turn = sent.repaired;
        // The peer may ask again and again.
        if turn >= sent.spare.len() + 3 * data {
            return None;
        }
        sent.repaired += 1;
        let (index, shard) = match turn.checked_sub(sent.spare.len()) {
            None => sent
                .spare
                .get(turn)
                .map(|(i, shard)| (*i, shard.as_slice()))?,
            Some(turn) => {
                let index = turn % data;
                let start = (block + index * step) * len;
                (index, self.data.get(start..start + len)?)
            }
        };
        Some(encode_video(
            call,
            &Video {
                info: self.info,
                block: u8::try_from(block).ok()?,
                index: u8::try_from(index).ok()?,
                shard,
            },
        ))
    }
}

#[derive(Debug, Default)]
pub(crate) struct VideoSender {
    next_frame: u32,
    codec: Codec,
    queue: VecDeque<Vec<u8>>,
    queued_bytes: usize,
    repairs: VecDeque<Vec<u8>>,
    history: VecDeque<SentFrame>,
    history_bytes: usize,
    /// Newest keyframe and when it was queued.
    keyframe: Option<(u32, Micros)>,
    /// The peer cannot decode anything before the next keyframe.
    broken: bool,
}

impl VideoSender {
    pub fn new() -> Self {
        Self {
            broken: true,
            ..Self::default()
        }
    }

    pub fn needs_keyframe(&self) -> bool {
        self.broken
    }

    pub fn last_keyframe(&self) -> Option<(u32, Micros)> {
        self.keyframe
    }

    /// Bytes waiting, with the overhead of the layers below.
    pub fn backlog(&self) -> usize {
        self.queued_bytes
    }

    /// Queues one frame. Its length has been checked.
    pub fn push(
        &mut self,
        now: Micros,
        call: u16,
        capture_ms: u32,
        keyframe: bool,
        frame: &[u8],
        protection: &Protection,
    ) {
        let shards = frame.len().div_ceil(protection.shard.max(2)).max(1);
        let (Ok(len), Ok(shards)) = (u32::try_from(frame.len()), u16::try_from(shards)) else {
            return;
        };
        let info = FrameInfo {
            frame: self.next_frame,
            capture_ms,
            keyframe,
            len,
            shards,
        };
        self.next_frame = self.next_frame.saturating_add(1);
        if keyframe {
            self.keyframe = Some((info.frame, now));
            self.broken = false;
        }

        let shard_len = info.shard_len();
        let mut data = frame.to_vec();
        data.resize(shard_len * usize::from(shards), 0);
        let blocks = info.blocks();
        let pieces: Vec<&[u8]> = data.chunks_exact(shard_len).collect();
        for (i, shard) in pieces.iter().enumerate() {
            self.enqueue(call, info, i % blocks, i / blocks, shard);
        }
        let mut sent_blocks = Vec::with_capacity(blocks);
        let mut parities = Vec::with_capacity(blocks);
        for block in 0..blocks {
            let members: Vec<&[u8]> = pieces.iter().skip(block).step_by(blocks).copied().collect();
            let count = protection.outlook.parity(members.len(), protection.risk);
            let kept = (count + SPARE).min(BLOCK_PARITY);
            let mut parity = self.codec.parity(&members, kept);
            let spare = parity.split_off(count.min(parity.len()));
            sent_blocks.push(SentBlock {
                spare: (count..)
                    .map(|index| index + members.len())
                    .zip(spare)
                    .collect(),
                repaired: 0,
            });
            parities.push((members.len(), parity));
        }
        // Parity of the blocks alternates too, against bursts.
        for turn in 0..BLOCK_PARITY {
            for (block, (members, parity)) in parities.iter().enumerate() {
                if let Some(shard) = parity.get(turn) {
                    self.enqueue(call, info, block, members + turn, shard);
                }
            }
        }

        let sent = SentFrame {
            at: now,
            info,
            data,
            blocks: sent_blocks,
        };
        self.history_bytes += sent.size();
        self.history.push_back(sent);
        while self
            .history
            .front()
            .is_some_and(|old| now - old.at > HISTORY || self.history_bytes > MAX_HISTORY_BYTES)
        {
            if let Some(old) = self.history.pop_front() {
                self.history_bytes -= old.size();
            }
        }
    }

    fn enqueue(&mut self, call: u16, info: FrameInfo, block: usize, index: usize, shard: &[u8]) {
        let (Ok(block), Ok(index)) = (u8::try_from(block), u8::try_from(index)) else {
            return;
        };
        let datagram = encode_video(
            call,
            &Video {
                info,
                block,
                index,
                shard,
            },
        );
        self.queued_bytes += datagram.len() + PACKET_OVERHEAD;
        self.queue.push_back(datagram);
    }

    /// Drops everything not sent yet. The next frame must be a keyframe.
    pub fn flush(&mut self) {
        self.queue.clear();
        self.repairs.clear();
        self.queued_bytes = 0;
        self.history.clear();
        self.history_bytes = 0;
        self.broken = true;
    }

    /// Answers a repair request.
    pub fn repair(&mut self, call: u16, request: Repair, loss: f64) {
        let Some(frame) = self
            .history
            .iter_mut()
            .rev()
            .find(|frame| frame.info.frame == request.frame)
        else {
            return;
        };
        let blocks = if request.missing == 0 {
            0..frame.info.blocks()
        } else {
            let block = usize::from(request.block);
            block..block + 1
        };
        for block in blocks {
            let missing = match usize::from(request.missing) {
                0 => frame.info.block_data(block),
                missing => missing.min(BLOCK_DATA),
            };
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss,
                reason = "at most 64 shards and a loss of at most one half"
            )]
            let extra = (missing as f64 * loss * 2.0).ceil() as usize + 1;
            for _ in 0..missing + extra {
                if self.repairs.len() >= MAX_REPAIR_QUEUE {
                    return;
                }
                let Some(datagram) = frame.repair(call, block) else {
                    break;
                };
                self.repairs.push_back(datagram);
            }
        }
    }

    pub fn has_queued(&self) -> bool {
        !self.queue.is_empty() || !self.repairs.is_empty()
    }

    /// The next datagram: repairs first, as a frame is waiting for them.
    pub fn pop(&mut self) -> Option<Vec<u8>> {
        if let Some(repair) = self.repairs.pop_front() {
            return Some(repair);
        }
        let datagram = self.queue.pop_front()?;
        self.queued_bytes -= datagram.len() + PACKET_OVERHEAD;
        Some(datagram)
    }
}
