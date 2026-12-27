//! Bounded storage for decoded images and the state of their requests.

use std::{collections::HashMap, sync::Arc};

use ui::{App, RenderImage, SharedString, Window};

/// Maximum encoded image size, in bytes.
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

const MAX_ENTRIES: usize = 128;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const RETRY_MS: [f64; 3] = [15_000.0, 60_000.0, 300_000.0];

type Key = (SharedString, SharedString);

/// What the caller must do for a cache lookup.
#[derive(Debug)]
pub enum FetchDirective {
    /// Start the request and give its generation to the completion call.
    Start(u64),
    /// A request for this key is in progress.
    InFlight,
    /// The decoded image is available.
    Hit(Arc<RenderImage>),
    /// Try again at this time, in milliseconds on the caller's clock.
    BackoffUntil(f64),
}

/// A failed request or an invalid image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchFailure {
    /// The request can succeed on retry.
    Transient,
    /// The source returned HTTP 404.
    NotFound,
    /// The source returned HTTP 410.
    Gone,
    /// The image could not be decoded or exceeded a size limit.
    Invalid,
}

enum State {
    InFlight {
        generation: u64,
    },
    Ready {
        image: Arc<RenderImage>,
        bytes: usize,
    },
    Failed {
        next_retry_ms: f64,
        permanent: bool,
    },
}

struct Entry {
    state: State,
    attempts: u32,
    last_used: u64,
}

/// A request state machine. The caller supplies time, I/O and task execution.
#[derive(Default)]
pub struct DecodedImageCache {
    entries: HashMap<Key, Entry>,
    generation: u64,
    bytes: usize,
    pending_dropped: Vec<Arc<RenderImage>>,
}

impl DecodedImageCache {
    /// Make an empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Look up or start a request. Use a monotonic clock for `now_ms`.
    pub fn begin_fetch(
        &mut self,
        scope_id: SharedString,
        asset_key: SharedString,
        now_ms: f64,
    ) -> FetchDirective {
        let key = (scope_id, asset_key);
        let generation = self.advance();
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_used = generation;
            match &entry.state {
                State::Ready { image, .. } => return FetchDirective::Hit(image.clone()),
                State::InFlight { .. } => return FetchDirective::InFlight,
                State::Failed { next_retry_ms, .. } if now_ms < *next_retry_ms => {
                    return FetchDirective::BackoffUntil(*next_retry_ms);
                }
                State::Failed { permanent, .. } => {
                    if *permanent {
                        entry.attempts = 0;
                    }
                    entry.state = State::InFlight { generation };
                }
            }
        } else {
            if self.entries.len() == MAX_ENTRIES && !self.evict_oldest(false) {
                return FetchDirective::BackoffUntil(now_ms + RETRY_MS[0]);
            }
            self.entries.insert(
                key,
                Entry {
                    state: State::InFlight { generation },
                    attempts: 0,
                    last_used: generation,
                },
            );
        }
        FetchDirective::Start(generation)
    }

    /// Complete a request with the decoded image and its encoded length, or with a failure.
    /// Return any image that was rejected. The caller can release its atlas tiles.
    #[must_use]
    pub fn complete_fetch(
        &mut self,
        scope_id: SharedString,
        asset_key: SharedString,
        generation: u64,
        now_ms: f64,
        result: Result<(Arc<RenderImage>, usize), FetchFailure>,
    ) -> Option<Arc<RenderImage>> {
        let key = (scope_id, asset_key);
        let current = self.entries.get(&key).is_some_and(
            |entry| matches!(entry.state, State::InFlight { generation: active } if active == generation),
        );
        if !current {
            return result.ok().map(|(image, _)| image);
        }

        let recency = self.advance();
        let (state, rejected) = match result {
            Ok((image, raw_len)) => {
                let bytes = decoded_bytes(&image).max(raw_len);
                if raw_len > MAX_IMAGE_BYTES || bytes > MAX_BYTES || image.frame_count() == 0 {
                    (failure_state(0, now_ms, FetchFailure::Invalid), Some(image))
                } else {
                    while self.bytes + bytes > MAX_BYTES && self.evict_oldest(true) {}
                    self.bytes += bytes;
                    (State::Ready { image, bytes }, None)
                }
            }
            Err(failure) => {
                let attempts = self.entries.get(&key).map_or(0, |entry| entry.attempts);
                (failure_state(attempts, now_ms, failure), None)
            }
        };
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.attempts = entry.attempts.saturating_add(1);
            entry.last_used = recency;
            entry.state = state;
        }
        rejected
    }

    /// Forget one scope, including its requests in progress.
    pub fn clear_scope(&mut self, scope_id: &SharedString) {
        self.advance();
        self.entries.retain(|(scope, _), entry| {
            if scope != scope_id {
                return true;
            }
            if let State::Ready { image, bytes } = &entry.state {
                self.bytes -= bytes;
                self.pending_dropped.push(image.clone());
            }
            false
        });
    }

    /// Forget all scopes and requests in progress.
    pub fn clear(&mut self) {
        self.advance();
        for (_, entry) in self.entries.drain() {
            if let State::Ready { image, .. } = entry.state {
                self.pending_dropped.push(image);
            }
        }
        self.bytes = 0;
    }

    /// Take images whose atlas tiles can be released.
    pub fn take_dropped(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.pending_dropped)
    }

    /// Release atlas tiles of images that this cache removed.
    pub fn drain_dropped(&mut self, mut window: Option<&mut Window>, cx: &mut App) {
        for image in self.take_dropped() {
            cx.drop_image(image, window.as_deref_mut());
        }
    }

    fn advance(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    fn evict_oldest(&mut self, ready_only: bool) -> bool {
        let oldest = self
            .entries
            .iter()
            .filter(|(_, entry)| match entry.state {
                State::Ready { .. } => true,
                State::Failed { .. } => !ready_only,
                State::InFlight { .. } => false,
            })
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(key, _)| key.clone());
        let Some(entry) = oldest.and_then(|key| self.entries.remove(&key)) else {
            return false;
        };
        if let State::Ready { image, bytes } = entry.state {
            self.bytes -= bytes;
            self.pending_dropped.push(image);
        }
        true
    }
}

fn failure_state(attempts: u32, now_ms: f64, failure: FetchFailure) -> State {
    let permanent = failure != FetchFailure::Transient;
    let delay = if permanent {
        RETRY_MS[2]
    } else {
        RETRY_MS[attempts.min(2) as usize]
    };
    State::Failed {
        next_retry_ms: now_ms + delay,
        permanent,
    }
}

fn decoded_bytes(image: &RenderImage) -> usize {
    (0..image.frame_count())
        .filter_map(|index| image.as_bytes(index))
        .fold(0, |total, bytes| total.saturating_add(bytes.len()))
}
