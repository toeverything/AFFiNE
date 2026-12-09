//! The text catalogs that an app root adds to the shell texts.
//!
//! Native builds bundle every pool of a catalog, so they need nothing from here. On `wasm32` a
//! generated catalog bundles `en` only, and the Web host loads the pool files of the other
//! languages. This registry names those files for every catalog: the shell catalog uses the key
//! `<code>` (`<base>/<code>.pool`), and a registered catalog uses `<name>/<code>`
//! (`<base>/<name>/<code>.pool`).

use std::cell::RefCell;

use ui_i18n::{Locale, PoolError};

/// A generated text catalog of an app root, given by the functions of its `catalog.rs`.
#[derive(Clone, Copy, Debug)]
pub struct TextCatalog {
    /// The folder of its pool files: 1 to 32 characters of `a-z`, `0-9`, `_`, and `-`.
    pub name: &'static str,
    /// `missing_pools` of the catalog.
    pub missing_pools: fn(Locale) -> Vec<Locale>,
    /// `install_pool` of the catalog.
    pub install_pool: fn(Locale, &[u8]) -> Result<(), PoolError>,
}

thread_local! {
    static CATALOGS: RefCell<Vec<TextCatalog>> = const { RefCell::new(Vec::new()) };
}

fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// Add `catalog` to the catalogs whose pools the Web host loads. Register a catalog before the
/// mount, so that the host loads its pools with the shell pools. A catalog with the name of a
/// registered one replaces it. Returns `false` and adds nothing for an invalid name.
pub fn register_text_catalog(catalog: TextCatalog) -> bool {
    if !valid_name(catalog.name) {
        return false;
    }
    CATALOGS.with(|catalogs| {
        let mut catalogs = catalogs.borrow_mut();
        match catalogs.iter_mut().find(|known| known.name == catalog.name) {
            Some(known) => *known = catalog,
            None => catalogs.push(catalog),
        }
    });
    true
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
/// The keys of the pools that `locale` still needs: `<code>` for the shell catalog and
/// `<name>/<code>` for a registered catalog.
pub(crate) fn missing_pool_keys(locale: Locale) -> Vec<String> {
    let mut keys: Vec<String> = affine_i18n::missing_pools(locale)
        .map(|missing| missing.code().to_owned())
        .collect();
    // Calls no catalog function while it borrows the registry.
    for catalog in CATALOGS.with(|catalogs| catalogs.borrow().clone()) {
        keys.extend(
            (catalog.missing_pools)(locale)
                .into_iter()
                .map(|missing| format!("{}/{}", catalog.name, missing.code())),
        );
    }
    keys
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
/// Install the pool file `bytes` under `key` (see [`missing_pool_keys`]). Returns `false` for an
/// unknown catalog or language, or for a pool file that the catalog refuses.
pub(crate) fn install_pool_key(key: &str, bytes: &[u8]) -> bool {
    let (name, code) = match key.split_once('/') {
        Some((name, code)) => (Some(name), code),
        None => (None, key),
    };
    let Some(locale) = Locale::from_code(code) else {
        return false;
    };
    let Some(name) = name else {
        return affine_i18n::install_pool(locale, bytes).is_ok();
    };
    let install = CATALOGS.with(|catalogs| {
        catalogs
            .borrow()
            .iter()
            .find(|catalog| catalog.name == name)
            .map(|catalog| catalog.install_pool)
    });
    install.is_some_and(|install| install(locale, bytes).is_ok())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use ui_i18n::{Locale, PoolError};

    use super::{TextCatalog, install_pool_key, missing_pool_keys, register_text_catalog};

    thread_local! {
        static INSTALLED: Cell<Option<Locale>> = const { Cell::new(None) };
    }

    fn missing(locale: Locale) -> Vec<Locale> {
        if locale == Locale::En || INSTALLED.get() == Some(locale) {
            Vec::new()
        } else {
            vec![locale]
        }
    }

    fn install(locale: Locale, bytes: &[u8]) -> Result<(), PoolError> {
        if bytes == b"bad" {
            return Err(PoolError::Malformed);
        }
        INSTALLED.set(Some(locale));
        Ok(())
    }

    #[test]
    fn registered_catalogs_name_and_install_their_pools() {
        let extra = TextCatalog {
            name: "extra",
            missing_pools: missing,
            install_pool: install,
        };
        for name in ["", "Extra", "ex/tra", "..", "a b", &"x".repeat(33)] {
            let name: &'static str = Box::leak(name.to_owned().into_boxed_str());
            assert!(
                !register_text_catalog(TextCatalog { name, ..extra }),
                "{name:?}"
            );
        }
        // Native builds bundle every shell pool, so only the registered catalog misses one.
        assert!(missing_pool_keys(Locale::Fr).is_empty());
        assert!(register_text_catalog(extra));
        assert!(
            register_text_catalog(extra),
            "a second registration replaces the first"
        );
        assert!(missing_pool_keys(Locale::En).is_empty());
        assert_eq!(missing_pool_keys(Locale::Fr), ["extra/fr"]);
        for (key, bytes, installed) in [
            ("extra/fr", b"bad".as_slice(), false),
            ("other/fr", b"ok", false),
            ("extra/xx", b"ok", false),
            ("extra/fr", b"ok", true),
        ] {
            assert_eq!(install_pool_key(key, bytes), installed, "{key}");
        }
        assert!(missing_pool_keys(Locale::Fr).is_empty());
        assert!(!install_pool_key("xx", b"ok"), "an unknown shell language");
    }
}
