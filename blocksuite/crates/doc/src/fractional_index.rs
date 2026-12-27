//! Exact `fractional-indexing@3.2.0` (base-62) key generation compatible with BlockSuite.
//!
//! Integer keys start with a head character encoding their digit count:
//! - `'a'`..=`'z'` have `1..=26` base-62 digits (`"a0"`..`"a9"`, `"aA"`..`"az"`, `"b00"`..`"bzz"`).
//! - `'Z'`..=`'A'` have `1..=26` negative base-62 digits (`"Zz"`..`"Z0"`, `"Yzz"`..`"Y00"`).
//! Note that `"b0"` is invalid because `'b'` requires 2 integer digits (`"b00"`..`"bzz"`).

const BASE_62_DIGITS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const SMALLEST_INTEGER: &str = "A00000000000000000000000000";
const INTEGER_ZERO: &str = "a0";
const LAST_BASE_62_DIGIT: u8 = b'z';

fn digit_index(ch: u8) -> Option<usize> {
    BASE_62_DIGITS.iter().position(|&b| b == ch)
}

fn integer_length(head: u8) -> Result<usize, String> {
    if head.is_ascii_lowercase() {
        Ok((head - b'a') as usize + 2)
    } else if head.is_ascii_uppercase() {
        Ok((b'Z' - head) as usize + 2)
    } else {
        Err(format!("invalid order key head: {:?}", head as char))
    }
}

fn validate_integer(int: &str) -> Result<(), String> {
    let bytes = int.as_bytes();
    if bytes.is_empty() {
        return Err("empty integer part".into());
    }
    let expected = integer_length(bytes[0])?;
    if bytes.len() != expected {
        return Err(format!("invalid integer part of order key: {int}"));
    }
    for &b in &bytes[1..] {
        if digit_index(b).is_none() {
            return Err(format!("invalid base-62 digit in order key: {int}"));
        }
    }
    Ok(())
}

fn get_integer_part(key: &str) -> Result<&str, String> {
    let bytes = key.as_bytes();
    if bytes.is_empty() {
        return Err("empty order key".into());
    }
    let len = integer_length(bytes[0])?;
    if len > bytes.len() {
        return Err(format!("invalid order key: {key}"));
    }
    let int = &key[..len];
    validate_integer(int)?;
    Ok(int)
}

/// Validate that `key` is a legal `fractional-indexing@3.2.0` base-62 order key.
pub fn validate_order_key(key: &str) -> Result<(), String> {
    if key == SMALLEST_INTEGER {
        return Err(format!("invalid order key: {key}"));
    }
    let int = get_integer_part(key)?;
    let frac = &key[int.len()..];
    for &b in frac.as_bytes() {
        if digit_index(b).is_none() {
            return Err(format!("invalid fractional digit in order key: {key}"));
        }
    }
    if frac.ends_with(BASE_62_DIGITS[0] as char) {
        return Err(format!("invalid order key trailing zero: {key}"));
    }
    Ok(())
}

fn increment_integer(x: &str) -> Result<Option<String>, String> {
    validate_integer(x)?;
    let mut key = x.as_bytes().to_vec();
    let head = key[0];
    let mut carry = true;
    for d in key[1..].iter_mut().rev() {
        let idx = digit_index(*d).ok_or_else(|| invalid_digit(x))? + 1;
        if idx == BASE_62_DIGITS.len() {
            *d = BASE_62_DIGITS[0];
        } else {
            *d = BASE_62_DIGITS[idx];
            carry = false;
            break;
        }
    }
    if carry {
        if head == b'Z' {
            return Ok(Some(INTEGER_ZERO.to_string()));
        }
        if head == b'z' {
            return Ok(None);
        }
        key[0] = head + 1;
        if key[0] > b'a' {
            key.push(BASE_62_DIGITS[0]);
        } else {
            key.pop();
        }
    }
    into_key(key).map(Some)
}

fn decrement_integer(x: &str) -> Result<Option<String>, String> {
    validate_integer(x)?;
    let mut key = x.as_bytes().to_vec();
    let head = key[0];
    let mut borrow = true;
    for d in key[1..].iter_mut().rev() {
        let idx = digit_index(*d).ok_or_else(|| invalid_digit(x))?;
        if idx == 0 {
            *d = LAST_BASE_62_DIGIT;
        } else {
            *d = BASE_62_DIGITS[idx - 1];
            borrow = false;
            break;
        }
    }
    if borrow {
        if head == b'a' {
            return into_key(vec![b'Z', LAST_BASE_62_DIGIT]).map(Some);
        }
        if head == b'A' {
            return Ok(None);
        }
        key[0] = head - 1;
        if key[0] < b'Z' {
            key.push(LAST_BASE_62_DIGIT);
        } else {
            key.pop();
        }
    }
    into_key(key).map(Some)
}

fn invalid_digit(key: &str) -> String {
    format!("invalid base-62 digit in order key: {key}")
}

fn into_key(bytes: Vec<u8>) -> Result<String, String> {
    String::from_utf8(bytes).map_err(|err| err.to_string())
}

fn midpoint(a: &str, b: Option<&str>) -> Result<String, String> {
    let zero = BASE_62_DIGITS[0];
    if let Some(b) = b
        && a >= b
    {
        return Err(format!("{a} >= {b}"));
    }
    if a.ends_with(zero as char) || b.is_some_and(|b| b.ends_with(zero as char)) {
        return Err("trailing zero in midpoint".into());
    }
    if let Some(b) = b {
        let a_bytes = a.as_bytes();
        let b_bytes = b.as_bytes();
        let mut n = 0;
        while n < b_bytes.len() && a_bytes.get(n).copied().unwrap_or(zero) == b_bytes[n] {
            n += 1;
        }
        if n > 0 {
            let sub_a = if n < a.len() { &a[n..] } else { "" };
            return Ok(format!("{}{}", &b[..n], midpoint(sub_a, Some(&b[n..]))?));
        }
    }
    let digit_a = a
        .as_bytes()
        .first()
        .map_or(0, |&c| digit_index(c).unwrap_or(0));
    let digit_b = b
        .and_then(|s| s.as_bytes().first())
        .map_or(BASE_62_DIGITS.len(), |&c| digit_index(c).unwrap_or(0));
    if digit_b - digit_a > 1 {
        let mid = ((digit_a + digit_b) as f64 * 0.5).round() as usize;
        return Ok((BASE_62_DIGITS[mid] as char).to_string());
    }
    if let Some(b) = b
        && b.len() > 1
    {
        return Ok(b[..1].to_string());
    }
    let sub_a = if a.len() > 1 { &a[1..] } else { "" };
    Ok(format!(
        "{}{}",
        BASE_62_DIGITS[digit_a] as char,
        midpoint(sub_a, None)?
    ))
}

/// Generate a valid `fractional-indexing@3.2.0` base-62 key strictly between `a` and `b`.
pub fn generate_key_between(a: Option<&str>, b: Option<&str>) -> Result<String, String> {
    if let Some(a) = a {
        validate_order_key(a)?;
    }
    if let Some(b) = b {
        validate_order_key(b)?;
    }
    if let (Some(a), Some(b)) = (a, b)
        && a >= b
    {
        return Err(format!("{a} >= {b}"));
    }
    match (a, b) {
        (None, None) => Ok(INTEGER_ZERO.to_string()),
        (None, Some(b)) => {
            let ib = get_integer_part(b)?;
            let fb = &b[ib.len()..];
            if ib == SMALLEST_INTEGER {
                return Ok(format!("{ib}{}", midpoint("", Some(fb))?));
            }
            if ib < b {
                return Ok(ib.to_string());
            }
            decrement_integer(ib)?.ok_or_else(|| "cannot decrement smallest integer".to_string())
        }
        (Some(a), None) => {
            let ia = get_integer_part(a)?;
            let fa = &a[ia.len()..];
            match increment_integer(ia)? {
                Some(i) => Ok(i),
                None => Ok(format!("{ia}{}", midpoint(fa, None)?)),
            }
        }
        (Some(a), Some(b)) => {
            let ia = get_integer_part(a)?;
            let fa = &a[ia.len()..];
            let ib = get_integer_part(b)?;
            let fb = &b[ib.len()..];
            if ia == ib {
                return Ok(format!("{ia}{}", midpoint(fa, Some(fb))?));
            }
            let i = increment_integer(ia)?
                .ok_or_else(|| "cannot increment largest integer".to_string())?;
            if i.as_str() < b {
                Ok(i)
            } else {
                Ok(format!("{ia}{}", midpoint(fa, None)?))
            }
        }
    }
}

/// Generate `n` valid `fractional-indexing@3.2.0` keys strictly between `a` and `b` in
/// ascending lexicographic order, matching BlockSuite's `generateNKeysBetween`.
pub fn generate_n_keys_between(
    a: Option<&str>,
    b: Option<&str>,
    n: usize,
) -> Result<Vec<String>, String> {
    if n == 0 {
        return Ok(Vec::new());
    }
    if n == 1 {
        return Ok(vec![generate_key_between(a, b)?]);
    }
    if b.is_none() {
        let mut c = generate_key_between(a, None)?;
        let mut out = Vec::with_capacity(n);
        out.push(c.clone());
        for _ in 0..(n - 1) {
            c = generate_key_between(Some(&c), None)?;
            out.push(c.clone());
        }
        return Ok(out);
    }
    if a.is_none() {
        let mut c = generate_key_between(None, b)?;
        let mut out = Vec::with_capacity(n);
        out.push(c.clone());
        for _ in 0..(n - 1) {
            c = generate_key_between(None, Some(&c))?;
            out.push(c.clone());
        }
        out.reverse();
        return Ok(out);
    }
    let mid = n / 2;
    let c = generate_key_between(a, b)?;
    let mut out = generate_n_keys_between(a, Some(&c), mid)?;
    out.push(c.clone());
    out.extend(generate_n_keys_between(Some(&c), b, n - mid - 1)?);
    Ok(out)
}

const NON_ZERO_BASE_62_DIGITS: &[u8] =
    b"123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// Generate a valid `fractional-indexing@3.2.0` key strictly between `a` and `b` with a
/// deterministic per-client jitter suffix (`0` + 8 non-zero base-62 digits), matching
/// BlockSuite's `generateFractionalIndexingKeyBetween` so concurrent peers inserting at the
/// exact same slot never collide on identical keys.
pub fn generate_jittered_key_between(
    a: Option<&str>,
    b: Option<&str>,
    client_id: u64,
    counter: u64,
) -> Result<String, String> {
    let mut state = client_id
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(counter.wrapping_mul(0xBF58_476D_1CE4_E5B9))
        ^ 0x94D0_49BB_1331_11EB;
    let mut suffix = String::with_capacity(9);
    suffix.push('0');
    for _ in 0..8 {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let idx = (z as usize) % NON_ZERO_BASE_62_DIGITS.len();
        suffix.push(NON_ZERO_BASE_62_DIGITS[idx] as char);
    }

    let mut key = generate_key_between(a, b)?;
    if let Some(b_str) = b {
        while format!("{key}{suffix}").as_str() >= b_str {
            key = generate_key_between(Some(&key), Some(b_str))?;
        }
    }
    key.push_str(&suffix);
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_fractional_indexing_3_2_0_vectors() {
        assert_eq!(generate_key_between(None, None).unwrap(), "a0");
        assert_eq!(generate_key_between(Some("a0"), None).unwrap(), "a1");
        assert_eq!(generate_key_between(Some("a9"), None).unwrap(), "aA");
        assert_eq!(generate_key_between(Some("aZ"), None).unwrap(), "aa");
        assert_eq!(generate_key_between(Some("az"), None).unwrap(), "b00");
        assert_eq!(generate_key_between(None, Some("a0")).unwrap(), "Zz");
        assert_eq!(generate_key_between(None, Some("Z0")).unwrap(), "Yzz");
        assert_eq!(generate_key_between(Some("a0"), Some("a1")).unwrap(), "a0V");
        assert_eq!(generate_key_between(Some("a0"), Some("a2")).unwrap(), "a1");
        assert_eq!(
            generate_key_between(Some("a0V"), Some("a1")).unwrap(),
            "a0l"
        );
        // "b0" is invalid in fractional-indexing@3.2.0 ('b' requires 2 base-62 digits).
        assert!(validate_order_key("b0").is_err());
        assert!(validate_order_key("b00").is_ok());

        // Jittered keys are valid, strictly ordered, distinct across peers, and respect tight bounds.
        let ka = generate_jittered_key_between(Some("a0"), Some("a1"), 101, 0).unwrap();
        let kb = generate_jittered_key_between(Some("a0"), Some("a1"), 202, 0).unwrap();
        assert_ne!(ka, kb);
        for k in [&ka, &kb] {
            assert!(validate_order_key(k).is_ok());
            assert!("a0" < k.as_str() && k.as_str() < "a1");
        }
        let tight = generate_jittered_key_between(None, Some("a001"), 101, 1).unwrap();
        assert!(validate_order_key(&tight).is_ok());
        assert!(tight.as_str() < "a001");
    }

    #[test]
    fn carry_borrow_and_boundary_keys_match_fractional_indexing_3_2_0() {
        let largest = format!("z{}", "z".repeat(26));
        let after_largest = format!("{largest}V");
        let smallest_frac = format!("A{}1", "0".repeat(26));
        let before_smallest_frac = format!("A{}0V", "0".repeat(26));
        for (a, b, expected) in [
            (Some("az"), None, "b00"),
            (Some("bzz"), None, "c000"),
            (Some("Zz"), None, "a0"),
            (Some("Yzz"), None, "Z0"),
            (Some("a0V"), None, "a1"),
            (Some(largest.as_str()), None, after_largest.as_str()),
            (None, Some("b00"), "az"),
            (None, Some("c000"), "bzz"),
            (None, Some("Y00"), "Xzzz"),
            (None, Some("a0V"), "a0"),
            (
                None,
                Some(smallest_frac.as_str()),
                before_smallest_frac.as_str(),
            ),
            (Some("az"), Some("b01"), "b00"),
            (Some("Zz"), Some("a1"), "a0"),
            (Some("az"), Some("b00"), "azV"),
        ] {
            assert_eq!(
                generate_key_between(a, b).as_deref(),
                Ok(expected),
                "{a:?} {b:?}"
            );
        }
        for (a, b) in [
            (Some("a1"), Some("a0")),
            (Some("a0"), Some("a0")),
            (Some("b0"), None),
            (None, Some("a10")),
            (Some(SMALLEST_INTEGER), None),
            (Some("a!"), None),
        ] {
            assert!(generate_key_between(a, b).is_err(), "{a:?} {b:?}");
        }
        assert_eq!(
            generate_n_keys_between(Some("az"), Some("b01"), 3).as_deref(),
            Ok(&["azV".to_string(), "b00".to_string(), "b00V".to_string()][..])
        );
    }
}
