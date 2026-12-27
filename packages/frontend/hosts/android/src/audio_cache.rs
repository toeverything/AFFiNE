use std::{collections::VecDeque, sync::Arc};

use playground::block_flow::{AudioProbeResult, AudioResourceKey};

const RESOURCE_LIMIT: usize = 32;
const RESOURCE_BYTES_LIMIT: usize = 256 * 1024 * 1024;
const PROBE_LIMIT: usize = 256;

pub(super) fn admissible(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.len() <= RESOURCE_BYTES_LIMIT
}

pub(super) struct Resource {
    pub(super) key: AudioResourceKey,
    pub(super) id: u64,
    pub(super) bytes: Arc<Vec<u8>>,
}

pub(super) struct Probe {
    pub(super) key: AudioResourceKey,
    pub(super) id: u64,
    pub(super) result: AudioProbeResult,
}

#[derive(Default)]
pub(super) struct Cache {
    pub(super) resources: VecDeque<Resource>,
    pub(super) resource_bytes: usize,
    next_resource_id: u64,
    pub(super) probes: VecDeque<Probe>,
}
impl Cache {
    pub(super) fn admit(
        &mut self,
        key: &AudioResourceKey,
        bytes: &Arc<Vec<u8>>,
        active_resource: Option<u64>,
    ) -> Option<u64> {
        self.insert(key, bytes, active_resource, false)
            .map(|(id, _)| id)
    }

    pub(super) fn admit_playback(
        &mut self,
        key: &AudioResourceKey,
        bytes: &Arc<Vec<u8>>,
    ) -> Option<(u64, Vec<Probe>)> {
        self.insert(key, bytes, None, true)
    }

    fn insert(
        &mut self,
        key: &AudioResourceKey,
        bytes: &Arc<Vec<u8>>,
        active_resource: Option<u64>,
        may_displace_probes: bool,
    ) -> Option<(u64, Vec<Probe>)> {
        if !admissible(bytes) {
            return None;
        }
        if let Some(index) = self.resources.iter().position(|item| item.key == *key) {
            let item = self.resources.remove(index)?;
            let id = item.id;
            self.resources.push_back(item);
            return Some((id, Vec::new()));
        }

        let mut victims = Vec::new();
        let mut slots = (self.resources.len() + 1).saturating_sub(RESOURCE_LIMIT);
        let mut bytes_needed =
            (self.resource_bytes + bytes.len()).saturating_sub(RESOURCE_BYTES_LIMIT);
        for pending in [false, true] {
            if (slots == 0 && bytes_needed == 0) || (pending && !may_displace_probes) {
                break;
            }
            for (index, item) in self.resources.iter().enumerate() {
                if active_resource == Some(item.id) || self.is_pending(&item.key) != pending {
                    continue;
                }
                victims.push(index);
                slots = slots.saturating_sub(1);
                bytes_needed = bytes_needed.saturating_sub(item.bytes.len());
                if slots == 0 && bytes_needed == 0 {
                    break;
                }
            }
        }
        if slots != 0 || bytes_needed != 0 {
            return None;
        }

        let mut displaced = Vec::new();
        victims.sort_unstable();
        for index in victims.into_iter().rev() {
            let item = self.resources.remove(index)?;
            self.resource_bytes -= item.bytes.len();
            if let Some(index) = self.probes.iter().position(|probe| {
                probe.key == item.key && probe.result == AudioProbeResult::Pending
            }) && let Some(probe) = self.probes.remove(index)
            {
                displaced.push(probe);
            }
        }
        let id = self.new_id();
        self.resource_bytes += bytes.len();
        self.resources.push_back(Resource {
            key: key.clone(),
            id,
            bytes: Arc::clone(bytes),
        });
        Some((id, displaced))
    }

    fn is_pending(&self, key: &AudioResourceKey) -> bool {
        self.probes
            .iter()
            .any(|probe| probe.key == *key && probe.result == AudioProbeResult::Pending)
    }

    pub(super) fn new_id(&mut self) -> u64 {
        self.next_resource_id += 1;
        self.next_resource_id
    }

    pub(super) fn make_probe_room(&mut self) -> bool {
        if self.probes.len() < PROBE_LIMIT {
            return true;
        }
        let Some(index) = self
            .probes
            .iter()
            .position(|probe| probe.result != AudioProbeResult::Pending)
        else {
            return false;
        };
        self.probes.remove(index);
        true
    }

    pub(super) fn duration(&self, key: &AudioResourceKey) -> f64 {
        self.probes
            .iter()
            .find_map(|probe| match &probe.result {
                AudioProbeResult::Ready(meta) if probe.key == *key => Some(meta.duration_secs),
                _ => None,
            })
            .unwrap_or(0.0)
    }

    pub(super) fn invalidate(&mut self, key: &AudioResourceKey) -> [Option<u64>; 2] {
        let pending = self
            .probes
            .iter()
            .position(|probe| probe.key == *key)
            .and_then(|index| self.probes.remove(index))
            .filter(|probe| probe.result == AudioProbeResult::Pending)
            .map(|probe| probe.id);
        let resource = self
            .resources
            .iter()
            .position(|item| item.key == *key)
            .and_then(|index| self.resources.remove(index))
            .map(|item| {
                self.resource_bytes -= item.bytes.len();
                item.id
            });
        [pending, resource]
    }

    pub(super) fn release_scope(&mut self, scope_id: u64) -> bool {
        let before = self.resources.len();
        self.resources.retain(|item| item.key.scope_id != scope_id);
        self.resource_bytes = self.resources.iter().map(|item| item.bytes.len()).sum();
        self.probes.retain(|probe| probe.key.scope_id != scope_id);
        before != self.resources.len()
    }
}
