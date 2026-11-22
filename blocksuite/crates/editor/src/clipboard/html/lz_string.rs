const URI_ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+-$";

/// Maps each URI-component byte to its bit-reversed 6-bit value (`0..64`), or `0xFF` if invalid.
const URI_DECODE_REV6: [u8; 256] = {
    let mut table = [0xFFu8; 256];
    let mut i = 0;
    while i < URI_ALPHABET.len() {
        table[URI_ALPHABET[i] as usize] = ((i as u8) & 0x3f).reverse_bits() >> 2;
        i += 1;
    }
    table
};

struct Width {
    bits: usize,
    left: usize,
}

impl Width {
    fn consume(&mut self) {
        self.left -= 1;
        if self.left == 0 {
            self.left = 1 << self.bits;
            self.bits += 1;
        }
    }
}

struct LiteralTable {
    ascii: [u32; 128],
    // Open-addressed table for `u >= 128`. `code == 0` marks an empty slot.
    extra: Vec<(u16, u32)>,
    extra_len: usize,
}

impl LiteralTable {
    fn new() -> Self {
        Self {
            ascii: [0; 128],
            extra: Vec::new(),
            extra_len: 0,
        }
    }

    #[inline(always)]
    fn get_or_insert(&mut self, unit: u16, next: &mut u32) -> (u32, bool) {
        if unit < 128 {
            let slot = &mut self.ascii[unit as usize];
            if *slot != 0 {
                return (*slot, false);
            }
            let code = *next;
            *next += 1;
            *slot = code;
            return (code, true);
        }
        self.get_or_insert_non_ascii(unit, next)
    }

    #[cold]
    fn get_or_insert_non_ascii(&mut self, unit: u16, next: &mut u32) -> (u32, bool) {
        if self.extra.is_empty() {
            self.extra.resize(64, (0, 0));
        } else if (self.extra_len + 1) * 10 >= self.extra.len() * 7 {
            let new_cap = self.extra.len() * 2;
            let mut grown = vec![(0u16, 0u32); new_cap];
            let mask = new_cap - 1;
            for &(k, v) in &self.extra {
                if v == 0 {
                    continue;
                }
                let mut idx = (k as usize).wrapping_mul(0x9e37) & mask;
                while grown[idx].1 != 0 {
                    idx = (idx + 1) & mask;
                }
                grown[idx] = (k, v);
            }
            self.extra = grown;
        }
        let mask = self.extra.len() - 1;
        let mut idx = (unit as usize).wrapping_mul(0x9e37) & mask;
        loop {
            let (k, v) = self.extra[idx];
            if v == 0 {
                let code = *next;
                *next += 1;
                self.extra[idx] = (unit, code);
                self.extra_len += 1;
                return (code, true);
            }
            if k == unit {
                return (v, false);
            }
            idx = (idx + 1) & mask;
        }
    }
}

trait CodeDict {
    fn probe(&self, previous: u32, unit: u16) -> Result<u32, usize>;
    fn insert_at(&mut self, idx: usize, previous: u32, unit: u16, code: u32);
}

#[inline(always)]
fn hash_code_pair(previous: u32, unit: u16, shift: u32) -> usize {
    let key = (u64::from(previous) << 16) | u64::from(unit);
    (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> shift) as usize
}

/// Compact 8-byte/slot open-addressed dictionary for inputs with `< 2^24` codes.
/// Layout: `[previous: 24b | unit: 16b | code: 24b]`. `previous >= 3` makes `0` an empty sentinel.
struct PackedCodeTable {
    slots: Vec<u64>,
    len: usize,
    threshold: usize,
    shift: u32,
}

impl PackedCodeTable {
    const CODE_MASK: u64 = 0x00ff_ffff;
    const KEY_MASK: u64 = !Self::CODE_MASK;

    fn with_capacity(initial_cap: usize) -> Self {
        let cap = initial_cap.max(64).next_power_of_two();
        Self {
            slots: vec![0; cap],
            len: 0,
            threshold: (cap * 7) / 10,
            shift: 64 - cap.trailing_zeros(),
        }
    }

    #[cold]
    fn grow(&mut self) {
        let new_cap = self.slots.len() * 2;
        let new_shift = self.shift - 1;
        let mask = new_cap - 1;
        let mut grown = vec![0u64; new_cap];
        for &slot in &self.slots {
            if slot == 0 {
                continue;
            }
            let key = slot >> 24;
            let mut idx = (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> new_shift) as usize;
            while grown[idx] != 0 {
                idx = (idx + 1) & mask;
            }
            grown[idx] = slot;
        }
        self.slots = grown;
        self.shift = new_shift;
        self.threshold = (new_cap * 7) / 10;
    }
}

impl CodeDict for PackedCodeTable {
    #[inline(always)]
    fn probe(&self, previous: u32, unit: u16) -> Result<u32, usize> {
        let key_bits = (u64::from(previous) << 40) | (u64::from(unit) << 24);
        let mask = self.slots.len() - 1;
        let mut idx = hash_code_pair(previous, unit, self.shift);
        loop {
            let slot = self.slots[idx];
            if (slot & Self::KEY_MASK) == key_bits {
                return Ok((slot & Self::CODE_MASK) as u32);
            }
            if slot == 0 {
                return Err(idx);
            }
            idx = (idx + 1) & mask;
        }
    }

    #[inline(always)]
    fn insert_at(&mut self, idx: usize, previous: u32, unit: u16, code: u32) {
        let key_bits = (u64::from(previous) << 40) | (u64::from(unit) << 24);
        self.slots[idx] = key_bits | u64::from(code);
        self.len += 1;
        if self.len >= self.threshold {
            self.grow();
        }
    }
}

#[derive(Clone, Copy)]
struct WideCodeSlot {
    key: u64,
    code: u32,
}

struct WideCodeTable {
    slots: Vec<WideCodeSlot>,
    len: usize,
    threshold: usize,
    shift: u32,
}

impl WideCodeTable {
    fn with_capacity(initial_cap: usize) -> Self {
        let cap = initial_cap.max(64).next_power_of_two();
        Self {
            slots: vec![WideCodeSlot { key: 0, code: 0 }; cap],
            len: 0,
            threshold: (cap * 7) / 10,
            shift: 64 - cap.trailing_zeros(),
        }
    }

    #[cold]
    fn grow(&mut self) {
        let new_cap = self.slots.len() * 2;
        let new_shift = self.shift - 1;
        let mask = new_cap - 1;
        let mut grown = vec![WideCodeSlot { key: 0, code: 0 }; new_cap];
        for &slot in &self.slots {
            if slot.key == 0 {
                continue;
            }
            let mut idx = (slot.key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> new_shift) as usize;
            while grown[idx].key != 0 {
                idx = (idx + 1) & mask;
            }
            grown[idx] = slot;
        }
        self.slots = grown;
        self.shift = new_shift;
        self.threshold = (new_cap * 7) / 10;
    }
}

impl CodeDict for WideCodeTable {
    #[inline(always)]
    fn probe(&self, previous: u32, unit: u16) -> Result<u32, usize> {
        let key = (u64::from(previous) << 16) | u64::from(unit);
        let mask = self.slots.len() - 1;
        let mut idx = hash_code_pair(previous, unit, self.shift);
        loop {
            let slot = self.slots[idx];
            if slot.key == key {
                return Ok(slot.code);
            }
            if slot.key == 0 {
                return Err(idx);
            }
            idx = (idx + 1) & mask;
        }
    }

    #[inline(always)]
    fn insert_at(&mut self, idx: usize, previous: u32, unit: u16, code: u32) {
        let key = (u64::from(previous) << 16) | u64::from(unit);
        self.slots[idx] = WideCodeSlot { key, code };
        self.len += 1;
        if self.len >= self.threshold {
            self.grow();
        }
    }
}

fn encode_utf16_units(
    units: impl Iterator<Item = u16>,
    len_hint: usize,
    mut codes: impl CodeDict,
) -> String {
    let mut out = String::with_capacity((len_hint / 8).clamp(16, 65536));
    let mut bit_buf = 0u64;
    let mut used = 0u32;
    let mut write = |count: usize, code: usize| {
        let count = count as u32;
        let rev = (code as u32).reverse_bits().wrapping_shr(32 - count);
        bit_buf = (bit_buf << count) | u64::from(rev);
        used += count;
        while used >= 6 {
            used -= 6;
            out.push(URI_ALPHABET[((bit_buf >> used) & 0x3f) as usize] as char);
        }
    };
    let mut width = Width { bits: 2, left: 2 };
    let mut literals = LiteralTable::new();
    let mut next = 3u32;
    let mut last: Option<u32> = None;
    // A newly created literal cannot match any prior phrase, so it is always emitted on the next step or at EOF.
    let mut pending_fresh: Option<(u32, u16)> = None;
    let mut emit = |code: u32, width: &mut Width, pending_fresh: &mut Option<(u32, u16)>| {
        if let Some((fresh_code, unit)) = *pending_fresh
            && fresh_code == code
        {
            *pending_fresh = None;
            let wide = unit > 255;
            write(width.bits, usize::from(wide));
            write(if wide { 16 } else { 8 }, unit as usize);
            width.consume();
        } else {
            write(width.bits, code as usize);
        }
        width.consume();
    };
    for u in units {
        let (literal, is_fresh) = literals.get_or_insert(u, &mut next);
        let Some(previous) = last else {
            last = Some(literal);
            if is_fresh {
                pending_fresh = Some((literal, u));
            }
            continue;
        };
        match codes.probe(previous, u) {
            Ok(code) => {
                last = Some(code);
            }
            Err(slot_idx) => {
                emit(previous, &mut width, &mut pending_fresh);
                codes.insert_at(slot_idx, previous, u, next);
                next += 1;
                last = Some(literal);
                if is_fresh {
                    pending_fresh = Some((literal, u));
                }
            }
        }
    }
    if let Some(code) = last {
        emit(code, &mut width, &mut pending_fresh);
    }
    write(width.bits, 2);
    write(6, 0);
    out
}

fn encode_with_dict(s: &str, codes: impl CodeDict) -> String {
    if s.is_ascii() {
        encode_utf16_units(s.bytes().map(u16::from), s.len(), codes)
    } else {
        encode_utf16_units(s.encode_utf16(), s.len(), codes)
    }
}

/// LZ-String's URI component format uses UTF-16 symbols and writes code bits
/// least-significant first into six-bit, most-significant-first characters.
pub fn encode_html_snapshot(s: &str) -> String {
    if s.is_empty() {
        return "Q".to_owned();
    }
    let init_cap = (s.len() / 16).clamp(64, 65536);
    if s.len() <= 16_000_000 {
        encode_with_dict(s, PackedCodeTable::with_capacity(init_cap))
    } else {
        encode_with_dict(s, WideCodeTable::with_capacity(init_cap))
    }
}

struct BitReader<'a> {
    bytes: &'a [u8],
    pos: usize,
    buf: u64,
    bits: u32,
}

impl<'a> BitReader<'a> {
    #[inline(always)]
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
            buf: 0,
            bits: 0,
        }
    }

    #[inline(always)]
    fn read(&mut self, count: u32) -> Option<usize> {
        if count > 30 {
            return None;
        }
        // Pull at most one byte per step so early `code == 2` never touches trailing bytes.
        while self.bits < count {
            let &b = self.bytes.get(self.pos)?;
            self.pos += 1;
            let rev = URI_DECODE_REV6[usize::from(b)];
            if rev == 0xFF {
                return None;
            }
            self.buf |= u64::from(rev) << self.bits;
            self.bits += 6;
        }
        let val = (self.buf & ((1u64 << count) - 1)) as usize;
        self.buf >>= count;
        self.bits -= count;
        Some(val)
    }
}

pub fn decode_html_snapshot(s: &str) -> Option<String> {
    let mut reader = BitReader::new(s);
    let first = match reader.read(2)? {
        0 => reader.read(8)?,
        1 => reader.read(16)?,
        2 => return Some(String::new()),
        _ => return None,
    };
    let cap = s.len().clamp(16, 65536);
    let mut out = Vec::with_capacity(cap);
    out.push(first as u16);
    let mut dict: Vec<(u32, u32)> = Vec::with_capacity(cap);
    dict.extend_from_slice(&[(0, 0), (0, 0), (0, 0), (0, 1)]);
    let mut previous: (u32, u32) = (0, 1);
    let mut width = Width { bits: 3, left: 4 };
    loop {
        let start = out.len();
        let code = reader.read(u32::try_from(width.bits).ok()?)?;
        if code == 2 {
            return String::from_utf16(&out).ok();
        }
        let entry = if code < 2 {
            if start >= 16 * 1024 * 1024 {
                return None;
            }
            out.push(reader.read(if code == 0 { 8 } else { 16 })? as u16);
            let start_u32 = start as u32;
            dict.push((start_u32, 1));
            width.consume();
            (start_u32, 1)
        } else {
            let special = code == dict.len();
            let (pos_u32, len_u32) = if special { previous } else { *dict.get(code)? };
            let (pos, len) = (pos_u32 as usize, len_u32 as usize);
            if len == 0 || start.checked_add(len + 1)? > 16 * 1024 * 1024 {
                return None;
            }
            out.extend_from_within(pos..pos + len);
            if special {
                out.push(out[pos]);
            }
            (start as u32, (out.len() - start) as u32)
        };
        dict.push((previous.0, previous.1 + 1));
        width.consume();
        previous = entry;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn uri_snapshot_matches_lz_string_javascript() {
        let input = "LinkedPage 中文 🪶";
        let golden = "DISwdg1gpgJgCgQwOZQASFo5Q4aasHwbg2vaA";
        assert_eq!(encode_html_snapshot(input), golden);
        assert_eq!(decode_html_snapshot(golden).as_deref(), Some(input));
    }

    fn encode_html_snapshot_reference(s: &str) -> String {
        let mut out = String::new();
        let mut pending = 0u8;
        let mut used = 0;
        let mut write = |count: usize, mut code: usize| {
            for _ in 0..count {
                pending = (pending << 1) | (code as u8 & 1);
                code >>= 1;
                used += 1;
                if used == 6 {
                    out.push(URI_ALPHABET[pending as usize] as char);
                    used = 0;
                    pending = 0;
                }
            }
        };
        let mut width = Width { bits: 2, left: 2 };
        let mut literals = BTreeMap::new();
        let mut codes = BTreeMap::new();
        let mut fresh = BTreeMap::new();
        let mut next = 3usize;
        let mut last = None;
        let mut emit = |code, width: &mut Width, fresh: &mut BTreeMap<usize, u16>| {
            if let Some(unit) = fresh.remove(&code) {
                let wide = unit > 255;
                write(width.bits, usize::from(wide));
                write(if wide { 16 } else { 8 }, unit as usize);
                width.consume();
            } else {
                write(width.bits, code);
            }
            width.consume();
        };
        for u in s.encode_utf16() {
            let literal = *literals.entry(u).or_insert_with(|| {
                let code = next;
                next += 1;
                fresh.insert(code, u);
                code
            });
            let Some(previous) = last else {
                last = Some(literal);
                continue;
            };
            if let Some(&code) = codes.get(&(previous, u)) {
                last = Some(code);
                continue;
            }
            emit(previous, &mut width, &mut fresh);
            codes.insert((previous, u), next);
            next += 1;
            last = Some(literal);
        }
        if let Some(code) = last {
            emit(code, &mut width, &mut fresh);
        }
        write(width.bits, 2);
        write(6, 0);
        out
    }

    fn decode_html_snapshot_reference(s: &str) -> Option<String> {
        let mut bits = s
            .bytes()
            .map(|b| URI_ALPHABET.iter().position(|v| *v == b))
            .flat_map(|v| (0..6).rev().map(move |n| v.map(|v| v >> n & 1)));
        let mut read = |count| -> Option<usize> {
            let mut value = 0;
            for bit in 0..count {
                value |= bits.next()?? << bit;
            }
            Some(value)
        };
        let first = match read(2)? {
            0 => read(8)?,
            1 => read(16)?,
            2 => return Some(String::new()),
            _ => return None,
        };
        let mut out = vec![first as u16];
        let mut dict = vec![(0, 0); 3];
        dict.push((0, 1));
        let mut previous = (0, 1);
        let mut width = Width { bits: 3, left: 4 };
        loop {
            let start = out.len();
            let code = read(width.bits)?;
            if code == 2 {
                return String::from_utf16(&out).ok();
            }
            let entry = if code < 2 {
                out.push(read(if code == 0 { 8 } else { 16 })? as u16);
                dict.push((start, 1));
                width.consume();
                (start, 1)
            } else {
                let special = code == dict.len();
                let (pos, len) = if special { previous } else { *dict.get(code)? };
                if len == 0 || start.checked_add(len + 1)? > 16 * 1024 * 1024 {
                    return None;
                }
                out.extend_from_within(pos..pos + len);
                if special {
                    out.push(out[pos]);
                }
                (start, out.len() - start)
            };
            dict.push((previous.0, previous.1 + 1));
            width.consume();
            previous = entry;
        }
    }

    #[test]
    fn encode_html_snapshot_matches_reference_wire_and_roundtrips() {
        let repetitive = "The quick brown fox jumps over the lazy dog. 0123456789 ".repeat(1200);
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut mixed_entropy = String::with_capacity(4096);
        let non_ascii = ['é', 'ü', '中', '文', 'α', '€', '🪶', '😀'];
        for i in 0..4096 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            if i % 17 == 0 {
                mixed_entropy.push(non_ascii[((state >> 32) as usize) % non_ascii.len()]);
            } else {
                let b = (0x20 + ((state >> 32) as u8 % 95)) as char;
                mixed_entropy.push(b);
            }
        }
        for sample in [
            "",
            "a",
            "aa",
            "ab",
            "ababababa",
            "éüñ©",
            "LinkedPage 中文 🪶",
            r#"{"BLOCKSUITE/SNAPSHOT":"{\"type\":\"slice\",\"content\":[]}"}"#,
            repetitive.as_str(),
            mixed_entropy.as_str(),
        ] {
            let expected = encode_html_snapshot_reference(sample);
            let actual = encode_html_snapshot(sample);
            assert_eq!(actual, expected, "wire mismatch for len={}", sample.len());
            assert_eq!(decode_html_snapshot(&actual).as_deref(), Some(sample));
        }
    }

    #[test]
    fn wide_code_table_matches_reference_wire() {
        let sample = "LinkedPage 中文 🪶 {\"type\":\"slice\",\"content\":[]} ".repeat(8);
        assert_eq!(
            encode_with_dict(&sample, WideCodeTable::with_capacity(64)),
            encode_html_snapshot_reference(&sample)
        );
    }

    #[test]
    fn decode_html_snapshot_matches_reference_on_boundaries_and_large_inputs() {
        let short_encoded = encode_html_snapshot("LinkedPage 中文 🪶");
        let mut cases: Vec<String> = vec![
            String::new(),
            "Q".into(),
            "Q!".into(),
            "Q中".into(),
            "$".into(),
            "$A".into(),
            "!".into(),
            "A!B".into(),
            "DISwdg1gpgJgCgQwOZQASFo5Q4aasHwbg2vaA!".into(),
            "DISwdg1gpgJgCgQwOZQASFo5Q4aasHwbg2vaA中".into(),
            "é".into(),
            "🪶".into(),
        ];
        for prefix_len in 0..=short_encoded.len() {
            cases.push(short_encoded[..prefix_len].to_owned());
        }
        let mut mutated = short_encoded.clone();
        mutated.pop();
        mutated.push('$');
        cases.push(mutated);

        let emoji_cjk = "🪶😀🇨🇳👨‍👩‍👧‍👦中文日本語한국어éüñ©".repeat(200);
        cases.push(encode_html_snapshot(&emoji_cjk));

        let mut state: u64 = 0x517c_c1b7_2722_0a95;
        let mut large_dict_src = String::with_capacity(64 * 1024);
        for _ in 0..(64 * 1024) {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            large_dict_src.push((0x20 + ((state >> 32) as u8 % 95)) as char);
        }
        let large_dict_enc = encode_html_snapshot(&large_dict_src);
        assert_eq!(
            decode_html_snapshot(&large_dict_enc).as_deref(),
            Some(large_dict_src.as_str())
        );
        cases.push(large_dict_enc);

        let html_100kb = concat!(
            r#"<div data-blocksuite-snapshot="">"#,
            r#"<p>BlockSuite <strong>clipboard</strong> <em>snapshot</em> 中文 🪶</p>"#,
            r#"<ul><li>Item 1</li><li>Item 2</li></ul>"#,
            r#"<table><tr><td>Cell A</td><td>Cell B</td></tr></table></div>"#,
        )
        .repeat(600);
        assert!(html_100kb.len() > 100 * 1024);
        let html_enc = encode_html_snapshot(&html_100kb);
        assert_eq!(
            decode_html_snapshot(&html_enc).as_deref(),
            Some(html_100kb.as_str())
        );
        cases.push(html_enc);

        for case in &cases {
            assert_eq!(
                decode_html_snapshot(case),
                decode_html_snapshot_reference(case),
                "decode mismatch for case len={}",
                case.len()
            );
        }
    }
}
