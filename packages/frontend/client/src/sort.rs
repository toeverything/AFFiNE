//! Monomorphization-lean stable sorting and `BTreeMap` collection helpers.
//!
//! Native targets use zero-allocation `slice::sort` / `slice::sort_by` directly, while
//! WebAssembly routes through `blocksuite_playground_doc::wasm_sort`'s shared index sort
//! to avoid per-type `driftsort` monomorphization bloat.

use std::{cmp::Ordering, collections::BTreeMap};

/// Stable in-place sort (zero-alloc on native, shared index sort on `wasm32`).
#[inline]
pub fn sort_slice_by<T>(slice: &mut [T], cmp: impl FnMut(&T, &T) -> Ordering) {
    blocksuite_playground_doc::wasm_sort::sort_by(slice, cmp);
}

/// Stable in-place sort for `Ord` elements (zero-alloc on native, shared index sort on `wasm32`).
#[inline]
pub fn sort_slice<T: Ord>(slice: &mut [T]) {
    blocksuite_playground_doc::wasm_sort::sort(slice);
}

/// Collect `(K, V)` pairs into a `BTreeMap` via `insert`, avoiding `BTreeMap::from_iter`'s
/// per-iterator `driftsort` instantiation.
///
/// For duplicate equivalent keys, values are last-write-wins while the first-inserted key
/// instance is retained (matching `BTreeMap::insert`, whereas `BTreeMap::from_iter` may
/// retain a later equivalent key).
#[inline]
pub fn collect_btree_map<K: Ord, V>(iter: impl IntoIterator<Item = (K, V)>) -> BTreeMap<K, V> {
    let mut map = BTreeMap::new();
    for (k, v) in iter {
        map.insert(k, v);
    }
    map
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{collect_btree_map, sort_slice, sort_slice_by};

    #[test]
    fn sort_slice_by_preserves_stability_and_matches_std_sort() {
        let cases: &[(&str, &[(i32, usize)])] = &[
            ("empty", &[]),
            ("single", &[(4, 0)]),
            ("two sorted", &[(1, 0), (2, 1)]),
            ("two equal", &[(3, 0), (3, 1)]),
            ("two reversed", &[(5, 0), (2, 1)]),
            ("three cycle", &[(3, 0), (1, 1), (2, 2)]),
            ("all equal", &[(7, 0), (7, 1), (7, 2), (7, 3), (7, 4)]),
            (
                "duplicates across cycles",
                &[
                    (3, 0),
                    (1, 1),
                    (2, 2),
                    (3, 3),
                    (1, 4),
                    (2, 5),
                    (0, 6),
                    (3, 7),
                    (1, 8),
                ],
            ),
            (
                "reverse with ties",
                &[(5, 0), (5, 1), (4, 2), (3, 3), (3, 4), (2, 5), (1, 6)],
            ),
        ];

        for &(label, input) in cases {
            let mut actual = input.to_vec();
            let mut expected = input.to_vec();
            sort_slice_by(&mut actual, |a, b| a.0.cmp(&b.0));
            expected.sort_by_key(|a| a.0);
            assert_eq!(actual, expected, "{label}: sort_slice_by diverged");
        }

        // Larger pseudo-random input with heavy key collisions.
        let mut state = 0x1234_5678_9abc_def0u64;
        let large: Vec<(u32, usize)> = (0..257)
            .map(|idx| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                (((state >> 32) as u32) % 17, idx)
            })
            .collect();
        let mut actual = large.clone();
        let mut expected = large;
        sort_slice_by(&mut actual, |a, b| a.0.cmp(&b.0));
        expected.sort_by_key(|a| a.0);
        assert_eq!(actual, expected, "large collision case diverged");

        let mut ord_actual = vec!["delta", "alpha", "charlie", "bravo", "alpha"];
        let mut ord_expected = ord_actual.clone();
        sort_slice(&mut ord_actual);
        ord_expected.sort();
        assert_eq!(ord_actual, ord_expected);

        // Exhaustive stability parity across the stack/heap boundary (n = 0..=20, including 15/16/17).
        for n in 0..=20 {
            let mut seed = 0x9e37_79b9_7f4a_7c15u64 ^ (n as u64);
            let random_with_ties: Vec<(u32, usize)> = (0..n)
                .map(|idx| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    (((seed >> 32) as u32) % 5, idx)
                })
                .collect();
            let reversed_with_ties: Vec<(usize, usize)> =
                (0..n).map(|idx| ((n - idx) / 3, idx)).collect();

            let mut actual = random_with_ties.clone();
            let mut expected = random_with_ties;
            sort_slice_by(&mut actual, |a, b| a.0.cmp(&b.0));
            expected.sort_by_key(|a| a.0);
            assert_eq!(actual, expected, "n={n}: random stability diverged");

            let mut actual = reversed_with_ties.clone();
            let mut expected = reversed_with_ties;
            sort_slice_by(&mut actual, |a, b| a.0.cmp(&b.0));
            expected.sort_by_key(|a| a.0);
            assert_eq!(actual, expected, "n={n}: reversed stability diverged");
        }
    }

    #[test]
    fn collect_btree_map_matches_from_iter_last_write_wins() {
        let pairs = [
            ("b", 1),
            ("a", 2),
            ("c", 3),
            ("b", 4),
            ("a", 5),
            ("d", 6),
            ("b", 7),
        ];
        let actual = collect_btree_map(pairs);
        let expected: BTreeMap<_, _> = pairs.into_iter().collect();
        assert_eq!(actual, expected);

        #[derive(Debug)]
        struct TaggedKey {
            id: u32,
            tag: &'static str,
        }
        impl PartialEq for TaggedKey {
            fn eq(&self, other: &Self) -> bool {
                self.id == other.id
            }
        }
        impl Eq for TaggedKey {}
        impl PartialOrd for TaggedKey {
            fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Ord for TaggedKey {
            fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                self.id.cmp(&other.id)
            }
        }

        let tagged = collect_btree_map([
            (
                TaggedKey {
                    id: 1,
                    tag: "first",
                },
                10,
            ),
            (TaggedKey { id: 2, tag: "only" }, 20),
            (
                TaggedKey {
                    id: 1,
                    tag: "second",
                },
                30,
            ),
        ]);
        let (retained_key, retained_val) = tagged
            .get_key_value(&TaggedKey {
                id: 1,
                tag: "probe",
            })
            .expect("key 1 must exist");
        assert_eq!(retained_key.tag, "first");
        assert_eq!(*retained_val, 30);
    }
}
