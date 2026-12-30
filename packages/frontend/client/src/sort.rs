//! Monomorphization-lean stable sorting and `BTreeMap` collection helpers.
//!
//! Rust's `slice::sort_by` and `BTreeMap::from_iter` instantiate a full `driftsort` for each
//! unique `(T, F)` or `(K, V, Iter)` type. Routing calls through one non-generic `usize` index
//! `driftsort` and loop-based `BTreeMap::insert` preserves exact stability and last-write-wins
//! semantics with zero `unsafe` code.

use std::{cmp::Ordering, collections::BTreeMap};

/// Stable in-place sort backed by a single non-generic index `driftsort`.
#[inline]
pub fn sort_slice_by<T>(slice: &mut [T], mut cmp: impl FnMut(&T, &T) -> Ordering) {
    sort_slice_by_dyn(slice, &mut cmp);
}

/// Stable in-place sort for `Ord` elements backed by the shared index `driftsort`.
#[inline]
pub fn sort_slice<T: Ord>(slice: &mut [T]) {
    sort_slice_by_dyn(slice, &mut Ord::cmp);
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

const SMALL_SORT_STACK_LEN: usize = 16;

#[inline(never)]
fn sort_slice_by_dyn<T>(slice: &mut [T], cmp: &mut dyn FnMut(&T, &T) -> Ordering) {
    let n = slice.len();
    if n <= 1 {
        return;
    }
    if n == 2 {
        if cmp(&slice[0], &slice[1]) == Ordering::Greater {
            slice.swap(0, 1);
        }
        return;
    }
    let mut stack = [0usize; SMALL_SORT_STACK_LEN];
    let mut heap;
    let order: &mut [usize] = if n <= SMALL_SORT_STACK_LEN {
        let buf = &mut stack[..n];
        sort_small_indices(buf, &mut |a, b| cmp(&slice[a], &slice[b]));
        buf
    } else {
        heap = sort_indices(n, &mut |a, b| cmp(&slice[a], &slice[b]));
        &mut heap
    };
    for i in 0..n {
        let mut cur = i;
        loop {
            let next = order[cur];
            order[cur] = cur;
            if next == i {
                break;
            }
            slice.swap(cur, next);
            cur = next;
        }
    }
}

#[inline(never)]
fn sort_small_indices(order: &mut [usize], cmp: &mut dyn FnMut(usize, usize) -> Ordering) {
    for (i, slot) in order.iter_mut().enumerate() {
        *slot = i;
    }
    for i in 1..order.len() {
        let key = order[i];
        let mut j = i;
        while j > 0 && cmp(order[j - 1], key) == Ordering::Greater {
            order[j] = order[j - 1];
            j -= 1;
        }
        order[j] = key;
    }
}

#[inline(never)]
fn sort_indices(n: usize, cmp: &mut dyn FnMut(usize, usize) -> Ordering) -> Vec<usize> {
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| cmp(a, b));
    order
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
