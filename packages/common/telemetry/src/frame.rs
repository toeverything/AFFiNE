//! The 64-byte frame record and the bounded frame ring of one window.

/// The frame showed on screen (`present` ran).
pub const FRAME_PRESENTED: u16 = 1 << 0;
/// The frame handled input.
pub const FRAME_INPUT: u16 = 1 << 1;
/// The first or the last frame of an interaction burst. It closes the fold window.
pub const FRAME_INTERACTION_EDGE: u16 = 1 << 2;

/// The timing of one drawn frame: one cache line.
#[repr(C, align(64))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FrameRecord {
    /// Monotonic microseconds when the frame finished.
    pub mono_us: u64,
    /// The virtual clock of the scheduler (animations and test scripts).
    pub virtual_us: u64,
    pub frame_seq: u32,
    /// The scope of the window.
    pub window_scope: u32,
    /// From the first invalidation to the end of the frame. `0` when nothing invalidated.
    pub input_to_frame_us: u32,
    pub total_us: u32,
    pub build_us: u32,
    pub prepaint_us: u32,
    pub paint_us: u32,
    pub present_us: u32,
    pub nodes_created: u32,
    pub nodes_reused: u32,
    pub lines_shaped: u32,
    pub layers_demoted: u16,
    pub flags: u16,
}

pub const FRAME_RECORD_BYTES: usize = 64;
const _: () = assert!(size_of::<FrameRecord>() == FRAME_RECORD_BYTES);

impl FrameRecord {
    /// The little-endian byte form, in field order.
    pub fn to_bytes(&self) -> [u8; FRAME_RECORD_BYTES] {
        let mut out = [0u8; FRAME_RECORD_BYTES];
        let mut at = 0;
        let mut put = |bytes: &[u8]| {
            out[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
        };
        put(&self.mono_us.to_le_bytes());
        put(&self.virtual_us.to_le_bytes());
        for value in self.u32_fields() {
            put(&value.to_le_bytes());
        }
        put(&self.layers_demoted.to_le_bytes());
        put(&self.flags.to_le_bytes());
        out
    }

    pub fn from_bytes(bytes: &[u8; FRAME_RECORD_BYTES]) -> Self {
        let u64_at = |at: usize| {
            let mut buf = [0u8; 8];
            buf.copy_from_slice(&bytes[at..at + 8]);
            u64::from_le_bytes(buf)
        };
        let u32_at = |index: usize| {
            let at = 16 + index * 4;
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        Self {
            mono_us: u64_at(0),
            virtual_us: u64_at(8),
            frame_seq: u32_at(0),
            window_scope: u32_at(1),
            input_to_frame_us: u32_at(2),
            total_us: u32_at(3),
            build_us: u32_at(4),
            prepaint_us: u32_at(5),
            paint_us: u32_at(6),
            present_us: u32_at(7),
            nodes_created: u32_at(8),
            nodes_reused: u32_at(9),
            lines_shaped: u32_at(10),
            layers_demoted: u16::from_le_bytes([bytes[60], bytes[61]]),
            flags: u16::from_le_bytes([bytes[62], bytes[63]]),
        }
    }

    fn u32_fields(&self) -> [u32; 11] {
        [
            self.frame_seq,
            self.window_scope,
            self.input_to_frame_us,
            self.total_us,
            self.build_us,
            self.prepaint_us,
            self.paint_us,
            self.present_us,
            self.nodes_created,
            self.nodes_reused,
            self.lines_shaped,
        ]
    }
}

/// The number of frames that one ring holds (64 KiB).
pub const FRAME_RING_CAPACITY: usize = 1024;

/// A fixed ring of the last frames of one window. A full ring overwrites its oldest frame and
/// counts it in [`FrameRing::dropped`].
#[derive(Debug)]
pub struct FrameRing {
    slots: Box<[FrameRecord]>,
    head: usize,
    len: usize,
    dropped: u64,
}

impl Default for FrameRing {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameRing {
    pub fn new() -> Self {
        Self {
            slots: vec![FrameRecord::default(); FRAME_RING_CAPACITY].into_boxed_slice(),
            head: 0,
            len: 0,
            dropped: 0,
        }
    }

    pub fn push(&mut self, record: FrameRecord) {
        let at = (self.head + self.len) % FRAME_RING_CAPACITY;
        if let Some(slot) = self.slots.get_mut(at) {
            *slot = record;
        }
        if self.len == FRAME_RING_CAPACITY {
            self.head = (self.head + 1) % FRAME_RING_CAPACITY;
            self.dropped += 1;
        } else {
            self.len += 1;
        }
    }

    /// The newest frame, for example to add its present time.
    pub fn last_mut(&mut self) -> Option<&mut FrameRecord> {
        if self.len == 0 {
            return None;
        }
        let at = (self.head + self.len - 1) % FRAME_RING_CAPACITY;
        self.slots.get_mut(at)
    }

    /// Moves the frames, oldest first, to the end of `out`.
    pub fn drain_into(&mut self, out: &mut Vec<FrameRecord>) {
        out.reserve(self.len);
        for offset in 0..self.len {
            if let Some(record) = self.slots.get((self.head + offset) % FRAME_RING_CAPACITY) {
                out.push(*record);
            }
        }
        self.head = 0;
        self.len = 0;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(seq: u32) -> FrameRecord {
        FrameRecord {
            mono_us: 1 << 40,
            virtual_us: 7,
            frame_seq: seq,
            window_scope: 3,
            input_to_frame_us: 4,
            total_us: 5,
            build_us: 6,
            prepaint_us: 7,
            paint_us: 8,
            present_us: 9,
            nodes_created: 10,
            nodes_reused: 11,
            lines_shaped: u32::MAX,
            layers_demoted: 13,
            flags: FRAME_PRESENTED | FRAME_INPUT,
        }
    }

    #[test]
    fn frame_record_is_one_cache_line_and_round_trips_bytes() {
        assert_eq!(align_of::<FrameRecord>(), 64);
        let record = sample(1);
        assert_eq!(FrameRecord::from_bytes(&record.to_bytes()), record);
    }

    #[test]
    fn frame_ring_overwrites_oldest_and_drains_in_order() {
        let mut ring = FrameRing::new();
        assert!(ring.last_mut().is_none());
        for seq in 0..(FRAME_RING_CAPACITY as u32 + 5) {
            ring.push(sample(seq));
        }
        assert_eq!((ring.len(), ring.dropped()), (FRAME_RING_CAPACITY, 5));
        ring.last_mut().unwrap().present_us = 99;
        let mut out = Vec::new();
        ring.drain_into(&mut out);
        assert_eq!(out.len(), FRAME_RING_CAPACITY);
        assert_eq!(out[0].frame_seq, 5);
        assert_eq!(out.last().unwrap().present_us, 99);
        assert!(ring.is_empty());
        ring.push(sample(1));
        ring.drain_into(&mut out);
        assert_eq!(out.len(), FRAME_RING_CAPACITY + 1);
    }
}
