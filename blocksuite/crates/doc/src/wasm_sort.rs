//! Index-based slice sorting to collapse `core::slice::sort` monomorphizations
//! on WebAssembly while keeping zero-overhead native sorting.

use std::cmp::Ordering;

#[cfg(any(target_family = "wasm", test))]
const STACK_LIMIT: usize = 16;

/// Sorts `slice` in ascending order with [`Ord`].
#[inline]
pub fn sort<T: Ord>(slice: &mut [T]) {
    #[cfg(target_family = "wasm")]
    {
        sort_by_index(slice, Ord::cmp);
    }
    #[cfg(not(target_family = "wasm"))]
    {
        slice.sort();
    }
}

/// Sorts `slice` in ascending order with [`Ord`].
///
/// On WebAssembly this uses the shared stable index sort so only one sort
/// implementation is instantiated.
#[inline]
pub fn sort_unstable<T: Ord>(slice: &mut [T]) {
    #[cfg(target_family = "wasm")]
    {
        sort_by_index(slice, Ord::cmp);
    }
    #[cfg(not(target_family = "wasm"))]
    {
        slice.sort_unstable();
    }
}

/// Sorts `slice` with comparator `cmp`, preserving the order of equal elements.
#[inline]
pub fn sort_by<T, F>(slice: &mut [T], cmp: F)
where
    F: FnMut(&T, &T) -> Ordering,
{
    #[cfg(target_family = "wasm")]
    {
        sort_by_index(slice, cmp);
    }
    #[cfg(not(target_family = "wasm"))]
    {
        slice.sort_by(cmp);
    }
}

/// Sorts `slice` with comparator `cmp`.
///
/// On WebAssembly this uses the shared stable index sort.
#[inline]
pub fn sort_unstable_by<T, F>(slice: &mut [T], cmp: F)
where
    F: FnMut(&T, &T) -> Ordering,
{
    #[cfg(target_family = "wasm")]
    {
        sort_by_index(slice, cmp);
    }
    #[cfg(not(target_family = "wasm"))]
    {
        slice.sort_unstable_by(cmp);
    }
}

/// Sorts `slice` by key `key`, preserving the order of equal elements.
#[inline]
pub fn sort_by_key<T, K, F>(slice: &mut [T], mut key: F)
where
    K: Ord,
    F: FnMut(&T) -> K,
{
    #[cfg(target_family = "wasm")]
    {
        sort_by_index(slice, |a, b| key(a).cmp(&key(b)));
    }
    #[cfg(not(target_family = "wasm"))]
    {
        slice.sort_by_key(|item| key(item));
    }
}

/// Sorts `slice` by key `key`.
///
/// On WebAssembly this uses the shared stable index sort.
#[inline]
pub fn sort_unstable_by_key<T, K, F>(slice: &mut [T], mut key: F)
where
    K: Ord,
    F: FnMut(&T) -> K,
{
    #[cfg(target_family = "wasm")]
    {
        sort_by_index(slice, |a, b| key(a).cmp(&key(b)));
    }
    #[cfg(not(target_family = "wasm"))]
    {
        slice.sort_unstable_by_key(|item| key(item));
    }
}

#[cfg(any(target_family = "wasm", test))]
fn sort_by_index<T, F>(slice: &mut [T], mut cmp: F)
where
    F: FnMut(&T, &T) -> Ordering,
{
    let n = slice.len();
    if n <= 1 {
        return;
    }
    if n <= STACK_LIMIT {
        let mut buf = [0usize; STACK_LIMIT];
        let order = &mut buf[..n];
        for (i, slot) in order.iter_mut().enumerate() {
            *slot = i;
        }
        sort_indices_by(order, &mut |&a, &b| cmp(&slice[a], &slice[b]));
        permute_in_place(slice, order);
    } else {
        let mut order = init_indices(n);
        sort_indices_by(&mut order, &mut |&a, &b| cmp(&slice[a], &slice[b]));
        permute_in_place(slice, &mut order);
    }
}

#[cfg(any(target_family = "wasm", test))]
#[inline(never)]
fn init_indices(len: usize) -> Vec<usize> {
    (0..len).collect()
}

#[cfg(any(target_family = "wasm", test))]
#[inline(never)]
fn sort_indices_by(order: &mut [usize], cmp: &mut dyn FnMut(&usize, &usize) -> Ordering) {
    order.sort_by(cmp);
}

#[cfg(any(target_family = "wasm", test))]
fn permute_in_place<T>(slice: &mut [T], order: &mut [usize]) {
    for i in 0..order.len() {
        let mut current = i;
        while order[current] != i {
            let next = order[current];
            slice.swap(current, next);
            order[current] = current;
            current = next;
        }
        order[current] = current;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    struct NonCloneItem {
        key: i32,
        seq: usize,
    }

    #[test]
    fn index_sort_handles_edge_cases_and_preserves_stability_for_non_clone_items() {
        let mut empty: Vec<NonCloneItem> = Vec::new();
        sort_by_index(&mut empty, |a, b| a.key.cmp(&b.key));
        assert!(empty.is_empty());

        let mut single = vec![NonCloneItem { key: 7, seq: 0 }];
        sort_by_index(&mut single, |a, b| a.key.cmp(&b.key));
        assert_eq!(single, vec![NonCloneItem { key: 7, seq: 0 }]);

        // Covers both stack (n <= 16) and heap (n > 16) paths for non-Clone items.
        for len in [7usize, STACK_LIMIT, STACK_LIMIT + 1, 32] {
            let mut items: Vec<NonCloneItem> = (0..len)
                .map(|seq| NonCloneItem {
                    key: (len - seq) as i32 % 5,
                    seq,
                })
                .collect();
            let mut expected: Vec<(i32, usize)> = items.iter().map(|it| (it.key, it.seq)).collect();
            expected.sort_by_key(|&(k, _)| k);

            sort_by_index(&mut items, |a, b| a.key.cmp(&b.key));
            let got: Vec<(i32, usize)> = items.iter().map(|it| (it.key, it.seq)).collect();
            assert_eq!(got, expected, "stability mismatch for len={len}");
        }
    }

    #[test]
    fn permute_in_place_covers_fixed_points_single_cycle_and_multi_cycle_cases() {
        let cases: &[(&[i32], &[usize], &[i32])] = &[
            (&[], &[], &[]),
            (&[42], &[0], &[42]),
            (&[10, 20, 30], &[0, 1, 2], &[10, 20, 30]),
            (&[10, 20, 30], &[2, 1, 0], &[30, 20, 10]),
            (&[10, 20, 30], &[2, 0, 1], &[30, 10, 20]),
            (&[1, 2, 3, 4, 5], &[1, 0, 3, 2, 4], &[2, 1, 4, 3, 5]),
            (&[1, 2, 3, 4, 5], &[4, 0, 1, 2, 3], &[5, 1, 2, 3, 4]),
        ];
        for &(input, perm, expected) in cases {
            let mut data = input.to_vec();
            let mut order = perm.to_vec();
            permute_in_place(&mut data, &mut order);
            assert_eq!(data, expected);
            assert_eq!(order, (0..input.len()).collect::<Vec<_>>());
        }
    }

    #[test]
    fn index_sort_matches_std_sort_by_across_stack_and_heap_lengths() {
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next_u32 = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 32) as u32
        };

        for len in [0usize, 1, 2, 3, 7, 15, 16, 17, 33, 64, 129] {
            let mut expected: Vec<(u32, usize)> =
                (0..len).map(|seq| (next_u32() % 11, seq)).collect();
            let mut actual = expected.clone();

            expected.sort_by_key(|a| a.0);
            sort_by_index(&mut actual, |a, b| a.0.cmp(&b.0));
            assert_eq!(actual, expected, "mismatch for len={len}");
        }
    }
}
