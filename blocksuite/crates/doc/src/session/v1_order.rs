//! Map creation order from the Yjs V1 dependency walk.

use std::collections::{BTreeMap, HashMap, VecDeque};

use y_octo::{
    Any, CrdtReader, Id, JwstCodecError, JwstCodecResult, RawDecoder, StateVector, TypeIdentity,
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum MapParent {
    Root(Box<str>),
    Item(Id),
}

type Clients = BTreeMap<u64, VecDeque<WireHeader>>;

#[derive(Default)]
pub(super) struct V1Order {
    pending: Clients,
    missing: StateVector,
    map_seq: HashMap<Id, u64>,
    batch_key_seq: HashMap<MapParent, HashMap<Box<str>, u64>>,
    next_seq: u64,
}

pub(super) struct WireHeader {
    id: Id,
    end: u64,
    is_skip: bool,
    is_map: bool,
    dependencies: [Option<Id>; 3],
    parent_entry: Option<(MapParent, Box<str>)>,
}

impl V1Order {
    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) fn rank_new(
        &mut self,
        parent: &MapParent,
        entries: &mut [(String, TypeIdentity)],
        local_client: u64,
    ) {
        // Remote maps already have a sequence. Local writes use their item clocks.
        let keys = self.batch_key_seq.get(parent);
        entries.sort_by_key(|(key, identity)| match identity {
            TypeIdentity::Item(id) => (
                keys.and_then(|keys| keys.get(key.as_str()))
                    .or_else(|| self.map_seq.get(id))
                    .copied()
                    .unwrap_or(u64::MAX),
                id.client == local_client,
                id.clock,
                id.client,
            ),
            TypeIdentity::Root(_) => (u64::MAX, false, u64::MAX, u64::MAX),
        });
        for (_, identity) in entries {
            if let TypeIdentity::Item(id) = identity {
                self.record(*id);
            }
        }
    }

    fn record(&mut self, id: Id) {
        self.map_seq.entry(id).or_insert_with(|| {
            let seq = self.next_seq;
            self.next_seq += 1;
            seq
        });
    }

    pub(super) fn clear_batch(&mut self) {
        self.batch_key_seq.clear();
    }

    pub(super) fn ingest_remote_v1(
        &mut self,
        incoming: Clients,
        mut state: StateVector,
        post_state: &StateVector,
    ) {
        self.clear_batch();
        let mut blocked = Clients::new();
        let mut missing = StateVector::default();
        self.integrate(incoming, &mut state, None, &mut blocked, &mut missing);

        // Yjs applies the incoming structs before retrying the previous pending update.
        let mut retry = self
            .missing
            .iter()
            .any(|(client, clock)| *clock < state.get(client));
        missing.merge_with(&self.missing);
        for (client, mut queue) in std::mem::take(&mut self.pending) {
            if let Some(incoming) = blocked.remove(&client) {
                queue.extend(incoming);
                queue
                    .make_contiguous()
                    .sort_by_key(|header| header.id.clock);
                let mut end = 0;
                queue.retain_mut(|header| {
                    if header.is_skip || header.end <= end {
                        return false;
                    }
                    if header.id.clock < end {
                        // The uncovered suffix starts after an item from the same client.
                        header.id.clock = end;
                        header.dependencies[0] = None;
                        header.parent_entry = None;
                    }
                    end = header.end;
                    true
                });
            }
            if !queue.is_empty() {
                blocked.insert(client, queue);
            }
        }

        retry |= !blocked.is_empty()
            && missing
                .iter()
                .any(|(client, clock)| *clock < post_state.get(client));
        if retry {
            let incoming = std::mem::take(&mut blocked);
            missing.clear();
            self.integrate(
                incoming,
                &mut state,
                Some(post_state),
                &mut blocked,
                &mut missing,
            );
        }
        self.pending = blocked;
        self.missing = missing;
    }

    fn integrate(
        &mut self,
        mut clients: Clients,
        state: &mut StateVector,
        post_state: Option<&StateVector>,
        blocked: &mut Clients,
        missing: &mut StateVector,
    ) {
        let mut stack: Vec<WireHeader> = Vec::new();
        let mut dependency = None;
        while let Some(header) = dependency.take().or_else(|| stack.pop()).or_else(|| {
            while let Some(mut entry) = clients.last_entry() {
                if let Some(header) = entry.get_mut().pop_front() {
                    return Some(header);
                }
                entry.remove();
            }
            None
        }) {
            let id = header.id;
            let mut clock = state.get(&id.client);
            if header.is_skip {
                continue;
            }
            if id.clock > clock
                && let Some(post) = post_state
                && id.clock <= post.get(&id.client)
            {
                state.set_max(id.client, id.clock);
                clock = id.clock;
            }

            let (missing_client, missing_clock) = if id.clock > clock {
                (id.client, id.clock - 1)
            } else if let Some(client) = header.dependencies.into_iter().flatten().find_map(|dep| {
                if dep.client == id.client || dep.clock < state.get(&dep.client) {
                    return None;
                }
                let has_earlier = clients
                    .get(&dep.client)
                    .and_then(VecDeque::front)
                    .is_some_and(|next| next.id.clock <= dep.clock)
                    || stack.iter().any(|queued| {
                        queued.id.client == dep.client && queued.id.clock <= dep.clock
                    });
                if !has_earlier
                    && let Some(post) = post_state
                    && dep.clock < post.get(&dep.client)
                    && !blocked.contains_key(&dep.client)
                {
                    state.set_max(dep.client, dep.clock + 1);
                    return None;
                }
                Some(dep.client)
            }) {
                dependency = clients.get_mut(&client).and_then(VecDeque::pop_front);
                if dependency.is_some() {
                    stack.push(header);
                    continue;
                }
                (client, state.get(&client))
            } else {
                if id.clock == clock {
                    if let Some((parent, key)) = header.parent_entry {
                        self.batch_key_seq
                            .entry(parent)
                            .or_default()
                            .entry(key)
                            .or_insert_with(|| {
                                let seq = self.next_seq;
                                self.next_seq += 1;
                                seq
                            });
                    }
                    if header.is_map {
                        self.record(id);
                    }
                }
                state.set_max(id.client, header.end);
                continue;
            };

            stack.push(header);
            missing.set_min(missing_client, missing_clock);
            for header in stack.drain(..).rev() {
                let queue = blocked
                    .entry(header.id.client)
                    .or_insert_with(|| clients.remove(&header.id.client).unwrap_or_default());
                queue.push_front(header);
            }
        }
    }
}

pub(super) fn has_map_or_key(bytes: &[u8]) -> JwstCodecResult<bool> {
    scan_wire(bytes, None)
}

pub(super) fn scan_update(bytes: &[u8]) -> JwstCodecResult<Clients> {
    let mut clients = Clients::new();
    scan_wire(bytes, Some(&mut clients))?;
    Ok(clients)
}

fn scan_wire(bytes: &[u8], mut collect: Option<&mut Clients>) -> JwstCodecResult<bool> {
    let mut reader = RawDecoder::new(bytes);
    let mut has_map_or_key = false;
    for _ in 0..reader.read_var_u64()? {
        let count = reader.read_var_u64()?;
        let client = reader.read_var_u64()?;
        let mut clock = reader.read_var_u64()?;
        let mut queue = collect.as_deref_mut().map(|c| c.entry(client).or_default());
        for _ in 0..count {
            let info = reader.read_info()?;
            let tag = info & 0x1f;
            let mut dependencies = [None; 3];
            let mut parent_entry = None;
            let (len, is_map) = if matches!(tag, 0 | 10) {
                (reader.read_var_u64()?, false)
            } else {
                if info & 0x80 != 0 {
                    dependencies[0] = Some(reader.read_item_id()?);
                }
                if info & 0x40 != 0 {
                    dependencies[1] = Some(reader.read_item_id()?);
                }
                if info & 0xc0 == 0 {
                    let is_key = info & 0x20 != 0;
                    let parent = if reader.read_var_u64()? == 1 {
                        let root = read_buffer(&mut reader)?;
                        if is_key {
                            let root = validate_key(root)?;
                            Some(queue.is_some().then(|| MapParent::Root(Box::from(root))))
                        } else {
                            None
                        }
                    } else {
                        let id = reader.read_item_id()?;
                        dependencies[2] = Some(id);
                        is_key.then_some(queue.is_some().then_some(MapParent::Item(id)))
                    };
                    if let Some(parent) = parent {
                        let key = validate_key(read_buffer(&mut reader)?)?;
                        has_map_or_key = true;
                        if let Some(parent) = parent {
                            parent_entry = Some((parent, Box::from(key)));
                        }
                    }
                }
                skip_content(&mut reader, tag)?
            };
            has_map_or_key |= is_map;
            let end = clock
                .checked_add(len)
                .ok_or_else(|| invalid("V1 struct clock overflow"))?;
            if let Some(queue) = queue.as_deref_mut() {
                queue.push_back(WireHeader {
                    id: Id::new(client, clock),
                    end,
                    is_skip: tag == 10,
                    is_map,
                    dependencies,
                    parent_entry,
                });
            }
            clock = end;
        }
    }
    for _ in 0..reader.read_var_u64()? {
        reader.read_var_u64()?;
        for _ in 0..reader.read_var_u64()? {
            reader.read_var_u64()?;
            reader.read_var_u64()?;
        }
    }
    Ok(has_map_or_key)
}

fn validate_key(bytes: &[u8]) -> JwstCodecResult<&str> {
    std::str::from_utf8(bytes).map_err(|_| invalid("Invalid V1 map key"))
}

fn invalid(message: &str) -> JwstCodecError {
    JwstCodecError::IncompleteDocument(message.into())
}

fn read_buffer<'a>(reader: &mut RawDecoder<'a>) -> JwstCodecResult<&'a [u8]> {
    let len = usize::try_from(reader.read_var_u64()?).map_err(|_| invalid("V1 buffer too long"))?;
    let (bytes, tail) = reader
        .clone()
        .drain()
        .split_at_checked(len)
        .ok_or_else(|| invalid("Truncated V1 buffer"))?;
    *reader = RawDecoder::new(tail);
    Ok(bytes)
}

fn skip_content(reader: &mut RawDecoder<'_>, tag: u8) -> JwstCodecResult<(u64, bool)> {
    let len = match tag {
        1 => reader.read_var_u64()?,
        2 | 8 => {
            let len = reader.read_var_u64()?;
            for _ in 0..len {
                if tag == 2 {
                    read_buffer(reader)?;
                } else {
                    skip_any(reader)?;
                }
            }
            len
        }
        3 | 5 | 6 | 9 => {
            read_buffer(reader)?;
            if tag == 6 {
                read_buffer(reader)?;
            } else if tag == 9 {
                skip_any(reader)?;
            }
            1
        }
        4 => std::str::from_utf8(read_buffer(reader)?)
            .map_err(|_| invalid("Invalid V1 text"))?
            .encode_utf16()
            .count() as u64,
        7 => {
            let kind = reader.read_var_u64()?;
            if matches!(kind, 3 | 5) {
                read_buffer(reader)?;
            }
            return Ok((1, kind == 1));
        }
        _ => return Err(invalid("Invalid V1 content tag")),
    };
    Ok((len, false))
}

fn skip_any(reader: &mut RawDecoder<'_>) -> JwstCodecResult<()> {
    // The document decoder applies the same depth limit.
    let mut open = [(0, false); Any::DEFAULT_MAX_DEPTH + 1];
    open[0] = (1, false);
    let mut depth = 1;
    while depth > 0 {
        let (remaining, object) = &mut open[depth - 1];
        if *remaining == 0 {
            depth -= 1;
            continue;
        }
        *remaining -= 1;
        if *object {
            read_buffer(reader)?;
        }
        match reader.read_u8()? {
            127 | 126 | 121 | 120 => {}
            125 => {
                reader.read_var_i32()?;
            }
            124 => {
                reader.read_f32_be()?;
            }
            123 => {
                reader.read_f64_be()?;
            }
            122 => {
                reader.read_i64_be()?;
            }
            119 | 116 => {
                read_buffer(reader)?;
            }
            tag @ (118 | 117) => {
                let count = reader.read_var_u64()?;
                if count != 0 {
                    let slot = open
                        .get_mut(depth)
                        .ok_or_else(|| invalid("V1 Any depth exceeds limit"))?;
                    *slot = (count, tag == 118);
                    depth += 1;
                }
            }
            _ => return Err(invalid("Invalid V1 Any tag")),
        }
    }
    Ok(())
}
