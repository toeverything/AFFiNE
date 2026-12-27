//! The collector, its transports, and the slab decoder.

use std::collections::{BTreeMap, VecDeque};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use super::{QUEUE_SLABS, RECORD_FRAME, REGISTRY, ReentryGuard, Slab, drop_slab, take_gap};
use crate::clock::EventId;
use crate::fact::{FieldData, FieldType, FieldValue, SchemaDescriptor};
use crate::frame::{FRAME_RECORD_BYTES, FrameRecord};
use crate::pruner::ProcessorChain;
use crate::scope::ScopeId;
use crate::sink::{Batch, FactEnvelope, FactField, FactRecord, Sink};

/// The output stage and the sink of one pipeline.
pub(crate) struct Collector {
    pub(crate) chain: ProcessorChain,
    pub(crate) sink: Box<dyn Sink>,
    pub(crate) device_id: u64,
}

impl Collector {
    #[cfg(not(target_arch = "wasm32"))]
    fn null() -> Self {
        Self {
            chain: ProcessorChain::default(),
            sink: Box::new(crate::sink::NullSink),
            device_id: 0,
        }
    }

    pub(crate) fn process(&mut self, slabs: Vec<Slab>) {
        {
            let mut batch = Batch {
                device_id: self.device_id,
                gaps: take_gap().into_iter().collect(),
                ..Batch::default()
            };
            let registry = REGISTRY
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            for slab in &slabs {
                decode_slab(&slab.buf, &registry, &mut batch);
            }
            self.chain.run(&mut batch);
            if !batch.is_empty() {
                self.sink.accept(&batch);
            }
        }
        drop(slabs);
    }

    pub(crate) fn flush(&mut self) {
        let mut batch = Batch {
            device_id: self.device_id,
            gaps: take_gap().into_iter().collect(),
            ..Batch::default()
        };
        self.chain.flush(&mut batch);
        if !batch.is_empty() {
            self.sink.accept(&batch);
        }
        self.sink.flush();
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) enum Message {
    Slab(Slab),
    Flush(std::sync::mpsc::SyncSender<()>),
    Stop,
}

pub(crate) enum Transport {
    #[cfg(not(target_arch = "wasm32"))]
    Thread {
        tx: std::sync::mpsc::SyncSender<Message>,
        handle: Mutex<Option<std::thread::JoinHandle<()>>>,
    },
    Manual {
        queue: Mutex<VecDeque<Slab>>,
        collector: Mutex<Collector>,
        stopped: AtomicBool,
    },
}

impl Transport {
    pub(crate) fn manual(collector: Collector) -> Self {
        Self::Manual {
            queue: Mutex::new(VecDeque::new()),
            collector: Mutex::new(collector),
            stopped: AtomicBool::new(false),
        }
    }

    /// Starts a collector thread, or falls back to manual mode when the thread does not start.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn thread(collector: Collector) -> Self {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Message>(QUEUE_SLABS);
        let slot = Arc::new(Mutex::new(Some(collector)));
        let thread_slot = slot.clone();
        let spawned = std::thread::Builder::new()
            .name("telemetry-collector".into())
            .spawn(move || {
                let taken = thread_slot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                let Some(mut collector) = taken else {
                    return;
                };
                let _ = super::IN_TELEMETRY.try_with(|flag| flag.set(true));
                // `recv` blocks in the kernel: an idle pipeline has no wakeups.
                while let Ok(message) = rx.recv() {
                    match message {
                        Message::Slab(slab) => collector.process(vec![slab]),
                        Message::Flush(ack) => {
                            collector.flush();
                            let _ = ack.send(());
                        }
                        Message::Stop => {
                            collector.flush();
                            break;
                        }
                    }
                }
            });
        match spawned {
            Ok(handle) => Self::Thread {
                tx,
                handle: Mutex::new(Some(handle)),
            },
            Err(_) => {
                let taken = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
                Self::manual(taken.unwrap_or_else(Collector::null))
            }
        }
    }

    pub(super) fn send(&self, slab: Slab) {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Self::Thread { tx, .. } => {
                if let Err(
                    std::sync::mpsc::TrySendError::Full(Message::Slab(slab))
                    | std::sync::mpsc::TrySendError::Disconnected(Message::Slab(slab)),
                ) = tx.try_send(Message::Slab(slab))
                {
                    drop_slab(slab);
                }
            }
            Self::Manual { queue, stopped, .. } => {
                let mut queue = queue.lock().unwrap_or_else(PoisonError::into_inner);
                if queue.len() >= QUEUE_SLABS || stopped.load(Ordering::Acquire) {
                    drop(queue);
                    drop_slab(slab);
                } else {
                    queue.push_back(slab);
                }
            }
        }
    }

    /// Runs the output stage on up to `max_slabs` queued slabs. Manual mode only.
    pub(crate) fn drain(&self, max_slabs: usize) -> usize {
        let (queue, collector) = match self {
            Self::Manual {
                queue, collector, ..
            } => (queue, collector),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Thread { .. } => return 0,
        };
        // A sink that drains again from inside the stage gets 0 instead of a deadlock.
        let Ok(mut collector) = collector.try_lock() else {
            return 0;
        };
        let Some(_guard) = ReentryGuard::enter() else {
            return 0;
        };
        drain_queue(queue, &mut collector, max_slabs)
    }

    /// Runs every queued slab and then flushes the output stage and the sink.
    pub(crate) fn flush(&self) {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Self::Thread { tx, .. } => {
                let (ack_tx, ack_rx) = std::sync::mpsc::sync_channel(1);
                if tx.send(Message::Flush(ack_tx)).is_ok() {
                    let _ = ack_rx.recv();
                }
            }
            Self::Manual {
                queue, collector, ..
            } => {
                let Ok(mut collector) = collector.try_lock() else {
                    return;
                };
                let Some(_guard) = ReentryGuard::enter() else {
                    return;
                };
                while drain_queue(queue, &mut collector, usize::MAX) > 0 {}
                collector.flush();
            }
        }
    }

    pub(crate) fn stop(&self) {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Self::Thread { tx, handle } => {
                if tx.send(Message::Stop).is_ok()
                    && let Some(handle) =
                        handle.lock().unwrap_or_else(PoisonError::into_inner).take()
                {
                    let _ = handle.join();
                }
            }
            Self::Manual { stopped, .. } => {
                self.flush();
                stopped.store(true, Ordering::Release);
            }
        }
    }
}

/// Takes up to `max_slabs` slabs from the queue and runs them after the queue lock is free.
fn drain_queue(
    queue: &Mutex<VecDeque<Slab>>,
    collector: &mut Collector,
    max_slabs: usize,
) -> usize {
    let slabs: Vec<Slab> = {
        let mut queue = queue.lock().unwrap_or_else(PoisonError::into_inner);
        let n = max_slabs.min(queue.len());
        queue.drain(..n).collect()
    };
    let count = slabs.len();
    if count > 0 {
        collector.process(slabs);
    }
    count
}

struct SlabReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> SlabReader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let out = self.buf.get(self.pos..self.pos.checked_add(n)?)?;
        self.pos += n;
        Some(out)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }
}

fn decode_slab<'a>(
    buf: &'a [u8],
    registry: &BTreeMap<u32, &'static SchemaDescriptor>,
    batch: &mut Batch<'a>,
) {
    let mut r = SlabReader { buf, pos: 0 };
    while let Some([kind]) = r.array::<1>() {
        if kind == RECORD_FRAME {
            match r.array::<FRAME_RECORD_BYTES>() {
                Some(bytes) => batch.frames.push(FrameRecord::from_bytes(&bytes)),
                None => return,
            }
            continue;
        }
        let Some(len) = r.u32().map(|len| len as usize) else {
            return;
        };
        if len < 5 {
            return;
        }
        let start = r.pos;
        let record = decode_fact(&mut r, registry);
        r.pos = start + (len - 5);
        if let Some(record) = record {
            batch.facts.push(record);
        }
    }
}

fn decode_fact<'a>(
    r: &mut SlabReader<'a>,
    registry: &BTreeMap<u32, &'static SchemaDescriptor>,
) -> Option<FactRecord<'a>> {
    let event_id = EventId(r.array()?);
    let device_seq = r.u64()?;
    let mono_us = r.u64()?;
    let wall_us = r.u64()?;
    let scope = ScopeId(r.u32()?);
    let schema = *registry.get(&r.u32()?)?;
    let count = r.array::<1>()?[0];
    let mut fields = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        let tag = u16::from_le_bytes(r.array()?);
        let value = match FieldType::from_u8(r.array::<1>()?[0])? {
            FieldType::U64 => FieldValue::U64(r.u64()?),
            FieldType::I64 => FieldValue::I64(r.u64()? as i64),
            FieldType::F64 => FieldValue::F64(f64::from_bits(r.u64()?)),
            FieldType::Bool => FieldValue::Bool(r.array::<1>()?[0] != 0),
            FieldType::Str => {
                let len = r.u32()? as usize;
                FieldValue::Str(std::str::from_utf8(r.take(len)?).ok()?)
            }
            FieldType::Bytes => {
                let len = r.u32()? as usize;
                FieldValue::Bytes(r.take(len)?)
            }
        };
        fields.push(FactField {
            tag,
            value: FieldData::Borrowed(value),
        });
    }
    Some(FactRecord {
        envelope: FactEnvelope {
            event_id,
            device_seq,
            mono_us,
            wall_us,
            scope,
        },
        schema,
        fields,
    })
}
