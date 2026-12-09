//! Host clock injection, the default random source, and UUIDv7 event IDs.
//!
//! The crate never reads a system clock. The host injects one through [`TelemetryClock`].

use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

/// The time and random source that the host injects.
pub trait TelemetryClock: Send + Sync + 'static {
    /// Monotonic microseconds since an origin that the host selects.
    fn mono_us(&self) -> u64;

    /// Wall-clock microseconds since the UNIX epoch.
    fn wall_us(&self) -> u64;

    /// 64 random bits for the random part of event IDs.
    ///
    /// The default is a process-wide SplitMix64 stream. Its seed comes from `RandomState` and from
    /// the two clocks of the host. A host with a better entropy source can override it.
    fn rand_u64(&self) -> u64 {
        default_rand_u64(self)
    }
}

const GOLDEN_GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;
static RNG_STATE: AtomicU64 = AtomicU64::new(0);

/// The SplitMix64 output function.
pub const fn splitmix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The default random source of [`TelemetryClock::rand_u64`].
pub fn default_rand_u64<C: TelemetryClock + ?Sized>(clock: &C) -> u64 {
    if RNG_STATE.load(Ordering::Relaxed) == 0 {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(clock.wall_us());
        hasher.write_u64(clock.mono_us());
        let seed = hasher.finish() | 1;
        let _ = RNG_STATE.compare_exchange(0, seed, Ordering::Relaxed, Ordering::Relaxed);
    }
    splitmix64(
        RNG_STATE
            .fetch_add(GOLDEN_GAMMA, Ordering::Relaxed)
            .wrapping_add(GOLDEN_GAMMA),
    )
}

/// A clock that only moves when the caller sets it. Use it for tests and for script replays.
///
/// Its random source is a deterministic SplitMix64 stream.
#[derive(Debug, Default)]
pub struct ManualClock {
    mono_us: AtomicU64,
    wall_us: AtomicU64,
    rand_state: AtomicU64,
}

impl ManualClock {
    pub const fn new(mono_us: u64, wall_us: u64) -> Self {
        Self {
            mono_us: AtomicU64::new(mono_us),
            wall_us: AtomicU64::new(wall_us),
            rand_state: AtomicU64::new(0),
        }
    }

    pub fn set(&self, mono_us: u64, wall_us: u64) {
        self.mono_us.store(mono_us, Ordering::Relaxed);
        self.wall_us.store(wall_us, Ordering::Relaxed);
    }

    /// Moves the two clocks forward by the same number of microseconds.
    pub fn advance_us(&self, delta_us: u64) {
        self.mono_us.fetch_add(delta_us, Ordering::Relaxed);
        self.wall_us.fetch_add(delta_us, Ordering::Relaxed);
    }
}

impl TelemetryClock for ManualClock {
    fn mono_us(&self) -> u64 {
        self.mono_us.load(Ordering::Relaxed)
    }

    fn wall_us(&self) -> u64 {
        self.wall_us.load(Ordering::Relaxed)
    }

    fn rand_u64(&self) -> u64 {
        splitmix64(
            self.rand_state
                .fetch_add(GOLDEN_GAMMA, Ordering::Relaxed)
                .wrapping_add(GOLDEN_GAMMA),
        )
    }
}

/// An RFC 9562 UUIDv7 event ID.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EventId(pub [u8; 16]);

impl EventId {
    /// The 48-bit UNIX millisecond timestamp.
    pub fn unix_ms(&self) -> u64 {
        self.0[..6]
            .iter()
            .fold(0, |acc, byte| (acc << 8) | u64::from(*byte))
    }

    /// The 12-bit sequence in `rand_a`.
    pub fn sequence(&self) -> u16 {
        (u16::from(self.0[6] & 0x0F) << 8) | u16::from(self.0[7])
    }

    pub fn version(&self) -> u8 {
        self.0[6] >> 4
    }

    pub fn variant(&self) -> u8 {
        self.0[8] >> 6
    }
}

impl fmt::Display for EventId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, byte) in self.0.iter().enumerate() {
            if matches!(index, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

const SEQ_BITS: u32 = 12;
const MS_MASK: u64 = (1 << 48) - 1;

/// A monotonic UUIDv7 generator (RFC 9562 section 6.2, method 3).
///
/// The generator keeps `(unix_ms << 12) | sequence` in one atomic. Each ID takes the larger of the
/// current millisecond with sequence `0` and the last value plus one. When more than 4096 IDs come
/// in one millisecond, the sequence carries into the millisecond field. IDs never repeat and never
/// go backward, also when the wall clock goes backward.
#[derive(Debug, Default)]
pub struct UuidV7Generator {
    last: AtomicU64,
}

impl UuidV7Generator {
    pub const fn new() -> Self {
        Self {
            last: AtomicU64::new(0),
        }
    }

    pub fn next(&self, wall_ms: u64, random: u64) -> EventId {
        let floor = (wall_ms & MS_MASK) << SEQ_BITS;
        let step = |prev: u64| floor.max(prev.wrapping_add(1));
        let prev = match self
            .last
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |prev| {
                Some(step(prev))
            }) {
            Ok(prev) | Err(prev) => prev,
        };
        let packed = step(prev);
        let ms = (packed >> SEQ_BITS) & MS_MASK;
        let seq = packed & ((1 << SEQ_BITS) - 1);
        let mut bytes = [0u8; 16];
        bytes[..6].copy_from_slice(&ms.to_be_bytes()[2..]);
        bytes[6] = 0x70 | ((seq >> 8) as u8 & 0x0F);
        bytes[7] = seq as u8;
        bytes[8] = 0x80 | ((random >> 56) as u8 & 0x3F);
        bytes[9..].copy_from_slice(&random.to_be_bytes()[1..]);
        EventId(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn uuid_v7_layout_carries_sequence_overflow_and_stays_monotonic() {
        let generator = UuidV7Generator::new();
        let clock = ManualClock::new(0, 1_700_000_000_000_000);
        let mut previous = EventId::default();
        let mut seen = HashSet::new();
        for index in 0..10_000u32 {
            let id = generator.next(1_700_000_000_000, clock.rand_u64());
            assert_eq!((id.version(), id.variant()), (7, 0b10), "index {index}");
            assert!(id > previous, "index {index}");
            assert!(seen.insert(id));
            previous = id;
        }
        // 10_000 IDs in one millisecond carry twice past 4095.
        assert_eq!(previous.unix_ms(), 1_700_000_000_002);
        assert_eq!(previous.sequence(), (10_000 - 2 * 4096 - 1) as u16);

        // A wall clock that goes backward does not move IDs backward.
        let back = generator.next(1_600_000_000_000, 0);
        assert!(back > previous);
        // A later millisecond restarts the sequence.
        let later = generator.next(1_700_000_000_500, 0);
        assert_eq!((later.unix_ms(), later.sequence()), (1_700_000_000_500, 0));
    }

    #[test]
    fn uuid_v7_is_unique_across_threads() {
        let generator = std::sync::Arc::new(UuidV7Generator::new());
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let generator = generator.clone();
                std::thread::spawn(move || {
                    (0..5_000)
                        .map(|_| generator.next(42, 0))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut seen = HashSet::new();
        for handle in handles {
            for id in handle.join().unwrap() {
                assert!(seen.insert(id));
            }
        }
        assert_eq!(seen.len(), 20_000);
    }

    #[test]
    fn event_id_display_and_default_random_source() {
        let id = EventId([
            0x01, 0x8f, 0x00, 0x00, 0x00, 0x01, 0x70, 0x02, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0xff,
        ]);
        assert_eq!(id.to_string(), "018f0000-0001-7002-8000-0000000000ff");

        let clock = ManualClock::new(5, 6);
        let a = default_rand_u64(&clock);
        let b = default_rand_u64(&clock);
        assert_ne!(a, b);
        let manual = ManualClock::new(0, 0);
        let replay = ManualClock::new(0, 0);
        assert_eq!(manual.rand_u64(), replay.rand_u64());
    }
}
