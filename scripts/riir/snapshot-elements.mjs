function isPlainObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export function normalizeSnapshotElements(snapshot) {
  if (!isPlainObject(snapshot)) {
    throw new Error('snapshot must be a JSON object');
  }
  const map = new Map();
  const repeated = new Map();

  if (isPlainObject(snapshot.repeated_ids)) {
    for (const [key, count] of Object.entries(snapshot.repeated_ids)) {
      if (typeof count === 'number' && count > 1) {
        repeated.set(key, count);
      }
    }
  }

  const rawElements = snapshot.elements;
  if (isPlainObject(rawElements)) {
    for (const [key, el] of Object.entries(rawElements)) {
      if (!isPlainObject(el)) continue;
      map.set(key, {
        ...el,
        id: el.id ?? key,
        local_id:
          el.local_id && el.local_id.length > 0 ? el.local_id : (el.id ?? key),
        surface: Array.isArray(el.surface) ? el.surface : [],
      });
    }
  } else if (Array.isArray(rawElements)) {
    for (const el of rawElements) {
      if (!isPlainObject(el) || typeof el.id !== 'string') continue;
      if (map.has(el.id)) {
        repeated.set(el.id, (repeated.get(el.id) ?? 1) + 1);
      }
      map.set(el.id, {
        ...el,
        local_id: el.local_id && el.local_id.length > 0 ? el.local_id : el.id,
        surface: Array.isArray(el.surface) ? el.surface : [],
      });
    }
  }

  return { map, repeated };
}

export function resolveSnapshotTarget(snapshot, target) {
  const { map, repeated } = normalizeSnapshotElements(snapshot);
  const exact = map.get(target);
  const matches = [];
  if (exact) {
    matches.push(exact);
  }
  for (const el of map.values()) {
    if (
      el.surface.length > 0 &&
      el.local_id === target &&
      (!exact || exact.id !== el.id)
    ) {
      matches.push(el);
    }
  }

  if (matches.length === 0) {
    return { status: 'missing' };
  }
  if (matches.length > 1) {
    const candidates = matches.map(el => el.id).sort();
    return {
      status: 'fault',
      code: 'AmbiguousTarget',
      message: `AmbiguousTarget: ${target} matches multiple surfaces: ${candidates.join(', ')}`,
      candidates,
    };
  }
  const found = matches[0];
  const repeatedCount = repeated.get(found.id);
  if (repeatedCount !== undefined) {
    return {
      status: 'fault',
      code: 'DuplicateSnapshotId',
      message: `DuplicateSnapshotId: ${found.id} was recorded ${repeatedCount} times`,
      key: found.id,
      count: repeatedCount,
    };
  }
  return { status: 'ok', element: found };
}

export function effectiveBounds(element) {
  const candidate = element.paint?.bounds ?? element.bounds;
  if (!isPlainObject(candidate)) {
    return null;
  }
  for (const field of ['x', 'y', 'width', 'height']) {
    if (
      typeof candidate[field] !== 'number' ||
      !Number.isFinite(candidate[field])
    ) {
      return null;
    }
  }
  return candidate;
}

export function sortVisually(items) {
  return [...items].sort((a, b) => {
    if (Math.abs(a.bounds.y - b.bounds.y) > 1) {
      return a.bounds.y - b.bounds.y;
    }
    if (Math.abs(a.bounds.x - b.bounds.x) > 1) {
      return a.bounds.x - b.bounds.x;
    }
    return a.key < b.key ? -1 : a.key > b.key ? 1 : 0;
  });
}

// Every element whose full key or local ID starts with `prefix`, keyed by its local ID. A
// repeated key is a `DuplicateSnapshotId` fault; a prefix without a surface that matches
// elements in more than one surface is an `AmbiguousTarget` fault.
//
// `direct` keeps only the elements right under `prefix` (no `.` after it: model keys inside IDs
// escape their dots), and `exclude` drops the elements whose part after `prefix` starts with
// one of its entries.
export function collectPrefixItems(
  snapshot,
  prefix,
  { direct = false, exclude = [] } = {}
) {
  const { map, repeated } = normalizeSnapshotElements(snapshot);
  const surfaces = new Set();
  const matched = [];
  for (const el of map.values()) {
    const key = el.local_id.startsWith(prefix) ? el.local_id : el.id;
    if (!key.startsWith(prefix)) {
      continue;
    }
    const rest = key.slice(prefix.length);
    if (
      (direct && rest.includes('.')) ||
      exclude.some(entry => rest.startsWith(entry))
    ) {
      continue;
    }
    if (repeated.has(el.id)) {
      return {
        status: 'fault',
        code: 'DuplicateSnapshotId',
        message: `DuplicateSnapshotId: ${el.id} was recorded ${repeated.get(el.id)} times`,
        key: el.id,
        count: repeated.get(el.id),
      };
    }
    if (!prefix.includes('/') && el.surface.length > 0) {
      surfaces.add(el.surface.join('/'));
    }
    matched.push(el);
  }
  if (!prefix.includes('/') && surfaces.size > 1) {
    return {
      status: 'fault',
      code: 'AmbiguousTarget',
      message: `AmbiguousTarget: prefix "${prefix}" matches multiple surfaces (${[...surfaces].sort().join(', ')})`,
      candidates: matched.map(el => el.id).sort(),
    };
  }
  return {
    status: 'ok',
    items: matched.map(el => ({ key: el.local_id, element: el })),
  };
}
