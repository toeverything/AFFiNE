//! Keeps database cell layouts across block layout passes.

use std::{
    collections::{BTreeMap, HashMap, hash_map::DefaultHasher},
    hash::{BuildHasher, Hash, Hasher, RandomState},
    sync::Arc,
};

use blocksuite_playground_doc::read::RichText;
use ui::{Rgba, TextAlign, Window};
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use crate::{
    block_flow::latex_formula_revision,
    i18n::Locale,
    rich_text::{LaidOutRichParagraph, ReferenceResolution, RichParagraphStyle},
    theme::{PlaygroundTheme, ThemeMode},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CellCacheEnvironment {
    theme: ThemeMode,
    locale: Locale,
    scale_bits: u32,
    font_key: (u64, usize),
    env_rev: u64,
}

impl CellCacheEnvironment {
    pub(super) fn new(
        theme: PlaygroundTheme,
        locale: Locale,
        window: &Window,
        env_rev: u64,
    ) -> Self {
        Self {
            theme: theme.mode(),
            locale,
            scale_bits: window.scale_factor().to_bits(),
            font_key: window.text_system().font_cache_key(),
            env_rev,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum CellSlot<'a> {
    Title,
    Column(&'a str),
}

#[derive(Debug, PartialEq, Eq)]
struct CellKey {
    font_size: u32,
    line_height: u32,
    weight: u32,
    ink: [u32; 4],
    align: TextAlign,
    width_centipx: u32,
    width_bits: u32,
    content: Fingerprint,
}

impl CellKey {
    fn new(style: &RichParagraphStyle, width: f32, content: Fingerprint) -> Self {
        let Rgba { r, g, b, a } = style.text_color.into();
        Self {
            font_size: style.font_size.to_bits(),
            line_height: style.line_height.to_bits(),
            weight: style.base_weight.0.to_bits(),
            ink: [r, g, b, a].map(f32::to_bits),
            align: style.align,
            width_centipx: (width * 100.0).round() as u32,
            // A sub-centipixel width change can still move right-aligned text or a line break.
            width_bits: width.to_bits(),
            content,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Fingerprint {
    hash: (u64, u64),
    delta_len: usize,
    plain_len: usize,
}

#[derive(Debug)]
struct Entry {
    key: CellKey,
    layout: Arc<LaidOutRichParagraph>,
    last_gen: u64,
}

#[derive(Debug, Default)]
struct RowLayouts {
    title: Option<Entry>,
    columns: HashMap<String, Entry>,
}

impl RowLayouts {
    fn get_mut(&mut self, slot: CellSlot<'_>) -> Option<&mut Entry> {
        match slot {
            CellSlot::Title => self.title.as_mut(),
            CellSlot::Column(id) => self.columns.get_mut(id),
        }
    }

    fn insert(&mut self, slot: CellSlot<'_>, entry: Entry) {
        match slot {
            CellSlot::Title => self.title = Some(entry),
            CellSlot::Column(id) => {
                self.columns.insert(id.to_owned(), entry);
            }
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct DatabaseBlockCellCache {
    env: Option<CellCacheEnvironment>,
    rows: HashMap<String, RowLayouts>,
    entry_count: usize,
    live_hits: usize,
    pass_gen: u64,
    pass_rows: usize,
    seeds: [RandomState; 2],
}

impl DatabaseBlockCellCache {
    pub(super) fn begin_pass(&mut self, env: CellCacheEnvironment, rows: usize) {
        if self.env != Some(env) || self.pass_gen == u64::MAX {
            self.rows.clear();
            self.entry_count = 0;
            self.pass_gen = 0;
            self.env = Some(env);
        }
        self.pass_gen += 1;
        self.live_hits = 0;
        self.pass_rows = rows;
    }

    pub(super) fn finish_pass(&mut self, row_count: usize) {
        if self.entry_count > row_count.max(self.live_hits).saturating_mul(2) {
            let mut entry_count = 0;
            self.rows.retain(|_, row| {
                if row
                    .title
                    .as_ref()
                    .is_some_and(|title| title.last_gen != self.pass_gen)
                {
                    row.title = None;
                }
                row.columns
                    .retain(|_, entry| entry.last_gen == self.pass_gen);
                entry_count += usize::from(row.title.is_some()) + row.columns.len();
                row.title.is_some() || !row.columns.is_empty()
            });
            self.entry_count = entry_count;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn get_or_layout(
        &mut self,
        row_id: &str,
        slot: CellSlot<'_>,
        text: &RichText,
        titles: &BTreeMap<String, String>,
        style: &RichParagraphStyle,
        width: f32,
        layout: impl FnOnce() -> Option<Arc<LaidOutRichParagraph>>,
    ) -> Option<Arc<LaidOutRichParagraph>> {
        let key = CellKey::new(style, width, fingerprint(text, titles, &self.seeds));
        if let Some(entry) = self.rows.get_mut(row_id).and_then(|row| row.get_mut(slot)) {
            if entry.key != key {
                entry.layout = layout()?;
                entry.key = key;
            }
            if entry.last_gen != self.pass_gen {
                entry.last_gen = self.pass_gen;
                self.live_hits += 1;
            }
            return Some(Arc::clone(&entry.layout));
        }

        let layout = layout()?;
        if self.rows.is_empty() {
            // Reserve on the first layout so empty and collapsed views allocate no rows.
            self.rows.reserve(self.pass_rows);
        }
        if !self.rows.contains_key(row_id) {
            self.rows.insert(row_id.to_owned(), RowLayouts::default());
        }
        if let Some(row) = self.rows.get_mut(row_id) {
            row.insert(
                slot,
                Entry {
                    key,
                    layout: Arc::clone(&layout),
                    last_gen: self.pass_gen,
                },
            );
            self.entry_count += 1;
            self.live_hits += 1;
        }
        Some(layout)
    }
}

#[derive(Hash)]
pub(super) enum ResolvedReference<'a> {
    Found(&'a str),
    Deleted,
    Unknown,
}

impl<'a> ResolvedReference<'a> {
    pub(super) fn lookup(titles: &'a BTreeMap<String, String>, id: &str) -> Self {
        if let Some(title) = titles.get(id) {
            Self::Found(title)
        } else if titles.is_empty() {
            Self::Unknown
        } else {
            Self::Deleted
        }
    }

    pub(super) fn into_owned(self) -> ReferenceResolution {
        match self {
            Self::Found(title) => ReferenceResolution::Found(title.to_owned(), Default::default()),
            Self::Deleted => ReferenceResolution::Deleted,
            Self::Unknown => ReferenceResolution::Unknown,
        }
    }
}

#[derive(Clone)]
struct ContentHasher(DefaultHasher, DefaultHasher);

impl Hasher for ContentHasher {
    fn finish(&self) -> u64 {
        self.0.finish()
    }

    fn write(&mut self, bytes: &[u8]) {
        self.0.write(bytes);
        self.1.write(bytes);
    }
}

impl ContentHasher {
    fn finish_pair(&self) -> (u64, u64) {
        (self.0.finish(), self.1.finish())
    }

    fn attributes(&mut self, attrs: Option<&TextAttributes>, titles: &BTreeMap<String, String>) {
        attrs.as_ref().map(|attrs| attrs.len()).hash(self);
        if let Some(attrs) = attrs {
            for (key, value) in attrs {
                key.hash(self);
                self.value(value);
                if key == "reference"
                    && let Any::Object(object) = value
                    && let Some(Any::String(id)) = object.get("pageId")
                {
                    ResolvedReference::lookup(titles, id).hash(self);
                } else if key == "latex"
                    && let Any::String(formula) = value
                {
                    latex_formula_revision(formula).hash(self);
                }
            }
        }
    }

    fn value(&mut self, value: &Any) {
        std::mem::discriminant(value).hash(self);
        match value {
            Any::Undefined | Any::Null | Any::False | Any::True => {}
            Any::Integer(value) => value.hash(self),
            Any::Float32(value) => value.to_bits().hash(self),
            Any::Float64(value) => value.to_bits().hash(self),
            Any::BigInt64(value) => value.hash(self),
            Any::String(value) => value.hash(self),
            Any::Binary(bytes) => bytes.hash(self),
            Any::Array(values) => {
                values.len().hash(self);
                for value in values {
                    self.value(value);
                }
            }
            Any::Object(values) => {
                // Object keys have no order. Combine independent entry hashes without sorting.
                let mut sum = (0_u64, 0_u64);
                values.len().hash(self);
                for (key, value) in values.iter() {
                    let mut entry = self.clone();
                    key.hash(&mut entry);
                    entry.value(value);
                    let (a, b) = entry.finish_pair();
                    sum.0 = sum.0.wrapping_add(a);
                    sum.1 = sum.1.wrapping_add(b);
                }
                sum.hash(self);
            }
        }
    }
}

fn fingerprint(
    text: &RichText,
    titles: &BTreeMap<String, String>,
    seeds: &[RandomState; 2],
) -> Fingerprint {
    let delta_len = text.delta.len();
    let plain_len = text.plain.len();
    let mut hash = ContentHasher(seeds[0].build_hasher(), seeds[1].build_hasher());
    (delta_len, plain_len).hash(&mut hash);
    for op in &text.delta {
        std::mem::discriminant(op).hash(&mut hash);
        match op {
            TextDeltaOp::Insert { insert, format } => {
                std::mem::discriminant(insert).hash(&mut hash);
                match insert {
                    TextInsert::Text(value) => value.hash(&mut hash),
                    TextInsert::Embed(values) => {
                        values.len().hash(&mut hash);
                        for value in values {
                            hash.value(value);
                        }
                    }
                }
                hash.attributes(format.as_ref(), titles);
            }
            TextDeltaOp::Retain { retain, format } => {
                retain.hash(&mut hash);
                hash.attributes(format.as_ref(), titles);
            }
            TextDeltaOp::Delete { delete } => delete.hash(&mut hash),
        }
    }
    Fingerprint {
        hash: hash.finish_pair(),
        delta_len,
        plain_len,
    }
}

#[cfg(test)]
mod tests {
    use std::{borrow::Cow, cell::RefCell};

    use blocksuite_playground_doc::read::{
        DatabaseCellValue, DatabaseColumn, DatabaseData, DatabaseRow, DatabaseViewColumn,
        DatabaseViewMode,
    };
    use ui::{AppContext, Application, Direction, EmptyView, HeadlessPlatform, WindowOptions};

    use super::*;
    use crate::{
        block_flow::FlowTextLayout,
        database::{
            ActiveCellEditor, DatabaseFlowState, DatabaseLayoutOutput, DatabasePrim,
            DatabaseUiState, layout_database_block, layout_database_block_cached, view_tabs,
        },
        rich_text::RichParagraph,
    };

    fn with_window(dpr: f32, test: impl FnOnce(&Window)) {
        let app = Application::with_platform(HeadlessPlatform::new(1024, 768, dpr))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).expect("register test fonts"));
        app.update(|cx| {
            let win = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| EmptyView))
                .expect("open test window");
            win.update(cx, |_, window, _| test(window))
                .expect("read test window");
        });
    }

    fn text(text: &str, format: Option<TextAttributes>) -> RichText {
        RichText {
            plain: text.into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(text.into()),
                format,
            }],
        }
    }

    fn reference() -> Any {
        Any::Object(Box::new(
            [
                ("type".into(), Any::String("LinkedPage".into())),
                ("pageId".into(), Any::String("target".into())),
            ]
            .into_iter()
            .collect(),
        ))
    }

    #[test]
    fn content_fingerprints_cover_text_marks_and_reference_resolution() {
        let seeds = Default::default();
        let titles = BTreeMap::new();
        let baseline = fingerprint(&text("same", None), &titles, &seeds);
        assert_ne!(baseline, fingerprint(&text("some", None), &titles, &seeds));
        for (mark, value) in [
            ("bold", Any::True),
            ("italic", Any::True),
            ("underline", Any::True),
            ("strike", Any::True),
            ("code", Any::True),
            ("color", Any::String("#336699".into())),
            ("background", Any::String("#ff7700".into())),
            ("link", Any::String("https://example.com".into())),
            ("latex", Any::String("x^2".into())),
            ("reference", reference()),
            ("comment-thread", Any::True),
            ("unknown", Any::Binary(vec![1, 2, 3])),
        ] {
            let marked = text("same", Some(BTreeMap::from([(mark.into(), value)])));
            assert_ne!(baseline, fingerprint(&marked, &titles, &seeds), "{mark}");
        }

        let linked = text(
            " ",
            Some(BTreeMap::from([("reference".into(), reference())])),
        );
        let cases = [
            BTreeMap::new(),
            BTreeMap::from([("other".into(), "Original".into())]),
            BTreeMap::from([("target".into(), "Original".into())]),
            BTreeMap::from([("target".into(), "Renamed".into())]),
            BTreeMap::from([("target".into(), String::new())]),
        ];
        let fingerprints = cases.map(|titles| fingerprint(&linked, &titles, &seeds));
        for (index, key) in fingerprints.iter().enumerate() {
            assert!(!fingerprints[..index].contains(key), "resolution #{index}");
        }

        let formula = "db-cache-preview-test";
        let latex = text(
            " ",
            Some(BTreeMap::from([(
                "latex".into(),
                Any::String(formula.into()),
            )])),
        );
        let pending = fingerprint(&latex, &titles, &seeds);
        crate::block_flow::bump_latex_formula_revision(formula);
        assert_ne!(pending, fingerprint(&latex, &titles, &seeds));

        let payload = |order: &[&str]| {
            let fields = order
                .iter()
                .map(|&key| (key.to_owned(), Any::String(key.into())));
            text(
                "same",
                Some(BTreeMap::from([(
                    "meta".into(),
                    Any::Object(Box::new(fields.collect())),
                )])),
            )
        };
        assert_eq!(
            fingerprint(&payload(&["a", "b"]), &titles, &seeds),
            fingerprint(&payload(&["b", "a"]), &titles, &seeds),
        );
    }

    #[test]
    fn cache_invalidation_checks_environment_style_and_exact_width() {
        with_window(1.0, |window| {
            let base = CellCacheEnvironment::new(PlaygroundTheme::Light, Locale::En, window, 0);
            let style = RichParagraphStyle::from_theme(base.theme);
            let text = text("one cell", None);
            let paragraph = RichParagraph::from_delta(text.delta.clone()).unwrap();
            let lookup = |cache: &mut DatabaseBlockCellCache, style, width| {
                cache
                    .get_or_layout(
                        "row",
                        CellSlot::Title,
                        &text,
                        &BTreeMap::new(),
                        style,
                        width,
                        || {
                            Some(Arc::new(paragraph.layout(
                                window.text_system(),
                                style,
                                width,
                            )))
                        },
                    )
                    .unwrap()
            };

            let mut cache = DatabaseBlockCellCache::default();
            for environment in [
                CellCacheEnvironment {
                    theme: ThemeMode::Dark,
                    ..base
                },
                CellCacheEnvironment {
                    locale: Locale::Ar,
                    ..base
                },
                CellCacheEnvironment {
                    scale_bits: 2.0_f32.to_bits(),
                    ..base
                },
                CellCacheEnvironment {
                    font_key: (base.font_key.0 + 1, base.font_key.1),
                    ..base
                },
                CellCacheEnvironment { env_rev: 1, ..base },
            ] {
                cache.begin_pass(base, 1);
                let first = lookup(&mut cache, &style, 120.0);
                cache.begin_pass(base, 1);
                assert!(Arc::ptr_eq(&first, &lookup(&mut cache, &style, 120.0)));
                cache.begin_pass(environment, 1);
                assert!(!Arc::ptr_eq(&first, &lookup(&mut cache, &style, 120.0)));
            }

            let styles = [
                RichParagraphStyle {
                    align: TextAlign::Right,
                    ..style.clone()
                },
                RichParagraphStyle {
                    font_size: style.font_size + 1.0,
                    ..style.clone()
                },
                RichParagraphStyle {
                    line_height: style.line_height + 1.0,
                    ..style.clone()
                },
                RichParagraphStyle {
                    base_weight: ui::FontWeight(600.0),
                    ..style.clone()
                },
                RichParagraphStyle {
                    text_color: ui::Hsla {
                        a: 0.6,
                        ..style.text_color
                    },
                    ..style.clone()
                },
            ];
            for changed in &styles {
                let first = lookup(&mut cache, &style, 120.0);
                assert!(!Arc::ptr_eq(&first, &lookup(&mut cache, changed, 120.0)));
            }
            let first = lookup(&mut cache, &style, 120.0);
            let sub_centipixel = lookup(&mut cache, &style, 120.001);
            assert!(!Arc::ptr_eq(&first, &sub_centipixel));
        });
    }

    #[test]
    fn database_flow_clones_and_evictions_have_independent_layouts() {
        let mut state = DatabaseFlowState::default();
        state.mark_dirty("db");
        state.cell_cache("db").get_mut().pass_gen = 7;
        assert!(state.take_dirty_blocks().contains("db"));
        assert_eq!(state.cell_cache("db").get_mut().pass_gen, 7);
        assert_eq!(state.clone().cell_cache("db").get_mut().pass_gen, 0);

        for block in 0..15 {
            state.cell_cache(&format!("db-{block}")).get_mut().pass_gen = 1;
        }
        assert_eq!(state.cell_cache("db").get_mut().pass_gen, 7);
        drop(state.cell_cache("new-db"));
        assert_eq!(state.cell_cache("db-0").get_mut().pass_gen, 0);
        assert_eq!(state.cell_cache("db").get_mut().pass_gen, 7);
    }

    fn database(mode: DatabaseViewMode) -> DatabaseData {
        let column = |id: &str, kind: &str, data| DatabaseColumn {
            id: id.into(),
            column_type: kind.into(),
            name: id.into(),
            data,
        };
        let columns = vec![
            column("title", "title", serde_json::json!({})),
            column("notes", "rich-text", serde_json::json!({})),
            column(
                "group",
                "select",
                serde_json::json!({
                    "options": [{"id": "todo", "value": "Todo", "color": "yellow"}]
                }),
            ),
        ];
        let mut view = view_tabs::default_table_view(Locale::En);
        view.mode = mode;
        view.columns = columns
            .iter()
            .map(|col| DatabaseViewColumn {
                id: col.id.clone(),
                width: Some(130.0),
                hide: None,
                stat_calc_type: None,
            })
            .collect();

        let mut data = DatabaseData {
            columns,
            views: vec![view],
            ..Default::default()
        };
        for row in 0..6 {
            let id = format!("row-{row}");
            let title = if row == 0 {
                text(
                    " ",
                    Some(BTreeMap::from([("reference".into(), reference())])),
                )
            } else {
                text(&format!("Task {row}"), None)
            };
            data.cells.insert(
                (id.clone(), "notes".into()),
                DatabaseCellValue::RichText(text(
                    "Notes across lines \n שלום",
                    Some(BTreeMap::from([
                        ("bold".into(), Any::True),
                        ("background".into(), Any::String("#eeee00".into())),
                    ])),
                )),
            );
            data.cells.insert(
                (id.clone(), "group".into()),
                DatabaseCellValue::Text("todo".into()),
            );
            data.rows.push(DatabaseRow {
                row_id: id,
                title,
                created_at: None,
            });
        }
        data
    }

    fn assert_layout_matches(cached: &DatabaseLayoutOutput, fresh: &DatabaseLayoutOutput) {
        assert_eq!(cached.height.to_bits(), fresh.height.to_bits());
        assert_eq!(cached.plain, fresh.plain);
        assert_eq!(cached.code_scroll, fresh.code_scroll);
        assert_eq!(cached.hits, fresh.hits);
        assert_eq!(cached.authoring_hits, fresh.authoring_hits);
        assert_eq!(cached.popover_anchor, fresh.popover_anchor);
        assert_eq!(cached.overflow_tabs, fresh.overflow_tabs);
        assert_eq!(
            cached.view_tabs_scroll_px.to_bits(),
            fresh.view_tabs_scroll_px.to_bits()
        );
        assert_eq!(
            cached.view_tabs_max_scroll_px.to_bits(),
            fresh.view_tabs_max_scroll_px.to_bits()
        );
        let active_key = |output: &DatabaseLayoutOutput| {
            output.active_cell.as_ref().map(|active| {
                let hit = active.rich_hit.as_ref().map(|hit| {
                    let FlowTextLayout::Rich(layout) = &hit.text else {
                        panic!("a rich cell needs rich hit geometry");
                    };
                    (
                        hit.row_id.clone(),
                        hit.column_id.clone(),
                        hit.rect,
                        hit.text_origin,
                        format!("{layout:?}"),
                    )
                });
                (active.rect, active.scrolls_x, hit)
            })
        };
        assert_eq!(active_key(cached), active_key(fresh));

        assert_eq!(cached.prims.len(), fresh.prims.len());
        for (got, want) in cached.prims.iter().zip(&fresh.prims) {
            use DatabasePrim::*;
            match (got, want) {
                (
                    Quad {
                        rect,
                        fill,
                        border,
                        radius,
                        dashed,
                    },
                    Quad {
                        rect: r,
                        fill: f,
                        border: b,
                        radius: rad,
                        dashed: d,
                    },
                ) => {
                    assert_eq!(
                        (rect, fill, border, radius.to_bits(), dashed),
                        (r, f, b, rad.to_bits(), d)
                    );
                }
                (
                    Text { x, y, layout, clip },
                    Text {
                        x: a,
                        y: b,
                        layout: reference,
                        clip: c,
                    },
                ) => {
                    assert_eq!(
                        (x.to_bits(), y.to_bits(), clip),
                        (a.to_bits(), b.to_bits(), c)
                    );
                    let metrics = |l: &crate::block_flow::InlineLayout| {
                        (
                            l.line_count,
                            l.line_height.to_bits(),
                            l.width.to_bits(),
                            l.baseline.to_bits(),
                            l.align,
                        )
                    };
                    assert_eq!(metrics(layout), metrics(reference));
                    let pieces = |l: &crate::block_flow::InlineLayout| {
                        l.line_pieces()
                            .map(|(x, width, line)| {
                                (x.to_bits(), width.to_bits(), format!("{line:?}"))
                            })
                            .collect::<Vec<_>>()
                    };
                    assert_eq!(pieces(layout), pieces(reference));
                }
                (
                    Rich { x, y, layout, clip },
                    Rich {
                        x: a,
                        y: b,
                        layout: reference,
                        clip: c,
                    },
                ) => {
                    assert_eq!(
                        (x.to_bits(), y.to_bits(), clip),
                        (a.to_bits(), b.to_bits(), c)
                    );
                    assert_eq!(format!("{layout:?}"), format!("{reference:?}"));
                }
                (
                    Icon { rect, icon, color },
                    Icon {
                        rect: r,
                        icon: i,
                        color: c,
                    },
                ) => {
                    assert_eq!(
                        (rect, icon.key(), icon.svg_str(), color),
                        (r, i.key(), i.svg_str(), c)
                    );
                }
                (
                    Chevron {
                        rect,
                        collapsed,
                        color,
                    },
                    Chevron {
                        rect: r,
                        collapsed: k,
                        color: c,
                    },
                ) => {
                    assert_eq!((rect, collapsed, color), (r, k, c));
                }
                _ => panic!("a cache hit changed the primitive kind"),
            }
        }
    }

    fn first_rich(output: &DatabaseLayoutOutput) -> Arc<LaidOutRichParagraph> {
        output
            .prims
            .iter()
            .find_map(|prim| match prim {
                DatabasePrim::Rich { layout, .. } => Some(Arc::clone(layout)),
                _ => None,
            })
            .expect("rendered a rich cell")
    }

    #[test]
    fn table_and_kanban_cache_match_fresh_render_and_bypass_live_cells() {
        for dpr in [1.0, 2.0] {
            with_window(dpr, |window| {
                for mode in [DatabaseViewMode::Table, DatabaseViewMode::Kanban] {
                    let mut data = database(mode.clone());
                    let cache = RefCell::new(DatabaseBlockCellCache::default());
                    let mut ui = DatabaseUiState::default();
                    let mut titles = BTreeMap::new();
                    let render = |data: &DatabaseData,
                                  ui: &DatabaseUiState,
                                  titles: &BTreeMap<String, String>,
                                  theme,
                                  direction,
                                  locale| {
                        let fresh = layout_database_block(
                            data,
                            ui,
                            800.0,
                            theme,
                            direction,
                            locale,
                            crate::FormFactor::Desktop,
                            false,
                            0,
                            &|_| 0,
                            titles,
                            window,
                        );
                        let cached = layout_database_block_cached(
                            data,
                            &[],
                            ui,
                            800.0,
                            theme,
                            direction,
                            locale,
                            crate::FormFactor::Desktop,
                            false,
                            false,
                            false,
                            0,
                            &|_| 0,
                            titles,
                            window,
                            Some((&cache, 0)),
                        );
                        assert_layout_matches(&cached, &fresh);
                        cached
                    };
                    let light = PlaygroundTheme::Light;
                    let ltr = Direction::Ltr;
                    let render_ltr =
                        |data: &DatabaseData,
                         ui: &DatabaseUiState,
                         titles: &BTreeMap<String, String>| {
                            render(data, ui, titles, light, ltr, Locale::En)
                        };

                    let first = first_rich(&render_ltr(&data, &ui, &titles));
                    assert!(Arc::ptr_eq(
                        &first,
                        &first_rich(&render_ltr(&data, &ui, &titles))
                    ));
                    let mut previous = first;
                    for (id, title) in
                        [("other", "Same"), ("target", "Same"), ("target", "Renamed")]
                    {
                        titles.insert(id.into(), title.into());
                        let next = first_rich(&render_ltr(&data, &ui, &titles));
                        assert!(!Arc::ptr_eq(&previous, &next));
                        previous = next;
                    }

                    ui.authoring.active_cell = Some(ActiveCellEditor {
                        row_id: "row-0".into(),
                        column_id: "title".into(),
                        col_type: "title".into(),
                        draft: String::new(),
                        error: None,
                        select_filter: String::new(),
                        calendar_day_index: None,
                    });
                    let active = first_rich(&render_ltr(&data, &ui, &titles));
                    let next = first_rich(&render_ltr(&data, &ui, &titles));
                    assert!(!Arc::ptr_eq(&previous, &active));
                    assert!(!Arc::ptr_eq(&active, &next));
                    ui.authoring.active_cell = None;
                    assert!(Arc::ptr_eq(
                        &previous,
                        &first_rich(&render_ltr(&data, &ui, &titles))
                    ));

                    ui.search_query = "Task 1".into();
                    let _ = render_ltr(&data, &ui, &titles);
                    ui.search_query.clear();
                    assert!(Arc::ptr_eq(
                        &previous,
                        &first_rich(&render_ltr(&data, &ui, &titles))
                    ));

                    let rtl = first_rich(&render(
                        &data,
                        &ui,
                        &titles,
                        light,
                        Direction::Rtl,
                        Locale::En,
                    ));
                    assert!(!Arc::ptr_eq(&previous, &rtl));
                    render(
                        &data,
                        &ui,
                        &titles,
                        PlaygroundTheme::Dark,
                        Direction::Rtl,
                        Locale::Ar,
                    );

                    render_ltr(&data, &ui, &titles);
                    assert_eq!(cache.borrow().rows.len(), data.rows.len(), "{mode:?}");
                    data.rows.truncate(1);
                    render_ltr(&data, &ui, &titles);
                    assert_eq!(cache.borrow().rows.len(), 1, "{mode:?}");
                }
            });
        }
    }

    #[test]
    fn added_fonts_invalidate_cached_database_cell_geometry() {
        with_window(1.0, |window| {
            let data = database(DatabaseViewMode::Table);
            let cache = RefCell::new(DatabaseBlockCellCache::default());
            let layout = || {
                layout_database_block_cached(
                    &data,
                    &[],
                    &DatabaseUiState::default(),
                    800.0,
                    PlaygroundTheme::Light,
                    Direction::Ltr,
                    Locale::En,
                    crate::FormFactor::Desktop,
                    false,
                    false,
                    false,
                    0,
                    &|_| 0,
                    &BTreeMap::new(),
                    window,
                    Some((&cache, 0)),
                )
            };
            let first = first_rich(&layout());
            assert!(Arc::ptr_eq(&first, &first_rich(&layout())));
            let fonts = window.text_system();
            let generation = fonts.font_generation();
            fonts
                .add_fonts(vec![Cow::Borrowed(ui_tokens::IBM_PLEX_MONO_REGULAR_TTF)])
                .unwrap();
            assert_eq!(fonts.font_generation(), generation + 1);
            let next = first_rich(&layout());
            assert!(!Arc::ptr_eq(&first, &next));
            assert!(Arc::ptr_eq(&next, &first_rich(&layout())));
        });
    }
}
