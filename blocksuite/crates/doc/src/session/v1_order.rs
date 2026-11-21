//! Map creation order from the Yjs V1 dependency walk.

use std::collections::{BTreeMap, HashMap, VecDeque};

use y_octo::{
    Any, CrdtReader, Id, JwstCodecError, JwstCodecResult, RawDecoder, StateVector, TypeIdentity,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MapParent {
    Root(Box<str>),
    Item(Id),
}

#[derive(Clone, Copy)]
enum CompactParent {
    Root { start: usize, len: usize },
    Item(Id),
}

type CompactEntry = (CompactParent, usize, usize);
type Clients = BTreeMap<u64, VecDeque<WireHeader>>;

#[derive(Default)]
pub(super) struct ScannedUpdate {
    clients: Clients,
    key_arena: String,
    map_count: usize,
}

#[derive(Default)]
struct Pending {
    clients: Clients,
    arena: String,
}

impl Pending {
    #[cold]
    #[inline(never)]
    fn compact(&mut self) {
        let source = std::mem::take(&mut self.arena);
        for queue in self.clients.values_mut() {
            for header in queue {
                header.parent_entry = header
                    .parent_entry
                    .and_then(|entry| copy_entry(entry, &source, &mut self.arena));
            }
        }
    }
}

#[derive(Default)]
pub(super) struct V1Order {
    pending: Pending,
    missing: StateVector,
    map_seq: HashMap<Id, u64>,
    batch_arena: String,
    batch_entries: Vec<(CompactEntry, u64)>,
    next_seq: u64,
}

struct WireHeader {
    id: Id,
    end: u64,
    is_skip: bool,
    is_map: bool,
    dependencies: [Option<Id>; 3],
    parent_entry: Option<CompactEntry>,
}

#[cold]
#[inline(never)]
fn copy_entry(
    (parent, start, len): CompactEntry,
    source: &str,
    target: &mut String,
) -> Option<CompactEntry> {
    let key = source.get(start..start + len)?;
    let parent = match parent {
        CompactParent::Item(_) => parent,
        CompactParent::Root { start, len } => {
            let root = source.get(start..start + len)?;
            let start = target.len();
            target.push_str(root);
            CompactParent::Root { start, len }
        }
    };
    let start = target.len();
    target.push_str(key);
    Some((parent, start, len))
}

impl V1Order {
    pub(super) fn has_pending(&self) -> bool {
        !self.pending.clients.is_empty()
    }

    pub(super) fn rank_new(
        &mut self,
        parent: &MapParent,
        entries: &mut [(String, TypeIdentity)],
        local_client: u64,
    ) {
        if entries.len() < 2 {
            if let [(_, TypeIdentity::Item(id))] = entries {
                self.record(*id);
            }
            return;
        }

        // Remote maps already have a sequence. Local writes use their item clocks.
        let mut matched: Vec<_> = self
            .batch_entries
            .iter()
            .filter_map(|&((candidate, start, len), seq)| {
                let matches = match (candidate, parent) {
                    (CompactParent::Item(a), MapParent::Item(b)) => a == *b,
                    (CompactParent::Root { start, len }, MapParent::Root(name)) => {
                        self.batch_arena.get(start..start + len) == Some(name.as_ref())
                    }
                    _ => false,
                };
                if matches {
                    Some((self.batch_arena.get(start..start + len)?, seq))
                } else {
                    None
                }
            })
            .collect();
        let mut gap = 1;
        while gap < matched.len() / 3 {
            gap = gap * 3 + 1;
        }
        while gap > 0 {
            for index in gap..matched.len() {
                let entry = matched[index];
                let mut slot = index;
                while slot >= gap && matched[slot - gap] > entry {
                    matched[slot] = matched[slot - gap];
                    slot -= gap;
                }
                matched[slot] = entry;
            }
            gap /= 3;
        }
        let mut write = 0;
        for read in 0..matched.len() {
            if write == 0 || matched[read].0 != matched[write - 1].0 {
                matched[write] = matched[read];
                write += 1;
            }
        }
        matched.truncate(write);

        let rank = |(key, identity): &(String, TypeIdentity)| match identity {
            TypeIdentity::Item(id) => {
                let mut candidates = matched.as_slice();
                let mut seq = None;
                while !candidates.is_empty() {
                    let middle = candidates.len() / 2;
                    let entry = candidates[middle];
                    match key.as_str().cmp(entry.0) {
                        std::cmp::Ordering::Less => candidates = &candidates[..middle],
                        std::cmp::Ordering::Greater => candidates = &candidates[middle + 1..],
                        std::cmp::Ordering::Equal => {
                            seq = Some(entry.1);
                            break;
                        }
                    }
                }
                (
                    seq.or_else(|| self.map_seq.get(id).copied())
                        .unwrap_or(u64::MAX),
                    id.client == local_client,
                    id.clock,
                    id.client,
                )
            }
            TypeIdentity::Root(_) => (u64::MAX, false, u64::MAX, u64::MAX),
        };
        entries.sort_unstable_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.0.cmp(&b.0)));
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
        self.batch_entries.clear();
        self.batch_arena.clear();
        if self.batch_arena.capacity() > 64 * 1024 {
            self.batch_arena.shrink_to(0);
        }
        if self.batch_entries.capacity() > 4096 {
            self.batch_entries.shrink_to(0);
        }
    }

    pub(super) fn ingest_remote_v1(
        &mut self,
        incoming: ScannedUpdate,
        mut state: StateVector,
        post_state: &StateVector,
    ) {
        self.clear_batch();
        self.map_seq.reserve(incoming.map_count);
        self.batch_arena = incoming.key_arena;
        let previous = std::mem::take(&mut self.pending);
        let mut blocked = Pending {
            clients: Clients::new(),
            arena: previous.arena,
        };
        let mut missing = StateVector::default();
        self.integrate(
            incoming.clients,
            None,
            &mut state,
            post_state,
            false,
            &mut blocked,
            &mut missing,
        );

        // Yjs applies the incoming structs before retrying the previous pending update.
        let mut retry = self
            .missing
            .iter()
            .any(|(client, clock)| *clock < state.get(client));
        missing.merge_with(&self.missing);
        let mut trimmed = false;
        for (client, mut queue) in previous.clients {
            if let Some(incoming) = blocked.clients.remove(&client) {
                queue.extend(incoming);
                queue.make_contiguous().sort_unstable_by_key(|header| {
                    (header.id.clock, std::cmp::Reverse(header.end))
                });
                let mut end = 0;
                queue.retain_mut(|header| {
                    if header.is_skip || header.end <= end {
                        trimmed |= header.parent_entry.is_some();
                        return false;
                    }
                    if header.id.clock < end {
                        // The uncovered suffix starts after an item from the same client.
                        header.id.clock = end;
                        header.dependencies[0] = None;
                        trimmed |= header.parent_entry.take().is_some();
                    }
                    end = header.end;
                    true
                });
            }
            if !queue.is_empty() {
                blocked.clients.insert(client, queue);
            }
        }

        retry |= !blocked.clients.is_empty()
            && missing
                .iter()
                .any(|(client, clock)| *clock < post_state.get(client));
        if retry {
            let incoming = std::mem::take(&mut blocked);
            missing.clear();
            self.integrate(
                incoming.clients,
                Some(&incoming.arena),
                &mut state,
                post_state,
                true,
                &mut blocked,
                &mut missing,
            );
        } else if trimmed {
            blocked.compact();
        }
        if blocked.clients.is_empty() {
            blocked.arena = String::new();
        }
        self.pending = blocked;
        self.missing = missing;
    }

    fn integrate(
        &mut self,
        mut clients: Clients,
        prev_arena: Option<&str>,
        state: &mut StateVector,
        post_state: &StateVector,
        allow_post_catchup: bool,
        blocked: &mut Pending,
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
            let limit = post_state.get(&id.client);
            if id.clock >= limit {
                stack.push(header);
                missing.set_min(id.client, limit);
                let source = prev_arena.unwrap_or(&self.batch_arena);
                for mut header in stack.drain(..).rev() {
                    let queue = blocked.clients.entry(header.id.client).or_insert_with(|| {
                        let mut queue = clients.remove(&header.id.client).unwrap_or_default();
                        for item in &mut queue {
                            item.parent_entry = item
                                .parent_entry
                                .and_then(|entry| copy_entry(entry, source, &mut blocked.arena));
                        }
                        queue
                    });
                    header.parent_entry = header
                        .parent_entry
                        .and_then(|entry| copy_entry(entry, source, &mut blocked.arena));
                    queue.push_front(header);
                }
                continue;
            }
            if id.clock > clock && allow_post_catchup && id.clock <= limit {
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
                    && allow_post_catchup
                    && dep.clock < post_state.get(&dep.client)
                    && !blocked.clients.contains_key(&dep.client)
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
                    let entry = header.parent_entry.and_then(|entry| match prev_arena {
                        Some(source) => copy_entry(entry, source, &mut self.batch_arena),
                        None => Some(entry),
                    });
                    if let Some(entry) = entry {
                        self.batch_entries.push((entry, self.next_seq));
                        self.next_seq += 1;
                    }
                    if header.is_map {
                        self.record(id);
                    }
                }
                if header.end > limit {
                    state.set_max(id.client, limit);
                    let mut suffix = header;
                    suffix.id.clock = limit;
                    suffix.dependencies = [None; 3];
                    suffix.parent_entry = None;
                    suffix.is_map = false;
                    stack.push(suffix);
                    missing.set_min(id.client, limit);
                    let source = prev_arena.unwrap_or(&self.batch_arena);
                    for mut header in stack.drain(..).rev() {
                        let queue = blocked.clients.entry(header.id.client).or_insert_with(|| {
                            let mut queue = clients.remove(&header.id.client).unwrap_or_default();
                            for item in &mut queue {
                                item.parent_entry = item.parent_entry.and_then(|entry| {
                                    copy_entry(entry, source, &mut blocked.arena)
                                });
                            }
                            queue
                        });
                        header.parent_entry = header
                            .parent_entry
                            .and_then(|entry| copy_entry(entry, source, &mut blocked.arena));
                        queue.push_front(header);
                    }
                    continue;
                }
                state.set_max(id.client, header.end);
                continue;
            };

            stack.push(header);
            missing.set_min(missing_client, missing_clock);
            let source = prev_arena.unwrap_or(&self.batch_arena);
            for mut header in stack.drain(..).rev() {
                let queue = blocked.clients.entry(header.id.client).or_insert_with(|| {
                    let mut queue = clients.remove(&header.id.client).unwrap_or_default();
                    for item in &mut queue {
                        item.parent_entry = item
                            .parent_entry
                            .and_then(|entry| copy_entry(entry, source, &mut blocked.arena));
                    }
                    queue
                });
                header.parent_entry = header
                    .parent_entry
                    .and_then(|entry| copy_entry(entry, source, &mut blocked.arena));
                queue.push_front(header);
            }
        }
    }
}

pub(super) fn has_map_or_key(bytes: &[u8]) -> JwstCodecResult<bool> {
    scan_wire(bytes, None)
}

pub(super) fn scan_update(bytes: &[u8]) -> JwstCodecResult<ScannedUpdate> {
    let mut update = ScannedUpdate::default();
    scan_wire(bytes, Some(&mut update))?;
    Ok(update)
}

fn scan_wire(bytes: &[u8], collect: Option<&mut ScannedUpdate>) -> JwstCodecResult<bool> {
    let (mut clients, mut key_arena, mut map_count) = match collect {
        Some(update) => (
            Some(&mut update.clients),
            Some(&mut update.key_arena),
            Some(&mut update.map_count),
        ),
        None => (None, None, None),
    };
    let mut reader = RawDecoder::new(bytes);
    let mut has_map_or_key = false;
    let mut last_root: Option<(&str, usize)> = None;
    for _ in 0..reader.read_var_u64()? {
        let count = reader.read_var_u64()?;
        let client = reader.read_var_u64()?;
        let mut clock = reader.read_var_u64()?;
        let mut queue = clients.as_deref_mut().map(|clients| {
            clients.entry(client).or_insert_with(|| {
                VecDeque::with_capacity(usize::try_from(count).unwrap_or(0).min(4096))
            })
        });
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
                            key_arena.as_deref_mut().map(|arena| {
                                let start = match last_root {
                                    Some((name, start)) if name == root => start,
                                    _ => {
                                        let start = arena.len();
                                        arena.push_str(root);
                                        last_root = Some((root, start));
                                        start
                                    }
                                };
                                CompactParent::Root {
                                    start,
                                    len: root.len(),
                                }
                            })
                        } else {
                            None
                        }
                    } else {
                        let id = reader.read_item_id()?;
                        dependencies[2] = Some(id);
                        is_key.then_some(CompactParent::Item(id))
                    };
                    if is_key {
                        let key = validate_key(read_buffer(&mut reader)?)?;
                        has_map_or_key = true;
                        if let (Some(parent), Some(arena)) = (parent, key_arena.as_deref_mut()) {
                            parent_entry = Some((parent, arena.len(), key.len()));
                            arena.push_str(key);
                        }
                    }
                }
                skip_content(&mut reader, tag)?
            };
            has_map_or_key |= is_map;
            if is_map && let Some(count) = map_count.as_deref_mut() {
                *count += 1;
            }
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
        4 => {
            let bytes = read_buffer(reader)?;
            if bytes.is_ascii() {
                bytes.len() as u64
            } else {
                std::str::from_utf8(bytes)
                    .map_err(|_| invalid("Invalid V1 text"))?
                    .encode_utf16()
                    .count() as u64
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn root_map(bytes: &mut Vec<u8>, root: &str, key: &str) {
        bytes.extend([0x27, 1, root.len() as u8]);
        bytes.extend(root.as_bytes());
        bytes.push(key.len() as u8);
        bytes.extend(key.as_bytes());
        bytes.push(1);
    }

    #[test]
    fn rank_single_item_keeps_its_sequence_for_later_batches() {
        let mut order = V1Order::default();
        let parent = MapParent::Root("blocks".into());
        let id = TypeIdentity::Item(Id::new(1, 3));
        order.rank_new(&parent, &mut [("first".into(), id.clone())], 1);

        let mut entries = [
            ("second".into(), TypeIdentity::Item(Id::new(1, 0))),
            ("first".into(), id),
        ];
        order.rank_new(&parent, &mut entries, 1);
        assert_eq!(entries.map(|(key, _)| key), ["first", "second"]);
    }

    #[test]
    fn rank_preserves_first_key_write_across_map_creations() -> JwstCodecResult<()> {
        let mut bytes = vec![1, 3, 1, 0];
        for key in ["畫框🙂", "另一框", "畫框🙂"] {
            root_map(&mut bytes, "畫布🗺", key);
        }
        bytes.push(0);
        let incoming = scan_update(&bytes)?;
        assert_eq!(incoming.key_arena, "畫布🗺畫框🙂另一框畫框🙂");
        assert_eq!(incoming.map_count, 3);

        let mut order = V1Order::default();
        let mut post = StateVector::default();
        post.set_max(1, 3);
        order.ingest_remote_v1(incoming, StateVector::default(), &post);
        let mut entries = [
            ("另一框".into(), TypeIdentity::Item(Id::new(1, 1))),
            ("畫框🙂".into(), TypeIdentity::Item(Id::new(1, 2))),
        ];
        order.rank_new(&MapParent::Root("畫布🗺".into()), &mut entries, 2);
        assert_eq!(entries.map(|(key, _)| key), ["畫框🙂", "另一框"]);
        Ok(())
    }

    #[test]
    fn retry_keeps_owned_keys_across_batch_clear_and_queue_merge() -> JwstCodecResult<()> {
        let mut order = V1Order::default();
        let mut tail = vec![1, 2, 1, 1];
        root_map(&mut tail, "畫布", "乙🙂");
        root_map(&mut tail, "畫布", "甲");
        tail.push(0);

        let state = StateVector::default();
        order.ingest_remote_v1(scan_update(&tail)?, state.clone(), &state);
        assert!(order.has_pending());
        order.clear_batch();

        // The head unlocks the old tail and the duplicate waits for clock 1.
        let mut head = vec![2, 1, 1, 0];
        root_map(&mut head, "畫布", "丙");
        head.extend([1, 1, 2]);
        root_map(&mut head, "畫布", "甲");
        head.push(0);
        let mut post = StateVector::default();
        post.set_max(1, 3);
        order.ingest_remote_v1(scan_update(&head)?, state.clone(), &post);
        assert!(!order.has_pending());

        let mut entries = [
            ("甲".into(), TypeIdentity::Item(Id::new(9, 0))),
            ("乙🙂".into(), TypeIdentity::Item(Id::new(9, 1))),
            ("丙".into(), TypeIdentity::Item(Id::new(9, 2))),
        ];
        order.rank_new(&MapParent::Root("畫布".into()), &mut entries, 9);
        assert_eq!(entries.map(|(key, _)| key), ["丙", "乙🙂", "甲"]);
        Ok(())
    }

    #[test]
    fn pending_arena_survives_duplicate_batches_and_partial_retries() -> JwstCodecResult<()> {
        let mut order = V1Order::default();
        let mut state = StateVector::default();
        let mut tail = vec![2, 1, 1, 1];
        root_map(&mut tail, "畫布", "甲🙂");
        tail.extend([1, 2, 1]);
        root_map(&mut tail, "畫布", "乙🙂");
        tail.push(0);

        for _ in 0..3 {
            order.ingest_remote_v1(scan_update(&tail)?, state.clone(), &state);
            assert_eq!(order.pending.arena.len(), "畫布甲🙂畫布乙🙂".len());
            order.clear_batch();
        }

        let mut first = vec![2, 1, 1, 0];
        root_map(&mut first, "畫布", "先");
        first.extend([1, 3, 1]);
        root_map(&mut first, "畫布", "丙🙂");
        first.push(0);
        let mut post_first = StateVector::default();
        post_first.set_max(1, 2);
        order.ingest_remote_v1(scan_update(&first)?, state.clone(), &post_first);
        assert_eq!(order.pending.clients.len(), 2);
        assert!(!order.pending.arena.contains("甲🙂"));
        let id = TypeIdentity::Item(Id::new(9, 0));
        let parent = MapParent::Root("畫布".into());
        let mut keys = [("甲🙂".into(), id.clone()), ("先".into(), id.clone())];
        order.rank_new(&parent, &mut keys, 9);
        assert_eq!(keys.map(|(key, _)| key), ["先", "甲🙂"]);
        order.clear_batch();

        state.set_max(1, 2);
        let mut rest = vec![2, 1, 2, 0];
        root_map(&mut rest, "畫布", "後二");
        rest.extend([1, 3, 0]);
        root_map(&mut rest, "畫布", "後三");
        rest.push(0);
        let mut post_rest = state.clone();
        post_rest.set_max(2, 2);
        post_rest.set_max(3, 2);
        order.ingest_remote_v1(scan_update(&rest)?, state.clone(), &post_rest);
        let mut keys = [
            ("乙🙂".into(), id.clone()),
            ("後二".into(), id.clone()),
            ("丙🙂".into(), id.clone()),
            ("後三".into(), id),
        ];
        order.rank_new(&parent, &mut keys, 9);
        assert_eq!(keys.map(|(key, _)| key), ["後三", "後二", "丙🙂", "乙🙂"]);
        assert!(!order.has_pending());
        assert_eq!(order.pending.arena.capacity(), 0);
        Ok(())
    }

    #[test]
    fn wire_modes_agree_on_invalid_lengths_and_utf8() {
        let mut large_count = vec![1];
        large_count.extend([255; 9]);
        large_count.extend([1, 1, 0]);
        let mut good = vec![1, 2, 1, 0];
        root_map(&mut good, "畫布", "甲");
        good.extend([0x84, 1, 0, 4]);
        good.extend("🙂".as_bytes());
        good.push(0);
        assert!(matches!(has_map_or_key(&good), Ok(true)));
        assert!(scan_update(&good).is_ok());

        let mut invalid_text = good.clone();
        let text_start = good.len() - 5;
        invalid_text[text_start] = 0xff;
        let mut invalid_root = good.clone();
        invalid_root[7] = 0xff;
        let mut invalid_key = good.clone();
        invalid_key[14] = 0xff;
        for bytes in [large_count, invalid_text, invalid_root, invalid_key] {
            assert!(has_map_or_key(&bytes).is_err());
            assert!(scan_update(&bytes).is_err());
        }
        for end in 0..good.len() {
            assert!(has_map_or_key(&good[..end]).is_err(), "prefix {end}");
            assert!(scan_update(&good[..end]).is_err(), "prefix {end}");
        }
    }

    #[test]
    fn truncated_first_pass_blocks_beyond_post_state_and_preserves_order_on_resume()
    -> JwstCodecResult<()> {
        let mut update = vec![1, 3, 2, 0];
        root_map(&mut update, "canvas", "first");
        root_map(&mut update, "canvas", "second");
        root_map(&mut update, "canvas", "third");
        update.push(0);

        let mut order = V1Order::default();
        let pre_state = StateVector::default();
        let mut post_truncated = StateVector::default();
        post_truncated.set_max(2, 1);
        order.ingest_remote_v1(scan_update(&update)?, pre_state, &post_truncated);
        assert!(
            order.has_pending(),
            "entries at or past post_state must remain pending instead of being dropped"
        );
        order.clear_batch();

        // Resume with an empty follow-up once y-octo finishes integrating clocks 1..3.
        let mut post_full = StateVector::default();
        post_full.set_max(2, 3);
        order.ingest_remote_v1(scan_update(&[0, 0])?, post_truncated, &post_full);

        let parent = MapParent::Root("canvas".into());
        let mut keys = [
            ("third".into(), TypeIdentity::Item(Id::new(2, 2))),
            ("second".into(), TypeIdentity::Item(Id::new(2, 1))),
        ];
        order.rank_new(&parent, &mut keys, 9);
        assert_eq!(keys.map(|(k, _)| k), ["second", "third"]);
        assert!(!order.has_pending());
        Ok(())
    }
}
