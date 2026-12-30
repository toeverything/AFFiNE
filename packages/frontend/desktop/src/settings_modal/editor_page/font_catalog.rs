use std::{collections::BTreeMap, rc::Rc};

use ui::{App, Entity, SharedString, Window};

pub(super) struct FontFamily {
    pub(super) name: SharedString,
    lowercase: String,
    pub(super) full_names: Vec<String>,
}

impl FontFamily {
    pub(super) fn matches(&self, query: &str) -> bool {
        self.lowercase.contains(query) || self.full_names.iter().any(|name| name.contains(query))
    }
}

#[derive(PartialEq, Eq)]
pub(super) enum FontNames {
    Families,
    Loading,
    Full,
}

pub(in crate::settings_modal) struct FontCatalog {
    key: (u64, usize),
    pub(super) families: Rc<[FontFamily]>,
    pub(super) names: FontNames,
}

impl FontCatalog {
    pub(super) fn fold(
        names: impl IntoIterator<Item = (String, Option<String>)>,
    ) -> Vec<FontFamily> {
        let mut families: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (family, full_name) in names {
            let aliases = families.entry(family).or_default();
            if let Some(full_name) = full_name {
                aliases.push(full_name.to_lowercase());
            }
        }
        families
            .into_iter()
            .map(|(name, mut full_names)| {
                let lowercase = name.to_lowercase();
                full_names.retain(|name| !name.is_empty() && name != &lowercase);
                affine_client::sort_slice(&mut full_names);
                full_names.dedup();
                FontFamily {
                    name: name.into(),
                    lowercase,
                    full_names,
                }
            })
            .collect()
    }
}

pub(in crate::settings_modal) fn font_catalog(
    window: &mut Window,
    app: &mut App,
    editor_open: bool,
) -> Entity<Option<FontCatalog>> {
    let catalog = window.use_keyed_state("settings-editor-system-fonts", app, |_, _| None);
    let text = app.text_system();
    if cfg!(target_arch = "wasm32")
        || !editor_open
        || catalog
            .read(app)
            .as_ref()
            .is_some_and(|catalog: &FontCatalog| catalog.key == text.font_cache_key())
    {
        return catalog;
    }

    let families = text.all_font_names();
    #[cfg(not(any(target_family = "wasm", target_os = "ios", target_os = "android")))]
    let families = {
        let mut families = families;
        if playground::PlaygroundView::register_editor_serif_with_families(app, &families) {
            let serif = playground::EditorFontStyle::Serif.family();
            if let Err(index) = families.binary_search_by(|name| name.as_str().cmp(serif)) {
                families.insert(index, serif.to_owned());
            }
        }
        families
    };
    let key = text.font_cache_key();
    let families = families
        .into_iter()
        .map(|name| FontFamily {
            lowercase: name.to_lowercase(),
            name: name.into(),
            full_names: Vec::new(),
        })
        .collect::<Rc<[_]>>();
    catalog.update(app, |catalog, _| {
        *catalog = Some(FontCatalog {
            key,
            families,
            names: FontNames::Families,
        });
    });
    catalog
}

pub(super) fn load_full_names(catalog: &Entity<Option<FontCatalog>>, app: &mut App) {
    catalog.update(app, |catalog, cx| {
        let Some(catalog) = catalog
            .as_mut()
            .filter(|catalog| catalog.names == FontNames::Families)
        else {
            return;
        };
        catalog.names = FontNames::Loading;
        let key = catalog.key;
        let families = catalog
            .families
            .iter()
            .map(|family| (family.name.to_string(), None))
            .collect::<Vec<_>>();
        let text = cx.text_system().clone();
        let task = cx.background_executor().spawn(async move {
            FontCatalog::fold(
                families
                    .into_iter()
                    .chain(text.font_families_with_full_names()),
            )
        });
        cx.spawn(async move |catalog, cx| {
            let families = task.await;
            let _ = catalog.update(cx, |catalog, cx| {
                if let Some(catalog) = catalog {
                    if catalog.key == key && cx.text_system().font_cache_key() == key {
                        catalog.families = families.into();
                        catalog.names = FontNames::Full;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    });
}
