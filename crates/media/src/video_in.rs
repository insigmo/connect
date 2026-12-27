//! Puts video frames together, decides when to show them and when a lost one
//! is given up.
//!
//! Frames depend on the ones before them. After a frame is given up, nothing is
//! handed out until the next keyframe, because a decoder would show garbage.

use std::collections::{BTreeMap, VecDeque};

use crate::{
    fec::Codec,
    packet::{FrameInfo, MAX_REPAIRS, Repair, Video},
    time::{MS, Micros, quantile, seconds},
};

const MAX_FRAMES: usize = 120;
const MAX_BYTES: usize = 8 * 1024 * 1024;
/// Completion delays remembered, in frames.
const DELAYS: usize = 90;
/// Share of frames that are complete when they are due.
const ON_TIME: f64 = 0.95;
/// A complete frame is never held back longer than this.
const MAX_HOLD: Micros = 500 * MS;
/// Up to this round trip a repair arrives in time.
pub(crate) const REPAIR_RTT: Micros = 120 * MS;
/// Requests for the same frame, and the time beyond a round trip after which one
/// is repeated.
const MAX_REQUESTS: u32 = 3;
const REQUEST_MARGIN: Micros = 25 * MS;
/// How long datagrams may overtake each other.
const REORDER: Micros = 15 * MS;

/// A gap between two shown frames counts as a freeze if it exceeds three
/// average frame intervals as well as the average plus this time.
///
/// `WebRTC` uses the same definition in its `freezeCount` statistic.
pub const FREEZE_MARGIN: std::time::Duration = std::time::Duration::from_millis(150);

/// A video frame ready to be decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFrame {
    /// The encoded frame.
    pub data: Vec<u8>,
    /// It can be decoded without earlier frames.
    pub keyframe: bool,
}

#[derive(Debug)]
struct Block {
    data: Vec<Option<Vec<u8>>>,
    parity: Vec<(usize, Vec<u8>)>,
}

impl Block {
    fn missing(&self) -> usize {
        let present = self.data.iter().flatten().count() + self.parity.len();
        self.data.len().saturating_sub(present)
    }

    fn is_complete(&self) -> bool {
        self.data.iter().all(Option::is_some)
    }
}

#[derive(Debug)]
struct Assembly {
    info: FrameInfo,
    first_at: Micros,
    last_at: Micros,
    blocks: Vec<Block>,
    bytes: usize,
    /// The finished frame and when it was finished.
    done: Option<(Vec<u8>, Micros)>,
}

impl Assembly {
    fn new(info: FrameInfo, now: Micros) -> Self {
        let blocks = (0..info.blocks())
            .map(|block| Block {
                data: vec![None; info.block_data(block)],
                parity: Vec::new(),
            })
            .collect();
        Self {
            info,
            first_at: now,
            last_at: now,
            blocks,
            bytes: 0,
            done: None,
        }
    }
}

/// Counters for the statistics.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VideoCounters {
    pub shown: u64,
    pub skipped: u64,
    pub restored: u64,
    pub freezes: u64,
    pub frozen: Micros,
}

#[derive(Debug, Default)]
pub(crate) struct VideoReceiver {
    codec: Codec,
    frames: BTreeMap<u32, Assembly>,
    bytes: usize,
    /// The next frame to hand out.
    next: u32,
    /// The decoder can go on with `next`. Otherwise it needs a keyframe.
    running: bool,
    newest: Option<u32>,
    /// Last repair request and their number, by frame.
    requests: BTreeMap<u32, (Micros, u32)>,
    delays: VecDeque<Micros>,
    /// Time from capture to display, including the unknown clock difference.
    offset: Option<Micros>,
    /// The same for audio.
    audio_offset: Option<Micros>,
    shown_at: Option<Micros>,
    interval: Micros,
    /// Video minus audio lateness of the last frame.
    pub skew: Option<Micros>,
    pub counters: VideoCounters,
}

impl VideoReceiver {
    pub fn insert(&mut self, now: Micros, video: &Video<'_>) {
        let info = video.info;
        self.newest = self.newest.max(Some(info.frame));
        if info.frame < self.next {
            return;
        }
        if !self.running && !info.keyframe {
            // Of no use unless a keyframe before it is on its way.
            let first = self.frames.first_key_value();
            if first.is_none_or(|(&first, _)| first > info.frame) {
                return;
            }
        }
        if self.frames.len() >= MAX_FRAMES || self.bytes >= MAX_BYTES {
            self.give_up();
            return;
        }
        let assembly = self
            .frames
            .entry(info.frame)
            .or_insert_with(|| Assembly::new(info, now));
        if assembly.info != info || assembly.done.is_some() {
            return;
        }
        let Some(block) = assembly.blocks.get_mut(usize::from(video.block)) else {
            return;
        };
        if block.is_complete() {
            return;
        }
        let index = usize::from(video.index);
        if let Some(place) = block.data.get_mut(index) {
            if place.is_some() {
                return;
            }
            *place = Some(video.shard.to_vec());
        } else {
            let index = index - block.data.len();
            if block.parity.iter().any(|(known, _)| *known == index) {
                return;
            }
            block.parity.push((index, video.shard.to_vec()));
        }
        assembly.last_at = now;
        assembly.bytes += video.shard.len();
        self.bytes += video.shard.len();
        if block.missing() > 0 {
            return;
        }
        if !block.is_complete() {
            if !self.codec.restore(&mut block.data, &block.parity) {
                return;
            }
            self.counters.restored += 1;
        }
        block.parity.clear();
        if assembly.blocks.iter().all(Block::is_complete) {
            self.finish(info.frame, now);
        }
    }

    fn finish(&mut self, frame: u32, now: Micros) {
        let Some(assembly) = self.frames.get_mut(&frame) else {
            return;
        };
        let info = assembly.info;
        let len = info.len as usize;
        let mut data = Vec::with_capacity(len + info.shard_len());
        for shard in 0..usize::from(info.shards) {
            let place = assembly
                .blocks
                .get(shard % info.blocks())
                .and_then(|block| block.data.get(shard / info.blocks()));
            if let Some(Some(shard)) = place {
                data.extend_from_slice(shard);
            }
        }
        data.truncate(len);
        assembly.blocks = Vec::new();
        self.bytes = self.bytes + len - assembly.bytes;
        assembly.bytes = len;
        assembly.done = Some((data, now));
        if self.delays.len() >= DELAYS {
            self.delays.pop_front();
        }
        self.delays.push_back(now - capture(info));
    }

    /// Delay after capture at which nearly every frame is complete.
    pub fn needed_offset(&self) -> Option<Micros> {
        let mut delays: Vec<Micros> = self.delays.iter().copied().collect();
        quantile(&mut delays, ON_TIME).map(|delay| delay + 2 * MS)
    }

    /// Delay of audio that was heard last, to stay in step with it.
    pub fn set_audio_offset(&mut self, offset: Option<Micros>) {
        self.audio_offset = offset;
    }

    fn adjust_offset(&mut self) {
        let Some(need) = self.needed_offset() else {
            return;
        };
        let audio = self.audio_offset.unwrap_or(need);
        // An audio delay far from that of the video is a stall, not a goal.
        let goal = if audio > need + MAX_HOLD {
            need
        } else {
            need.max(audio)
        };
        let offset = self.offset.unwrap_or(goal);
        let change = goal - offset;
        self.offset = Some(if (-MAX_HOLD..0).contains(&change) {
            // Catching up slowly is not visible.
            offset + change.max(-3 * MS)
        } else {
            goal
        });
    }

    fn release_time(&self, assembly: &Assembly) -> Option<Micros> {
        let (_, done_at) = assembly.done.as_ref()?;
        let due = capture(assembly.info) + self.offset.unwrap_or(0);
        Some(due.min(done_at + MAX_HOLD))
    }

    /// Hands out the next frame when it is due.
    pub fn poll(&mut self, now: Micros, rtt: Micros) -> Option<VideoFrame> {
        if self.offset.is_none() {
            self.adjust_offset();
        }
        self.drop_hopeless(now, rtt);
        let complete = |(&number, assembly): (&u32, &Assembly)| {
            let due = self.release_time(assembly)? <= now;
            (due && (assembly.info.keyframe || (self.running && number == self.next)))
                .then_some(number)
        };
        // Usually the next one. A later keyframe replaces everything before it,
        // but the frame in turn goes first if it is there.
        let number = self.frames.iter().find_map(complete)?;
        let assembly = self.frames.remove(&number)?;
        self.bytes -= assembly.bytes;
        let (data, _) = assembly.done?;
        self.counters.skipped += u64::from(if self.running { number - self.next } else { 0 });
        self.next = number.saturating_add(1);
        self.running = true;
        self.discard_before(self.next);
        self.adjust_offset();
        self.count_shown(now);
        self.skew = self
            .audio_offset
            .map(|audio| now - capture(assembly.info) - audio);
        Some(VideoFrame {
            data,
            keyframe: assembly.info.keyframe,
        })
    }

    fn count_shown(&mut self, now: Micros) {
        self.counters.shown += 1;
        if let Some(last) = self.shown_at {
            let gap = now - last;
            if self.is_freeze(gap) {
                self.counters.freezes += 1;
                self.counters.frozen += gap - self.interval;
            } else if self.interval == 0 {
                self.interval = gap;
            } else {
                self.interval += (gap - self.interval) / 16;
            }
        }
        self.shown_at = Some(now);
    }

    fn is_freeze(&self, gap: Micros) -> bool {
        let margin = crate::time::from_duration(FREEZE_MARGIN);
        self.interval > 0 && gap > (3 * self.interval).max(self.interval + margin)
    }

    /// Length of the freeze going on now.
    pub fn freeze_now(&self, now: Micros) -> Micros {
        self.shown_at
            .map(|last| now - last)
            .filter(|gap| self.is_freeze(*gap))
            .map_or(0, |gap| gap - self.interval)
    }

    /// The peer stopped or resumed its video, so the gap is intended.
    pub fn paused(&mut self) {
        self.shown_at = None;
    }

    fn discard_before(&mut self, number: u32) {
        while let Some(entry) = self.frames.first_entry() {
            if *entry.key() >= number {
                break;
            }
            self.bytes -= entry.remove().bytes;
        }
        self.requests = self.requests.split_off(&number);
    }

    fn give_up(&mut self) {
        self.frames.clear();
        self.bytes = 0;
        self.requests.clear();
        self.running = false;
        self.next = self.newest.map_or(0, |newest| newest.saturating_add(1));
    }

    /// When something newer than `frame` began to arrive.
    fn overtaken_at(&self, frame: u32) -> Option<Micros> {
        self.frames
            .range(frame.saturating_add(1)..)
            .map(|(_, assembly)| assembly.first_at)
            .min()
    }

    /// Gives up the frame in turn once it can no longer be completed.
    fn drop_hopeless(&mut self, now: Micros, rtt: Micros) {
        let patience = if rtt <= REPAIR_RTT {
            REORDER + i64::from(MAX_REQUESTS) * (rtt + REQUEST_MARGIN)
        } else {
            3 * REORDER
        };
        loop {
            let turn = if self.running {
                self.next
            } else if let Some((&first, _)) = self.frames.first_key_value() {
                first
            } else {
                return;
            };
            if self.frames.get(&turn).is_some_and(|a| a.done.is_some()) {
                return;
            }
            // Without a newer frame, a frame may also just end in silence.
            let overtaken = self.overtaken_at(turn).or_else(|| {
                self.frames
                    .get(&turn)
                    .map(|assembly| assembly.last_at + 100 * MS)
            });
            if overtaken.is_none_or(|at| now - at <= patience) {
                return;
            }
            // Everything up to the next keyframe depends on it.
            let keyframe = self
                .frames
                .range(turn.saturating_add(1)..)
                .find(|(_, assembly)| assembly.info.keyframe)
                .map(|(&number, _)| number);
            let resume = keyframe
                .unwrap_or_else(|| self.newest.map_or(turn, |newest| newest).saturating_add(1));
            self.counters.skipped += u64::from(resume.saturating_sub(turn));
            self.running = false;
            self.next = resume;
            self.discard_before(resume);
        }
    }

    /// The decoder has lost what earlier frames gave it.
    pub fn restart(&mut self) {
        self.running = false;
        self.frames.clear();
        self.bytes = 0;
        self.requests.clear();
        if let Some(newest) = self.newest {
            self.next = self.next.max(newest.saturating_add(1));
        }
    }

    /// Set while decoding is stuck and no keyframe is arriving: only a keyframe
    /// newer than the returned frame helps.
    pub fn keyframe_wanted(&self) -> Option<u32> {
        if self.running || !self.frames.is_empty() {
            return None;
        }
        self.newest
    }

    /// Shards worth asking for. Each call counts as a request that is sent.
    pub fn repairs(&mut self, now: Micros, rtt: Micros) -> Vec<Repair> {
        let mut repairs = Vec::new();
        if rtt > REPAIR_RTT {
            return repairs;
        }
        let Some((&last, _)) = self.frames.last_key_value() else {
            return repairs;
        };
        let start = if self.running {
            self.next
        } else {
            self.frames.first_key_value().map_or(last, |(&n, _)| n)
        };
        let end = last.min(start.saturating_add(8));
        for number in start..=end {
            let ready = match (self.overtaken_at(number), self.frames.get(&number)) {
                (_, Some(assembly)) if assembly.done.is_some() => false,
                (Some(at), _) => now - at >= REORDER,
                (None, Some(assembly)) => now - assembly.last_at >= 3 * REORDER,
                (None, None) => false,
            };
            let (asked, times) = self.requests.get(&number).copied().unwrap_or((0, 0));
            if !ready || times >= MAX_REQUESTS || (times > 0 && now - asked < rtt + REQUEST_MARGIN)
            {
                continue;
            }
            let before = repairs.len();
            match self.frames.get(&number) {
                None => repairs.push(Repair {
                    frame: number,
                    block: 0,
                    missing: 0,
                }),
                Some(assembly) => {
                    let gaps = assembly.blocks.iter().zip(0..).filter_map(|(block, i)| {
                        let missing = if block.is_complete() {
                            0
                        } else {
                            block.missing()
                        };
                        (missing > 0).then(|| Repair {
                            frame: number,
                            block: i,
                            missing: u8::try_from(missing).unwrap_or(u8::MAX),
                        })
                    });
                    repairs.extend(gaps);
                }
            }
            if repairs.len() > MAX_REPAIRS {
                repairs.truncate(before.max(MAX_REPAIRS));
            }
            self.requests.insert(number, (now, times + 1));
            if repairs.len() >= MAX_REPAIRS {
                break;
            }
        }
        repairs
    }

    /// When to look again.
    pub fn wake_at(&self, now: Micros) -> Option<Micros> {
        let (&number, first) = self.frames.first_key_value()?;
        let in_turn = !self.running || number == self.next;
        match self.release_time(first) {
            Some(at) if in_turn => Some(at),
            _ => Some(now + 5 * MS),
        }
    }

    pub fn frame_rate(&self) -> f64 {
        if self.interval == 0 {
            0.0
        } else {
            1.0 / seconds(self.interval)
        }
    }

    #[cfg(test)]
    fn memory(&self) -> (usize, usize) {
        (self.frames.len(), self.bytes)
    }
}

fn capture(info: FrameInfo) -> Micros {
    Micros::from(info.capture_ms) * MS
}

#[cfg(test)]
mod tests {
    use proptest::{collection::vec, prelude::*};

    use super::*;
    use crate::{
        encoder::Protection,
        loss::Outlook,
        packet::{Body, decode},
        video_out::VideoSender,
    };

    const PROTECTION: Protection = Protection {
        outlook: Outlook {
            loss: 0.05,
            burst: 1.0,
        },
        risk: 1e-4,
        shard: 100,
    };

    fn send(sender: &mut VideoSender, number: i64, keyframe: bool, frame: &[u8]) -> Vec<Vec<u8>> {
        let ms = u32::try_from(number * 33).expect("small");
        sender.push(number * 33 * MS, 1, ms, keyframe, frame, &PROTECTION);
        std::iter::from_fn(|| sender.pop()).collect()
    }

    fn insert(receiver: &mut VideoReceiver, now: Micros, datagram: &[u8]) {
        let Ok(Body::Video(video)) = decode(datagram).map(|packet| packet.body) else {
            panic!("not a video datagram");
        };
        receiver.insert(now, &video);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// Frames of any size survive losses within the protection, in any order.
        #[test]
        fn frames_survive_loss_and_reordering(
            len in 1usize..30_000, byte: u8, picks in vec(any::<prop::sample::Index>(), 3),
        ) {
            let frame: Vec<u8> = (0..len).map(|i| i.to_le_bytes()[0] ^ byte).collect();
            let mut sender = VideoSender::new();
            let mut datagrams = send(&mut sender, 0, true, &frame);
            // At least three parity shards protect each block at this setting.
            for pick in picks {
                let index = pick.index(datagrams.len());
                datagrams.swap_remove(index);
            }
            datagrams.reverse();
            let mut receiver = VideoReceiver::default();
            for datagram in &datagrams {
                insert(&mut receiver, 0, datagram);
            }
            let shown = receiver.poll(SECOND_LATER, 0);
            prop_assert_eq!(shown, Some(VideoFrame { data: frame, keyframe: true }));
            prop_assert_eq!(receiver.memory(), (0, 0));
        }

        /// Whatever a peer sends, memory stays limited.
        #[test]
        fn memory_is_bounded(
            packets in vec((any::<u32>(), 0u32..300, 1u16..=1024, any::<(u8, u8, bool)>()), 1..400),
        ) {
            let mut receiver = VideoReceiver::default();
            let shard = vec![0; 512];
            for (i, (frame, near, shards, (block, index, keyframe))) in (0..).zip(packets) {
                let frame = if index % 4 == 0 { frame } else { near };
                let info = FrameInfo {
                    frame, capture_ms: frame, keyframe, len: u32::from(shards) * 512, shards,
                };
                receiver.insert(i * MS, &Video { info, block, index, shard: &shard });
                let _ = receiver.poll(i * MS, 0);
                prop_assert!(receiver.repairs(i * MS, 0).len() <= MAX_REPAIRS);
                let (frames, bytes) = receiver.memory();
                prop_assert!(frames <= MAX_FRAMES && bytes <= MAX_BYTES + 512);
                prop_assert!(receiver.requests.len() <= MAX_FRAMES);
            }
        }
    }

    const SECOND_LATER: Micros = crate::time::SECOND;

    #[test]
    fn a_lost_frame_is_repaired_with_new_shards() {
        let mut sender = VideoSender::new();
        let mut receiver = VideoReceiver::default();
        let frame = vec![7; 2000];
        for datagram in send(&mut sender, 0, true, &frame) {
            insert(&mut receiver, 0, &datagram);
        }
        assert!(receiver.poll(5 * MS, 0).is_some());
        // Half of the second frame is lost, and all of the third.
        let second = send(&mut sender, 1, false, &frame);
        for datagram in &second[..second.len() / 2] {
            insert(&mut receiver, 33 * MS, datagram);
        }
        send(&mut sender, 2, false, &frame);
        for datagram in send(&mut sender, 3, false, &frame) {
            insert(&mut receiver, 99 * MS, &datagram);
        }
        assert!(receiver.repairs(100 * MS, 0).is_empty(), "too early");
        let repairs = receiver.repairs(120 * MS, 0);
        assert_eq!(repairs.len(), 2);
        assert!(receiver.repairs(121 * MS, 0).is_empty(), "already asked");
        for repair in repairs {
            sender.repair(1, repair, 0.0);
        }
        while let Some(datagram) = sender.pop() {
            insert(&mut receiver, 125 * MS, &datagram);
        }
        let shown = (0..3)
            .filter(|_| receiver.poll(700 * MS, 0).is_some())
            .count();
        assert_eq!(shown, 3);
    }

    #[test]
    fn after_a_lost_frame_only_a_keyframe_is_shown() {
        let long = 300 * MS;
        let mut sender = VideoSender::new();
        let mut receiver = VideoReceiver::default();
        for datagram in send(&mut sender, 0, true, &[1; 500]) {
            insert(&mut receiver, 0, &datagram);
        }
        assert!(receiver.poll(5 * MS, long).is_some());
        send(&mut sender, 1, false, &[2; 500]);
        for datagram in send(&mut sender, 2, false, &[3; 500]) {
            insert(&mut receiver, 66 * MS, &datagram);
        }
        assert_eq!(receiver.keyframe_wanted(), None);
        assert!(receiver.repairs(100 * MS, long).is_empty(), "path is long");
        assert!(receiver.poll(200 * MS, long).is_none());
        assert_eq!(receiver.keyframe_wanted(), Some(2));
        for datagram in send(&mut sender, 3, false, &[4; 500]) {
            insert(&mut receiver, 210 * MS, &datagram);
        }
        assert_eq!(receiver.keyframe_wanted(), Some(3));
        for datagram in send(&mut sender, 4, true, &[5; 500]) {
            insert(&mut receiver, 220 * MS, &datagram);
        }
        assert_eq!(receiver.keyframe_wanted(), None);
        let shown = receiver.poll(900 * MS, long).expect("keyframe");
        assert!(shown.keyframe && shown.data == [5; 500]);
    }

    #[test]
    fn a_decoder_that_failed_gets_a_new_keyframe() {
        let long = 300 * MS;
        let mut sender = VideoSender::new();
        let mut receiver = VideoReceiver::default();
        let mut arrive = |receiver: &mut VideoReceiver, number: i64, keyframe| {
            for datagram in send(&mut sender, number, keyframe, &[7; 500]) {
                insert(receiver, number * 33 * MS, &datagram);
            }
        };
        receiver.restart();
        assert_eq!(receiver.keyframe_wanted(), None, "nothing was sent yet");
        arrive(&mut receiver, 0, true);
        assert!(receiver.poll(5 * MS, long).is_some());
        arrive(&mut receiver, 1, false);
        receiver.restart();
        assert_eq!(receiver.keyframe_wanted(), Some(1));
        arrive(&mut receiver, 2, false);
        assert!(receiver.poll(200 * MS, long).is_none());
        assert_eq!(receiver.keyframe_wanted(), Some(2));
        arrive(&mut receiver, 3, true);
        assert!(receiver.poll(900 * MS, long).expect("keyframe").keyframe);
        assert_eq!(receiver.memory().0, 0);
    }
}
