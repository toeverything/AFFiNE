//! The 64-byte frame record, the bounded frame ring of one window, and the frame probe that
//! fills them.

use std::time::Duration;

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

/// Makes frame records from the phase times and the work totals of one window.
///
/// A drawn frame waits for its present. The present adds its time and emits the frame
/// ([`crate::emit_frame`]). A frame that no present follows (a headless draw) goes into the ring,
/// where [`FrameProbe::drain_into`] reads it.
#[derive(Debug, Default)]
pub struct FrameProbe {
    ring: FrameRing,
    pending: Option<FrameRecord>,
    work: [u64; 4],
    next_seq: u32,
}

/// Whole microseconds, at most `u32::MAX`.
fn micros(duration: Duration) -> u32 {
    u32::try_from(duration.as_micros()).unwrap_or(u32::MAX)
}

impl FrameProbe {
    /// Records a drawn frame.
    ///
    /// - `input_to_frame`: the time from the first invalidation to the end of the draw.
    /// - `phases`: the build, prepaint, and paint times of the frame.
    /// - `work`: the running totals of created nodes, reused nodes, shaped lines, and demoted
    ///   layers. The record keeps the change since the last frame of this probe; the first frame
    ///   of a probe keeps the totals. A total that went down (a reset of the counters) counts
    ///   from zero.
    pub fn record_draw(
        &mut self,
        input_to_frame: Option<Duration>,
        phases: [Duration; 3],
        work: [u64; 4],
    ) {
        let last = std::mem::replace(&mut self.work, work);
        let delta: [u32; 4] = std::array::from_fn(|i| {
            let change = work[i].checked_sub(last[i]).unwrap_or(work[i]);
            u32::try_from(change).unwrap_or(u32::MAX)
        });
        let [build_us, prepaint_us, paint_us] = phases.map(micros);
        if let Some(stale) = self.pending.take() {
            self.ring.push(stale);
        }
        self.pending = Some(FrameRecord {
            mono_us: crate::mono_us(),
            frame_seq: self.next_seq,
            window_scope: crate::current_scope().0,
            input_to_frame_us: input_to_frame.map_or(0, micros),
            total_us: build_us
                .saturating_add(prepaint_us)
                .saturating_add(paint_us),
            build_us,
            prepaint_us,
            paint_us,
            nodes_created: delta[0],
            nodes_reused: delta[1],
            lines_shaped: delta[2],
            layers_demoted: u16::try_from(delta[3]).unwrap_or(u16::MAX),
            flags: if input_to_frame.is_some() {
                FRAME_INPUT
            } else {
                0
            },
            ..FrameRecord::default()
        });
        self.next_seq = self.next_seq.wrapping_add(1);
    }

    /// Adds the present time to the frame that waits for it and emits that frame.
    pub fn record_present(&mut self, present: Duration) {
        if let Some(mut frame) = self.pending.take() {
            frame.present_us = micros(present);
            frame.total_us = frame.total_us.saturating_add(frame.present_us);
            frame.flags |= FRAME_PRESENTED;
            crate::emit_frame(&frame);
        }
    }

    /// Moves the frames that no present followed, oldest first, to the end of `out`.
    pub fn drain_into(&mut self, out: &mut Vec<FrameRecord>) {
        if let Some(stale) = self.pending.take() {
            self.ring.push(stale);
        }
        self.ring.drain_into(out);
    }

    /// The frames that the full ring overwrote.
    pub fn dropped(&self) -> u64 {
        self.ring.dropped()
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

    #[test]
    fn frame_probe_records_deltas_and_keeps_unpresented_frames() {
        let ms = Duration::from_millis;
        let mut probe = FrameProbe::default();
        probe.record_draw(Some(ms(5)), [ms(1), ms(2), ms(3)], [10, 4, 7, 1]);
        probe.record_draw(None, [ms(1), ms(1), ms(1)], [12, 9, 7, 1]);
        probe.record_present(ms(4));
        probe.record_draw(None, [ms(2), ms(0), ms(0)], [3, 0, 0, 0]);
        let mut out = Vec::new();
        probe.drain_into(&mut out);
        let rows: Vec<_> = out
            .iter()
            .map(|f| {
                let work = [f.nodes_created, f.nodes_reused, f.lines_shaped];
                (f.frame_seq, f.input_to_frame_us, f.total_us, work, f.flags)
            })
            .collect();
        assert_eq!(
            rows,
            [
                (0, 5_000, 6_000, [10, 4, 7], FRAME_INPUT),
                (2, 0, 2_000, [3, 0, 0], 0),
            ]
        );
        assert_eq!(out[0].layers_demoted, 1);
        probe.drain_into(&mut out);
        assert_eq!(out.len(), 2);
    }
}
