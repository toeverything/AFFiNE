use super::{Catalog, PluralSlots, Pool, PoolError, encode_pool};
use crate::Locale;

const fn pools() -> [Pool; Locale::COUNT] {
    let mut pools = [const { Pool::new("", &[]) }; Locale::COUNT];
    // Keys: 0 greeting, 1 empty, 2 items.one, 3 items.few, 4 items.other.
    pools[Locale::En as usize] = Pool::new("Hello\0\0{n} item\0{n} items\0", &[0b1_0111]);
    pools[Locale::ZhTw as usize] = Pool::new("你好\0{n} 個項目\0", &[0b1_0001]);
    pools[Locale::ZhHk as usize] = Pool::new("", &[0]);
    pools[Locale::Ru as usize] = Pool::new("{n} предмет\0{n} предмета\0", &[0b0_1100]);
    pools[Locale::Fr as usize] = Pool::new("Bonjour\0", &[0b0_0001]);
    pools
}

const ID: u64 = 0x5eed;
static CATALOG: Catalog = Catalog::new(5, ID, pools());
const ITEMS: PluralSlots = PluralSlots::new([None, Some(2), None, Some(3), None], 4);

#[test]
fn text_reads_the_locale_and_then_its_fallback_chain() {
    for (locale, index, expected) in [
        (Locale::En, 0, "Hello"),
        (Locale::En, 1, ""),
        (Locale::ZhTw, 0, "你好"),
        (Locale::ZhHk, 0, "你好"),
        (Locale::ZhHk, 1, ""),
        (Locale::Fr, 0, "Bonjour"),
        (Locale::Fr, 4, "{n} items"),
        (Locale::Ja, 0, "Hello"),
        (Locale::En, 99, ""),
    ] {
        assert_eq!(CATALOG.text(locale, index), expected, "{locale:?} {index}");
    }
    assert!(CATALOG.translates(Locale::ZhTw, 0));
    assert!(!CATALOG.translates(Locale::ZhHk, 0));
}

#[test]
fn plural_uses_the_category_then_other_then_the_chain() {
    for (locale, n, expected) in [
        (Locale::En, 1, "{n} item"),
        (Locale::En, 2, "{n} items"),
        (Locale::ZhHk, 1, "{n} 個項目"),
        (Locale::Ru, 1, "{n} предмет"),
        (Locale::Ru, 3, "{n} предмета"),
        (Locale::Ru, 5, "{n} items"),
        (Locale::Fr, 0, "{n} items"),
        (Locale::Fr, 2, "{n} items"),
    ] {
        assert_eq!(
            CATALOG.plural(locale, n, &ITEMS),
            expected,
            "{locale:?} {n}"
        );
    }
}

fn remote_pools() -> [Pool; Locale::COUNT] {
    let mut pools = pools();
    for locale in [Locale::ZhHk, Locale::ZhTw, Locale::Fr] {
        pools[locale as usize] = Pool::remote();
    }
    pools
}

#[test]
fn remote_pools_load_at_run_time_and_fall_back_to_en_before() {
    let catalog: &'static Catalog = Box::leak(Box::new(Catalog::new(5, ID, remote_pools())));
    assert_eq!(
        catalog.missing_pools(Locale::ZhHk).collect::<Vec<_>>(),
        [Locale::ZhHk, Locale::ZhTw]
    );
    // Before the chain loads, the locale reads en and keeps no table of its own.
    assert_eq!(catalog.text(Locale::ZhHk, 0), "Hello");
    assert_eq!(catalog.plural(Locale::Fr, 0, &ITEMS), "{n} items");
    assert!(!catalog.translates(Locale::Fr, 0));

    let zh_tw = encode_pool(ID, "你好\0{n} 個項目\0", &[0b1_0001]);
    let zh_hk = encode_pool(ID, "", &[0]);
    assert_eq!(catalog.install_pool(Locale::ZhTw, &zh_tw), Ok(()));
    assert_eq!(
        catalog.text(Locale::ZhHk, 0),
        "Hello",
        "zh-HK still misses its own pool"
    );
    assert_eq!(catalog.install_pool(Locale::ZhHk, &zh_hk), Ok(()));
    assert_eq!(catalog.missing_pools(Locale::ZhHk).count(), 0);
    assert_eq!(catalog.text(Locale::ZhHk, 0), "你好");
    assert_eq!(catalog.plural(Locale::ZhHk, 1, &ITEMS), "{n} 個項目");
    // A second load and a load of a bundled pool keep the texts.
    assert_eq!(catalog.install_pool(Locale::ZhTw, &zh_hk), Ok(()));
    assert_eq!(catalog.install_pool(Locale::En, &zh_hk), Ok(()));
    assert_eq!(catalog.text(Locale::ZhTw, 0), "你好");
    assert_eq!(catalog.text(Locale::En, 0), "Hello");
}

#[test]
fn install_pool_rejects_files_of_other_catalogs_and_broken_files() {
    let catalog: &'static Catalog = Box::leak(Box::new(Catalog::new(5, ID, remote_pools())));
    let good = encode_pool(ID, "Bonjour\0", &[0b0_0001]);
    let mut truncated = good.clone();
    truncated.pop();
    let mut bad_magic = good.clone();
    bad_magic[0] = b'X';
    for (bytes, error) in [
        (
            encode_pool(ID + 1, "Bonjour\0", &[0b0_0001]),
            PoolError::WrongCatalog,
        ),
        (
            encode_pool(ID, "Bonjour\0Salut\0", &[0b0_0001]),
            PoolError::Malformed,
        ),
        (
            encode_pool(ID, "Bonjour\0", &[0b0_0001, 0]),
            PoolError::Malformed,
        ),
        (
            encode_pool(ID, "Bonjour\0", &[0b10_0001]),
            PoolError::Malformed,
        ),
        (encode_pool(ID, "\u{0}", &[0]), PoolError::Malformed),
        (truncated, PoolError::Malformed),
        (bad_magic, PoolError::Malformed),
        (vec![0; 3], PoolError::Malformed),
        (
            [&good[..16], &[0xff, 0xfe][..]].concat(),
            PoolError::Malformed,
        ),
    ] {
        assert_eq!(catalog.install_pool(Locale::Fr, &bytes), Err(error));
    }
    assert!(catalog.missing_pools(Locale::Fr).eq([Locale::Fr]));
    assert_eq!(catalog.install_pool(Locale::Fr, &good), Ok(()));
    assert_eq!(catalog.text(Locale::Fr, 0), "Bonjour");
    assert_eq!(catalog.text(Locale::Fr, 4), "{n} items");
}

#[test]
fn encode_pool_writes_the_format_of_the_generator() {
    // `scripts/generate-i18n.test.mjs` pins the same bytes for `encodePool`.
    let hex: String = encode_pool(0x5eed, "Bonjour\0", &[1])
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(hex, "55495031ed5e0000000000000100000001426f6e6a6f757200");
}
