//! Body of a `vertical` `affine:embed-linked-doc` card: the note area under the title, which
//! shows the blocks of the linked document as `renderLinkedDocInCard` does
//! (`embed-doc/src/common/render-linked-doc.ts`), its description alias, or the default text of
//! an empty or deleted document (`embed-linked-doc-block.ts` `_renderEmbedView`).

use std::{rc::Rc, sync::Arc};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot};

use ui::{Direction, Hsla};
use ui_kit::polychrome_svg::{schedule_dropped_polychrome_svgs, svg_render_image_cropped_start};
use ui_tokens::icons::linked_doc_large_banner;

use crate::{
    block_flow::{BlockFlow, FlowInput, FlowKind},
    directory::{EditorDocId, EditorDocPreview},
    i18n::Key,
    theme::{FONT_SANS, PlaygroundTheme, TYPOGRAPHY},
};

use super::{FlowPass, FlowRect, InlineAlign, InlineStyle, Prim, translate_prim_in_place};

/// Most blocks that a `vertical` card previews: `EMBED_CARD_HEIGHT.vertical` over the 20px
/// minimum block height (`render-linked-doc.ts:165-172`).
const VERTICAL_PREVIEW_MAX_BLOCKS: usize = 19;

/// Top of the card content under the 340 × 170 banner of an empty or deleted document
/// (`styles.ts:279-297`, `margin-top: 12px` and `height: 170px`).
pub(super) const VERTICAL_BANNER_SPACE: f32 = 12.0 + 170.0;

const VERTICAL_BANNER_WIDTH: f32 = 340.0;
const VERTICAL_BANNER_HEIGHT: f32 = 170.0;

/// Side padding of each previewed text block (`embed-note-content-styles.ts:16`).
const PREVIEW_TEXT_INSET: f32 = 2.0;

/// The blocks that a `vertical` card previews (`render-linked-doc.ts:124-138`): the children of
/// the notes that are not Edgeless-only, kept when they are a paragraph or a list with text or
/// an image, at most [`VERTICAL_PREVIEW_MAX_BLOCKS`] of them.
pub(in crate::block_flow) fn vertical_preview_nodes(snapshot: &PageSnapshot) -> Vec<&BlockNode> {
    let Some(root) = &snapshot.root else {
        return Vec::new();
    };
    root.children
        .iter()
        .filter(|child| {
            matches!(child.content, BlockContent::Note { .. }) && !child.is_edgeless_only()
        })
        .flat_map(|note| note.children.iter())
        .filter(|block| match &block.content {
            BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                !text.plain.is_empty()
            }
            BlockContent::Image { .. } => true,
            _ => false,
        })
        .take(VERTICAL_PREVIEW_MAX_BLOCKS)
        .collect()
}

/// What the note area of a `vertical` card shows.
pub(super) enum VerticalNote {
    /// `.affine-embed-linked-doc-content-note.alias`: the description alias of the card.
    Alias(String),
    /// `.affine-embed-linked-doc-content-note.render`: the previewed blocks of the document.
    Blocks(Arc<PageSnapshot>),
    /// The summary of a host that has no snapshot of the document.
    Summary(String),
    /// `.affine-embed-linked-doc-content-note.default` of an empty or deleted document.
    Default(Key),
    /// The host has not loaded the document yet: the note stays blank, as the `.render` note of
    /// a card that is still loading (`embed-linked-doc-block.ts:326-377`).
    Pending,
}

/// State of a `vertical` card.
pub(super) struct VerticalCard {
    /// The workspace page list does not hold the document (`isDeleted`).
    pub(super) deleted: bool,
    /// The loaded document has nothing to preview (`isEmpty`).
    pub(super) empty: bool,
    pub(super) note: VerticalNote,
}

impl VerticalCard {
    /// The banner of an empty or deleted document takes the top of the card
    /// (`showDefaultBanner`).
    pub(super) fn has_banner(&self) -> bool {
        self.deleted || self.empty
    }
}

impl FlowPass<'_> {
    /// Only known facts change the card: a document is deleted when the directory has no entry
    /// for it and the workspace page list, once loaded, lacks it too, and it is empty only when
    /// its loaded snapshot has nothing to preview. Anything else is still loading.
    pub(super) fn vertical_card(
        &self,
        doc_id: &EditorDocId,
        preview: Option<&EditorDocPreview>,
        alias_description: Option<&str>,
    ) -> VerticalCard {
        let dir = self.input.doc_directory;
        let titles = self.input.page_titles;
        let deleted = dir.is_some()
            && preview.is_none()
            && !titles.is_empty()
            && !titles.contains_key(doc_id.as_str());
        let snapshot = dir
            .filter(|_| !deleted)
            .and_then(|dir| dir.doc_snapshot(doc_id));
        let has_blocks = snapshot
            .as_deref()
            .is_some_and(|snap| !vertical_preview_nodes(snap).is_empty());
        let summary = preview.map(|p| p.snippet.trim()).filter(|s| !s.is_empty());
        let empty = snapshot.is_some() && !has_blocks;
        let note = if let Some(alias) = alias_description {
            VerticalNote::Alias(alias.to_owned())
        } else if deleted {
            VerticalNote::Default(Key::EditorEmbedLinkedDocDeleted)
        } else if empty {
            VerticalNote::Default(Key::EditorEmbedLinkedDocPreviewEmpty)
        } else if let Some(snapshot) = snapshot {
            VerticalNote::Blocks(snapshot)
        } else if let Some(summary) = summary {
            VerticalNote::Summary(summary.to_owned())
        } else {
            VerticalNote::Pending
        };
        VerticalCard {
            deleted,
            empty,
            note,
        }
    }

    /// Renders the 340 × 170 empty or deleted banner at the top of a `vertical` card.
    pub(super) fn vertical_banner_prim(
        &self,
        card: &VerticalCard,
        edgeless: bool,
        card_w: f32,
        pad: f32,
        inner_w: f32,
    ) -> Option<Prim> {
        if !card.has_banner() {
            return None;
        }
        let banner_w = inner_w.min(VERTICAL_BANNER_WIDTH);
        if banner_w < 1.0 {
            return None;
        }
        let dark = matches!(self.input.theme, PlaygroundTheme::Dark);
        let svg = linked_doc_large_banner(dark, edgeless, card.deleted);
        let image = svg_render_image_cropped_start(
            svg,
            self.window.scale_factor(),
            VERTICAL_BANNER_WIDTH,
            banner_w,
        )?;
        schedule_dropped_polychrome_svgs(self.window);
        let x = match self.direction {
            Direction::Ltr => pad,
            Direction::Rtl => card_w - pad - banner_w,
        };
        Some(Prim::Image {
            rect: FlowRect::new(x, pad, banner_w, VERTICAL_BANNER_HEIGHT),
            image,
            clip: None,
        })
    }

    /// Paint primitives of the note area `area`, in card coordinates.
    pub(super) fn vertical_note_prims(&self, card: &VerticalCard, area: FlowRect) -> Vec<Prim> {
        // Notes clamp to 2 lines of 20px; the note of a card with content and no banner
        // clamps to 16 (`styles.ts:86-108`, `:298-312`).
        let clamp = if card.has_banner() { 40.0 } else { 320.0 };
        match &card.note {
            VerticalNote::Alias(alias) => {
                self.vertical_note_text(alias, self.palette.text_primary, area, clamp)
            }
            VerticalNote::Summary(summary) => {
                self.vertical_note_text(summary, self.palette.text_primary, area, clamp)
            }
            // The default note has no `<p>` inset and takes the placeholder color.
            VerticalNote::Default(key) => {
                let style = InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px,
                    400.0,
                    self.palette.placeholder,
                );
                let label = key.t(self.input.locale);
                vec![Prim::Text {
                    x: area.x,
                    y: area.y,
                    layout: self.plain_inline(
                        label,
                        style,
                        area.w.max(1.0),
                        20.0,
                        InlineAlign::Left,
                    ),
                    clip: Some(FlowRect::new(
                        area.x,
                        area.y,
                        area.w,
                        area.h.clamp(0.0, clamp),
                    )),
                }]
            }
            VerticalNote::Blocks(snapshot) => self.vertical_preview_prims(snapshot, area),
            VerticalNote::Pending => Vec::new(),
        }
    }

    /// One text of the note area, inset as a `<p>` of the alias note (`styles.ts:104-106`).
    fn vertical_note_text(&self, text: &str, color: Hsla, area: FlowRect, max_h: f32) -> Vec<Prim> {
        let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 400.0, color);
        let x = area.x + PREVIEW_TEXT_INSET;
        let w = (area.w - 2.0 * PREVIEW_TEXT_INSET).max(1.0);
        vec![Prim::Text {
            x,
            y: area.y,
            layout: self.plain_inline(text, style, w, 20.0, InlineAlign::Left),
            clip: Some(FlowRect::new(x, area.y, w, area.h.min(max_h).max(0.0))),
        }]
    }

    /// Lays the previewed blocks out with the editor's own block renderer at the preview
    /// metrics (`embedNoteContentStyles`) and clips them to `area`. Only the blocks that
    /// `vertical_preview_nodes` keeps are laid out, without their children, as the strict
    /// preview store of `renderNoteContent` holds them.
    fn vertical_preview_prims(&self, snapshot: &PageSnapshot, area: FlowRect) -> Vec<Prim> {
        let nodes: Vec<BlockNode> = vertical_preview_nodes(snapshot)
            .into_iter()
            .map(|node| BlockNode {
                id: node.id.clone(),
                flavour: node.flavour.clone(),
                version: node.version,
                content: node.content.clone(),
                props: node.props.clone(),
                children: Vec::new(),
            })
            .collect();
        let input = FlowInput {
            typography: Some(
                self.input
                    .typography
                    .clone()
                    .unwrap_or_default()
                    .embed_card_preview(),
            ),
            snapshot,
            width: (area.w - 2.0 * PREVIEW_TEXT_INSET).max(1.0),
            theme: self.input.theme,
            page_titles: self.input.page_titles,
            images: self.input.images,
            pdf_previews: None,
            doc_directory: self.input.doc_directory,
            equation_draft: None,
            env_rev: self.input.env_rev,
            direction: self.direction,
            locale: self.input.locale,
            form_factor: self.input.form_factor,
            default_code_line_numbers: self.input.default_code_line_numbers,
            utc_offset_minutes: self.input.utc_offset_minutes,
            utc_offset_at: self.input.utc_offset_at,
        };
        let mut visited = self.visited_embeds.clone();
        visited.insert(self.input.snapshot.doc_id.clone());
        visited.insert(snapshot.doc_id.clone());
        let mut flow = BlockFlow::new();
        let laid_out =
            flow.layout_nodes_nested(&nodes, &input, self.window, self.embed_depth + 1, visited);
        drop(flow);

        let bottom = area.bottom();
        let mut prims = Vec::new();
        for block in laid_out.blocks {
            let top = area.y + block.y;
            if top >= bottom {
                break;
            }
            let inset = if block.body.kind == FlowKind::Image {
                0.0
            } else {
                PREVIEW_TEXT_INSET
            };
            for mut prim in Rc::unwrap_or_clone(block.body).into_prims() {
                translate_prim_in_place(&mut prim, area.x + block.x + inset, top);
                if let Some(prim) = clip_prim(prim, area) {
                    prims.push(prim);
                }
            }
        }
        prims
    }
}

/// Clips a preview primitive to the note area (`overflow: hidden`, `styles.ts:77-82`): text
/// and images show their part inside it, and a shape that does not end inside it is dropped.
fn clip_prim(mut prim: Prim, area: FlowRect) -> Option<Prim> {
    match &mut prim {
        Prim::Text { clip, .. } | Prim::Rich { clip, .. } | Prim::Image { clip, .. } => {
            *clip = Some(clip.map_or(area, |c| intersect(c, area)));
        }
        Prim::CodeLine { clip, .. } => *clip = intersect(*clip, area),
        Prim::Quad { rect, .. }
        | Prim::DotGrid { rect, .. }
        | Prim::Icon { rect, .. }
        | Prim::Chevron { rect, .. }
        | Prim::Surface { rect, .. } => {
            if rect.bottom() > area.bottom() {
                return None;
            }
        }
        Prim::ScaledNote(note) => {
            if note.clip.bottom() > area.bottom() {
                return None;
            }
        }
        Prim::ScaledEdgelessText(text) => {
            if text.clip.bottom() > area.bottom() {
                return None;
            }
        }
        Prim::AudioBody(audio) => {
            if audio.controls.card_rect.bottom() > area.bottom() {
                return None;
            }
        }
    }
    Some(prim)
}

fn intersect(a: FlowRect, b: FlowRect) -> FlowRect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    FlowRect::new(
        x,
        y,
        (a.right().min(b.right()) - x).max(0.0),
        (a.bottom().min(b.bottom()) - y).max(0.0),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use blocksuite_playground_doc::{
        read::{NoteDisplayMode, RichText},
        schema::{ListType, ParagraphType},
    };
    use ui::{AppContext as _, Application, HeadlessPlatform, Window, WindowOptions};
    use y_octo::{TextDeltaOp, TextInsert};

    use crate::{
        block_flow::{FlowLayout, FormFactor, ImageSlot},
        directory::{EditorDocDisplay, EditorDocMode, InMemoryDocDirectory},
        theme::{PlaygroundTheme, register_bundled_fonts},
    };

    use super::*;

    fn rich(text: &str) -> RichText {
        RichText {
            plain: text.into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(text.into()),
                format: None,
            }],
        }
    }

    fn node(id: &str, flavour: &str, content: BlockContent, children: Vec<BlockNode>) -> BlockNode {
        BlockNode {
            id: id.into(),
            flavour: flavour.into(),
            version: Some(1),
            content,
            props: BTreeMap::new(),
            children,
        }
    }

    fn paragraph(id: &str, text: &str) -> BlockNode {
        let content = BlockContent::Paragraph {
            kind: ParagraphType::Text,
            text: rich(text),
            collapsed: false,
            text_align: None,
        };
        node(id, "affine:paragraph", content, Vec::new())
    }

    fn note(id: &str, display_mode: NoteDisplayMode, children: Vec<BlockNode>) -> BlockNode {
        let content = BlockContent::Note {
            display_mode,
            xywh: "[0,0,800,100]".into(),
            background: serde_json::Value::Null,
            hidden: false,
        };
        node(id, "affine:note", content, children)
    }

    fn page(doc_id: &str, notes: Vec<BlockNode>) -> PageSnapshot {
        let content = BlockContent::Page { title: rich("") };
        PageSnapshot {
            doc_id: doc_id.into(),
            surface_ref_registration: Default::default(),
            root: Some(node("page", "affine:page", content, notes)),
            detached: Vec::new(),
            lookup: Default::default(),
        }
    }

    fn many(prefix: &str, count: usize) -> Vec<BlockNode> {
        (0..count)
            .map(|i| paragraph(&format!("{prefix}{i}"), "Line"))
            .collect()
    }

    #[test]
    fn vertical_preview_keeps_text_and_image_children_of_visible_notes_up_to_nineteen() {
        let mut with_child = paragraph("text", "Text");
        with_child.children = vec![paragraph("child", "Child")];
        let list = node(
            "list",
            "affine:list",
            BlockContent::List {
                kind: ListType::Todo,
                checked: false,
                collapsed: false,
                text: rich("Todo"),
                order: None,
                numbered_index: None,
                text_align: None,
            },
            Vec::new(),
        );
        let image = node(
            "image",
            "affine:image",
            BlockContent::Image {
                source_id: "blob".into(),
                width: None,
                height: None,
                caption: String::new(),
                text_align: None,
            },
            Vec::new(),
        );
        let code = node(
            "code",
            "affine:code",
            BlockContent::Code {
                language: "text".into(),
                wrap: false,
                text: "code".into(),
                caption: String::new(),
            },
            Vec::new(),
        );
        let first = vec![paragraph("blank", ""), with_child, list, code, image];
        for (name, notes, expected) in [
            (
                "kept flavours",
                vec![note("n1", NoteDisplayMode::Both, first.clone())],
                vec!["text", "list", "image"],
            ),
            (
                "edgeless-only notes",
                vec![
                    note("n0", NoteDisplayMode::EdgelessOnly, many("e", 3)),
                    note("n1", NoteDisplayMode::DocOnly, first.clone()),
                ],
                vec!["text", "list", "image"],
            ),
            (
                "nineteen blocks",
                vec![
                    note("n1", NoteDisplayMode::Both, first.clone()),
                    note("n2", NoteDisplayMode::Both, many("m", 30)),
                ],
                ["text", "list", "image"]
                    .into_iter()
                    .chain([
                        "m0", "m1", "m2", "m3", "m4", "m5", "m6", "m7", "m8", "m9", "m10", "m11",
                        "m12", "m13", "m14", "m15",
                    ])
                    .collect(),
            ),
        ] {
            let snapshot = page("target", notes);
            let ids: Vec<_> = vertical_preview_nodes(&snapshot)
                .into_iter()
                .map(|n| n.id.as_str())
                .collect();
            assert_eq!(ids, expected, "{name}");
            assert!(ids.len() <= VERTICAL_PREVIEW_MAX_BLOCKS, "{name}");
        }
    }

    fn layout(
        flow: &mut BlockFlow,
        host: &PageSnapshot,
        dir: &InMemoryDocDirectory,
        page_titles: &BTreeMap<String, String>,
        images: &HashMap<String, ImageSlot>,
        width: f32,
        window: &ui::Window,
    ) -> FlowLayout {
        let input = FlowInput {
            typography: Some(Default::default()),
            snapshot: host,
            width,
            theme: PlaygroundTheme::Light,
            page_titles,
            images,
            pdf_previews: None,
            doc_directory: Some(dir),
            equation_draft: None,
            env_rev: 1,
            direction: ui::Direction::Ltr,
            locale: ui_i18n::Locale::En,
            form_factor: FormFactor::Desktop,
            default_code_line_numbers: None,
            utc_offset_minutes: 0,
            utc_offset_at: None,
        };
        flow.layout(&input, window)
    }

    /// Texts of the card with their top and the height of their clip.
    fn texts(prims: &[Prim]) -> Vec<(f32, Option<f32>, String)> {
        prims
            .iter()
            .filter_map(|prim| match prim {
                Prim::Text {
                    y, layout, clip, ..
                } => Some((
                    *y,
                    clip.map(|c| c.h),
                    layout
                        .pieces
                        .iter()
                        .map(|p| p.shaped.text.as_ref())
                        .collect(),
                )),
                _ => None,
            })
            .collect()
    }

    fn vertical_card(alias: Option<&str>) -> BlockNode {
        let mut card = node(
            "card",
            "affine:embed-linked-doc",
            BlockContent::EmbedLinkedDoc {
                page_id: "target".into(),
                style: "vertical".into(),
                caption: String::new(),
            },
            Vec::new(),
        );
        card.props.insert("prop:style".into(), "vertical".into());
        if let Some(alias) = alias {
            card.props.insert("prop:description".into(), alias.into());
        }
        card
    }

    fn host_with(card: BlockNode) -> PageSnapshot {
        let mut body = many("p", 40);
        body.insert(20, card);
        page("host", vec![note("note", NoteDisplayMode::Both, body)])
    }

    fn image_block(id: &str, height: f64) -> BlockNode {
        let content = BlockContent::Image {
            source_id: id.into(),
            width: Some(400.0),
            height: Some(height),
            caption: String::new(),
            text_align: None,
        };
        node(id, "affine:image", content, Vec::new())
    }

    fn with_window(test: impl FnOnce(&mut ui::Window)) {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
                .unwrap();
            handle.update(cx, |_, window, _| test(window)).unwrap();
        });
    }

    fn preview(snippet: &str) -> EditorDocPreview {
        EditorDocPreview {
            title: "Target".into(),
            snippet: snippet.into(),
            updated_at_ms: 1_795_703_400_000,
            revision: 1,
        }
    }

    #[test]
    fn page_vertical_card_size_note_states_and_reuse_after_other_edits() {
        let long = page(
            "target",
            vec![note("n", NoteDisplayMode::Both, many("t", 40))],
        );
        let empty = page("target", vec![note("n", NoteDisplayMode::Both, Vec::new())]);
        let listed = BTreeMap::from([("other".to_owned(), "Other".to_owned())]);
        let unlisted = BTreeMap::new();
        let alias = "Alias line\nsecond\nthird\nfourth";
        let palette = PlaygroundTheme::Light.palette();
        let (plain, secondary) = (palette.background, palette.background_secondary);
        struct Case<'a> {
            state: &'a str,
            preview: Option<EditorDocPreview>,
            snapshot: Option<&'a PageSnapshot>,
            titles: &'a BTreeMap<String, String>,
            alias: Option<&'a str>,
            // The note text with its top and clip height, the date row, and the card fill.
            note: Option<(&'a str, f32, f32)>,
            dated: bool,
            fill: ui::Hsla,
        }
        let cases = [
            Case {
                state: "long",
                preview: Some(preview("")),
                snapshot: Some(&long),
                titles: &listed,
                alias: None,
                note: None,
                dated: true,
                fill: plain,
            },
            Case {
                state: "summary",
                preview: Some(preview("Summary")),
                snapshot: None,
                titles: &listed,
                alias: None,
                note: Some(("Summary", 38.0, 316.0)),
                dated: true,
                fill: plain,
            },
            Case {
                state: "not loaded",
                preview: Some(preview("")),
                snapshot: None,
                titles: &listed,
                alias: None,
                note: None,
                dated: true,
                fill: plain,
            },
            Case {
                state: "not listed yet",
                preview: None,
                snapshot: None,
                titles: &unlisted,
                alias: None,
                note: None,
                dated: false,
                fill: plain,
            },
            Case {
                state: "empty",
                preview: Some(preview("")),
                snapshot: Some(&empty),
                titles: &listed,
                alias: None,
                note: Some(("Preview of the doc will be displayed here.", 220.0, 40.0)),
                dated: true,
                fill: plain,
            },
            Case {
                state: "deleted",
                preview: None,
                snapshot: None,
                titles: &listed,
                alias: None,
                note: Some(("This linked doc is deleted.", 220.0, 40.0)),
                dated: false,
                fill: secondary,
            },
            Case {
                state: "alias over content",
                preview: Some(preview("")),
                snapshot: Some(&long),
                titles: &listed,
                alias: Some(alias),
                note: Some((alias, 38.0, 316.0)),
                dated: true,
                fill: plain,
            },
            Case {
                state: "alias over banner",
                preview: Some(preview("")),
                snapshot: Some(&empty),
                titles: &listed,
                alias: Some(alias),
                note: Some((alias, 220.0, 40.0)),
                dated: true,
                fill: plain,
            },
        ];
        with_window(|window| {
            for case in &cases {
                let state = case.state;
                let mut dir = InMemoryDocDirectory::new();
                if let Some(preview) = &case.preview {
                    dir.upsert_preview(EditorDocId::from("target"), preview.clone());
                }
                if let Some(snapshot) = case.snapshot {
                    dir.upsert_snapshot(EditorDocId::from("target"), Arc::new(snapshot.clone()));
                }
                let host = host_with(vertical_card(case.alias));
                let images = HashMap::new();
                let laid_out = layout(
                    &mut BlockFlow::new(),
                    &host,
                    &dir,
                    case.titles,
                    &images,
                    600.0,
                    window,
                );
                let card = &laid_out.block("card").unwrap().body;
                assert_eq!((card.width, card.height), (600.0, 390.0), "{state}");
                let Prim::Quad { rect, fill, .. } = &card.prims[0] else {
                    panic!("{state}: the card frame comes first");
                };
                assert_eq!(
                    (rect.w, rect.h, *fill),
                    (600.0, 390.0, Some(case.fill)),
                    "{state}"
                );
                let texts = texts(&card.prims);
                assert_eq!(
                    texts
                        .iter()
                        .any(|(y, _, t)| *y == 358.0 && t.starts_with("Updated")),
                    case.dated,
                    "{state}"
                );
                // The title, the date and the note are the only texts of the card.
                let notes: Vec<_> = texts
                    .iter()
                    .filter(|(y, _, t)| *y != 12.0 && *y != 194.0 && !t.starts_with("Updated"))
                    .map(|(y, h, t)| (t.replace('\n', ""), *y, h.unwrap()))
                    .collect();
                let expected: Vec<_> = case
                    .note
                    .iter()
                    .map(|(t, y, h)| (t.replace('\n', ""), *y, *h))
                    .collect();
                assert_eq!(notes, expected, "{state}");
                let rich: Vec<_> = card
                    .prims
                    .iter()
                    .filter_map(|prim| match prim {
                        Prim::Rich { y, clip, .. } => Some((*y, clip.unwrap())),
                        _ => None,
                    })
                    .collect();
                if state == "long" {
                    // Each 24px row (20px line and 4px margin) starts 4px into the area.
                    assert_eq!(rich[0].0, 42.0);
                    assert_eq!(rich[1].0 - rich[0].0, 24.0);
                    assert!(rich.len() <= VERTICAL_PREVIEW_MAX_BLOCKS);
                    assert!(rich.iter().all(|(y, clip)| {
                        *y < 354.0 && clip.y >= 38.0 && clip.bottom() <= 354.0
                    }));
                } else {
                    assert!(rich.is_empty(), "{state}");
                }
            }

            let mut dir = InMemoryDocDirectory::new();
            dir.upsert_preview(EditorDocId::from("target"), preview(""));
            dir.upsert_snapshot(EditorDocId::from("target"), Arc::new(long.clone()));
            let images = HashMap::new();
            // A phone column (390 px window, 24 px side padding) keeps the 390 px card at the
            // column width and wraps the preview inside it.
            let phone = layout(
                &mut BlockFlow::new(),
                &host_with(vertical_card(None)),
                &dir,
                &listed,
                &images,
                342.0,
                window,
            );
            let card = &phone.block("card").unwrap().body;
            assert_eq!((card.width, card.height), (342.0, 390.0));
            assert!(card.prims.iter().all(|prim| match prim {
                Prim::Rich { clip, .. } => clip.unwrap().right() <= 330.0,
                _ => true,
            }));

            let mut host = host_with(vertical_card(None));
            let mut flow = BlockFlow::new();
            let before = layout(&mut flow, &host, &dir, &listed, &images, 600.0, window);
            let card = before.block("card").unwrap().body.clone();
            host.root.as_mut().unwrap().children[0].children[3] = paragraph("p3", "Edit");
            let edited = layout(&mut flow, &host, &dir, &listed, &images, 600.0, window);
            assert_eq!(edited.stats.laid_out, 1);
            assert!(Rc::ptr_eq(&card, &edited.block("card").unwrap().body));
        });
    }

    #[test]
    fn vertical_preview_clips_images_to_the_note_area_above_the_date() {
        let mut bitmap = image::RgbaImage::new(4, 6);
        for px in bitmap.pixels_mut() {
            *px = image::Rgba([0, 0, 0, 255]);
        }
        let bitmap = Arc::new(ui::RenderImage::new(vec![image::Frame::new(bitmap)]));
        let images: HashMap<_, _> = ["first", "last"]
            .map(|id| (id.to_owned(), ImageSlot::Ready(bitmap.clone())))
            .into();
        let listed = BTreeMap::from([("other".to_owned(), "Other".to_owned())]);
        // (case, target blocks): an image taller than the area, and an image after text that
        // crosses the bottom edge.
        let cases = [
            ("first image", vec![image_block("first", 600.0)]),
            ("last image", {
                let mut blocks = many("t", 10);
                blocks.push(image_block("last", 600.0));
                blocks
            }),
        ];
        with_window(|window| {
            for (case, blocks) in cases {
                let target = page("target", vec![note("n", NoteDisplayMode::Both, blocks)]);
                let mut dir = InMemoryDocDirectory::new();
                dir.upsert_preview(EditorDocId::from("target"), preview(""));
                dir.upsert_snapshot(EditorDocId::from("target"), Arc::new(target));
                let host = host_with(vertical_card(None));
                let laid_out = layout(
                    &mut BlockFlow::new(),
                    &host,
                    &dir,
                    &listed,
                    &images,
                    600.0,
                    window,
                );
                let card = &laid_out.block("card").unwrap().body;
                let shown: Vec<_> = card
                    .prims
                    .iter()
                    .filter_map(|prim| match prim {
                        Prim::Image { rect, clip, .. } => Some((*rect, clip.unwrap())),
                        _ => None,
                    })
                    .collect();
                assert_eq!(shown.len(), 1, "{case}");
                let (rect, clip) = shown[0];
                assert!(rect.bottom() > 354.0, "{case}: the image crosses the area");
                assert!(rect.y < 354.0 && clip.y >= 38.0, "{case}");
                // The date row at 358 stays clear of the image.
                assert_eq!(clip.bottom(), 354.0, "{case}");
            }
        });
    }

    #[test]
    fn vertical_empty_and_deleted_cards_emit_top_banner_image() {
        let empty = page("target", vec![note("n", NoteDisplayMode::Both, Vec::new())]);
        let listed = BTreeMap::from([("other".to_owned(), "Other".to_owned())]);
        let images = HashMap::new();
        with_window(|window| {
            for (label, has_preview, snapshot) in
                [("empty", true, Some(&empty)), ("deleted", false, None)]
            {
                let mut dir = InMemoryDocDirectory::new();
                if has_preview {
                    dir.upsert_preview(EditorDocId::from("target"), preview(""));
                }
                if let Some(snap) = snapshot {
                    dir.upsert_snapshot(EditorDocId::from("target"), Arc::new(snap.clone()));
                }
                let laid_out = layout(
                    &mut BlockFlow::new(),
                    &host_with(vertical_card(None)),
                    &dir,
                    &listed,
                    &images,
                    600.0,
                    window,
                );
                let card = &laid_out.block("card").unwrap().body;
                let banners: Vec<_> = card
                    .prims
                    .iter()
                    .filter_map(|prim| match prim {
                        Prim::Image { rect, .. } => Some(*rect),
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    banners,
                    vec![FlowRect::new(12.0, 12.0, 340.0, 170.0)],
                    "{label}"
                );
            }
        });
    }

    #[test]
    fn vertical_banner_follows_primary_mode_for_plain_links_and_params_mode_for_node_links() {
        let empty = page("target", vec![note("n", NoteDisplayMode::Both, Vec::new())]);
        let listed = BTreeMap::from([("other".to_owned(), "Other".to_owned())]);
        let images = HashMap::new();

        let make_card = |params: Option<serde_json::Value>| {
            let mut card = vertical_card(None);
            if let Some(p) = params {
                card.props.insert("prop:params".into(), p);
            }
            card
        };
        let banner_bytes = |card_block: BlockNode, mode: EditorDocMode, window: &mut Window| {
            let mut dir = InMemoryDocDirectory::new();
            dir.upsert_preview(EditorDocId::from("target"), preview(""));
            dir.upsert_snapshot(EditorDocId::from("target"), Arc::new(empty.clone()));
            dir.set_doc_display(
                EditorDocId::from("target"),
                EditorDocDisplay {
                    mode,
                    ..Default::default()
                },
            );
            let laid_out = layout(
                &mut BlockFlow::new(),
                &host_with(card_block),
                &dir,
                &listed,
                &images,
                600.0,
                window,
            );
            let card = &laid_out.block("card").unwrap().body;
            card.prims
                .iter()
                .find_map(|prim| match prim {
                    Prim::Image { image, .. } => image.as_bytes(0).map(|b| b.to_vec()),
                    _ => None,
                })
                .expect("vertical empty card must emit banner image")
        };

        with_window(|window| {
            let page_ref = banner_bytes(make_card(None), EditorDocMode::Page, window);
            let edgeless_ref = banner_bytes(make_card(None), EditorDocMode::Edgeless, window);
            assert_ne!(
                page_ref, edgeless_ref,
                "page and edgeless banners must differ"
            );

            // Plain whole-doc link ignores conflicting params.mode and uses target primary display.mode.
            assert_eq!(
                banner_bytes(
                    make_card(Some(serde_json::json!({ "mode": "edgeless" }))),
                    EditorDocMode::Page,
                    window,
                ),
                page_ref,
                "plain link to Page doc must ignore params.mode=edgeless"
            );
            assert_eq!(
                banner_bytes(
                    make_card(Some(serde_json::json!({ "mode": "page" }))),
                    EditorDocMode::Edgeless,
                    window,
                ),
                edgeless_ref,
                "plain link to Edgeless doc must ignore params.mode=page"
            );

            // Node / database links (`referenceToNode`) follow `params.mode`.
            assert_eq!(
                banner_bytes(
                    make_card(Some(serde_json::json!({
                        "mode": "edgeless",
                        "blockIds": ["b1"]
                    }))),
                    EditorDocMode::Page,
                    window,
                ),
                edgeless_ref,
                "blockIds node link must follow params.mode=edgeless"
            );
            assert_eq!(
                banner_bytes(
                    make_card(Some(serde_json::json!({
                        "mode": "page",
                        "databaseId": "db-1"
                    }))),
                    EditorDocMode::Edgeless,
                    window,
                ),
                page_ref,
                "databaseId node link must follow params.mode=page"
            );
            assert_eq!(
                banner_bytes(
                    make_card(Some(serde_json::json!({
                        "mode": "edgeless",
                        "databaseRowId": "row-1"
                    }))),
                    EditorDocMode::Page,
                    window,
                ),
                edgeless_ref,
                "databaseRowId node link must follow params.mode=edgeless"
            );
        });
    }

    #[test]
    fn vertical_linked_doc_large_banners_match_js_svgs_within_shadow_tolerance() {
        use std::path::Path;
        use ui::{DevicePixels, SvgRenderer, SvgSize};

        let styles_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../affine/blocks/embed-doc/src/embed-linked-doc-block/styles.ts");
        let styles =
            std::fs::read_to_string(&styles_path).expect("read embed-linked-doc styles.ts");

        let extract_js_svg = |export_name: &str| -> String {
            let needle = format!("export const {export_name} = html`");
            let start = styles
                .find(&needle)
                .unwrap_or_else(|| panic!("missing {export_name}"))
                + needle.len();
            let rest = &styles[start..];
            let end = rest.find("`;").expect("unterminated svg template");
            rest[..end].trim().to_owned()
        };

        let renderer = SvgRenderer::new(Arc::new(()));
        let size = SvgSize::ExactSize(ui::size(DevicePixels::from(340), DevicePixels::from(170)));
        let render_composited = |svg: &str, bg: [u8; 3]| -> Vec<[u8; 4]> {
            let parsed = renderer.parse_svg(svg.as_bytes()).expect("parse svg");
            let img = renderer
                .render_parsed(&parsed, size)
                .expect("render 340x170 svg");
            let raw = img.as_bytes(0).expect("frame 0");
            raw.chunks_exact(4)
                .map(|px| {
                    // RenderImage stores straight (unpremultiplied) BGRA.
                    let a = f32::from(px[3]) / 255.0;
                    let inv = 1.0 - a;
                    let r = (f32::from(px[2]) * a + f32::from(bg[0]) * inv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    let g = (f32::from(px[1]) * a + f32::from(bg[1]) * inv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    let b = (f32::from(px[0]) * a + f32::from(bg[2]) * inv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    [r, g, b, 255]
                })
                .collect()
        };

        struct BannerSpec {
            export_name: &'static str,
            dark: bool,
            edgeless: bool,
            deleted: bool,
            max_std_dev: f32,
            // Shadowed card boxes (x0, y0, x1, y1) and whether the SVG has a shadow filter.
            cards: &'static [(f32, f32, f32, f32)],
            // Clean background RGB inside the banner behind the shadow halo.
            banner_bg: [u8; 3],
        }

        let specs = [
            BannerSpec {
                export_name: "LightLinkedPageEmptyLargeBanner",
                dark: false,
                edgeless: false,
                deleted: false,
                max_std_dev: 12.0,
                cards: &[(36.0, 26.0, 304.0, 170.0)],
                banner_bg: [244, 244, 245],
            },
            BannerSpec {
                export_name: "DarkLinkedPageEmptyLargeBanner",
                dark: true,
                edgeless: false,
                deleted: false,
                max_std_dev: 14.0,
                cards: &[(36.0, 26.0, 304.0, 170.0)],
                banner_bg: [44, 44, 44],
            },
            BannerSpec {
                export_name: "LightLinkedPageDeletedLargeBanner",
                dark: false,
                edgeless: false,
                deleted: true,
                max_std_dev: 7.0,
                cards: &[(41.0, 61.0, 165.0, 170.0)],
                banner_bg: [255, 255, 255],
            },
            BannerSpec {
                export_name: "DarkLinkedPageDeletedLargeBanner",
                dark: true,
                edgeless: false,
                deleted: true,
                max_std_dev: 12.0,
                cards: &[(41.0, 61.0, 165.0, 170.0)],
                banner_bg: [20, 20, 20],
            },
            BannerSpec {
                export_name: "LightLinkedEdgelessEmptyLargeBanner",
                dark: false,
                edgeless: true,
                deleted: false,
                max_std_dev: 6.0,
                cards: &[(32.0, 19.38, 151.0, 97.38), (189.0, 102.38, 308.0, 156.38)],
                banner_bg: [255, 255, 255],
            },
            BannerSpec {
                export_name: "DarkLinkedEdgelessEmptyLargeBanner",
                dark: true,
                edgeless: true,
                deleted: false,
                max_std_dev: 0.0,
                cards: &[],
                banner_bg: [20, 20, 20],
            },
            BannerSpec {
                export_name: "LightLinkedEdgelessDeletedLargeBanner",
                dark: false,
                edgeless: true,
                deleted: true,
                max_std_dev: 2.0,
                cards: &[(30.0, 67.0, 179.0, 170.0)],
                banner_bg: [255, 255, 255],
            },
            BannerSpec {
                export_name: "DarkLinkedEdgelessDeletedLargeBanner",
                dark: true,
                edgeless: true,
                deleted: true,
                max_std_dev: 2.0,
                cards: &[(30.0, 67.0, 179.0, 170.0)],
                banner_bg: [20, 20, 20],
            },
        ];

        for spec in specs {
            let tokens = if spec.dark {
                &ui_tokens::DARK_THEME
            } else {
                &ui_tokens::LIGHT_THEME
            };
            let bg_rgba = if spec.deleted {
                tokens.background_secondary
            } else {
                tokens.background_primary
            };
            let card_bg = [bg_rgba.r, bg_rgba.g, bg_rgba.b];
            let js_svg = extract_js_svg(spec.export_name);
            let pure_svg = linked_doc_large_banner(spec.dark, spec.edgeless, spec.deleted);
            let js_px = render_composited(&js_svg, card_bg);
            let pure_px = render_composited(pure_svg, card_bg);
            assert_eq!(js_px.len(), 340 * 170);
            assert_eq!(pure_px.len(), 340 * 170);

            let halo_r = (2.5 * spec.max_std_dev).ceil();
            let mut non_shadow_total = 0usize;
            let mut non_shadow_over_2 = 0usize;
            let mut non_shadow_interior_max = 0u8;
            let mut halo_count = 0usize;
            let mut halo_max = 0u8;
            let mut halo_sq_sum = 0.0_f64;
            let mut edge_1_3_bg_max = 0u8;
            let mut edge_1_3_nonzero = 0usize;
            let mut edge_1_3_count = 0usize;
            let mut edge_1_3_sum = 0.0_f64;

            let is_js_interior = |x: usize, y: usize| -> bool {
                if x == 0 || y == 0 || x + 1 >= 340 || y + 1 >= 170 {
                    return false;
                }
                let c = js_px[y * 340 + x];
                js_px[y * 340 + (x - 1)] == c
                    && js_px[y * 340 + (x + 1)] == c
                    && js_px[(y - 1) * 340 + x] == c
                    && js_px[(y + 1) * 340 + x] == c
            };

            for y in 0..170usize {
                for x in 0..340usize {
                    let xf = x as f32 + 0.5;
                    let yf = y as f32 + 0.5;
                    let idx = y * 340 + x;
                    let a = js_px[idx];
                    let b = pure_px[idx];
                    let delta = (0..4).map(|c| a[c].abs_diff(b[c])).max().unwrap_or(0);

                    let mut in_card = false;
                    let mut dist_to_card = f32::INFINITY;
                    for &(x0, y0, x1, y1) in spec.cards {
                        let dx = (x0 - xf).max(0.0).max(xf - x1);
                        let dy = (y0 - yf).max(0.0).max(yf - y1);
                        let d = (dx * dx + dy * dy).sqrt();
                        if d == 0.0 {
                            in_card = true;
                        }
                        dist_to_card = dist_to_card.min(d);
                    }
                    let in_halo =
                        !spec.cards.is_empty() && !in_card && dist_to_card <= halo_r + 13.0;
                    if in_halo {
                        halo_count += 1;
                        let rgb_delta = (0..3).map(|c| a[c].abs_diff(b[c])).max().unwrap_or(0);
                        halo_max = halo_max.max(rgb_delta);
                        for c in 0..3 {
                            let d = f64::from(a[c]) - f64::from(b[c]);
                            halo_sq_sum += d * d;
                        }
                        if (1.0..=3.0).contains(&dist_to_card) {
                            let bg_delta = (0..3)
                                .map(|c| b[c].abs_diff(spec.banner_bg[c]))
                                .max()
                                .unwrap_or(0);
                            edge_1_3_bg_max = edge_1_3_bg_max.max(bg_delta);
                            edge_1_3_count += 1;
                            edge_1_3_sum += f64::from(bg_delta);
                            if bg_delta >= 2 {
                                edge_1_3_nonzero += 1;
                            }
                        }
                    } else {
                        non_shadow_total += 1;
                        if delta > 2 {
                            non_shadow_over_2 += 1;
                        }
                        if is_js_interior(x, y) {
                            non_shadow_interior_max = non_shadow_interior_max.max(delta);
                        }
                    }
                }
            }

            let aa_pct = 100.0 * non_shadow_over_2 as f64 / non_shadow_total.max(1) as f64;
            let halo_rmse = if halo_count > 0 {
                (halo_sq_sum / (halo_count as f64 * 3.0)).sqrt()
            } else {
                0.0
            };
            let edge_1_3_mean = if edge_1_3_count > 0 {
                edge_1_3_sum / edge_1_3_count as f64
            } else {
                0.0
            };
            eprintln!(
                "BANNER_TOLERANCE {} | interior_max={}/255 | non_shadow_over2={:.3}% | halo_max={}/255 | halo_rmse={:.2}/255 | edge_1_3_vs_bg={}/255 (mean={:.2}, cov={}/{})",
                spec.export_name,
                non_shadow_interior_max,
                aa_pct,
                halo_max,
                halo_rmse,
                edge_1_3_bg_max,
                edge_1_3_mean,
                edge_1_3_nonzero,
                edge_1_3_count
            );
            assert!(
                non_shadow_interior_max <= 2,
                "{}: non-shadow interior max delta {}/255 exceeds 2/255",
                spec.export_name,
                non_shadow_interior_max
            );
            assert!(
                aa_pct <= 1.0,
                "{}: non-shadow >2/255 ratio {:.3}% exceeds 1.0%",
                spec.export_name,
                aa_pct
            );
            if !spec.cards.is_empty() {
                assert!(
                    halo_max <= 18,
                    "{}: halo max delta {}/255 exceeds 18/255",
                    spec.export_name,
                    halo_max
                );
                assert!(
                    halo_rmse <= 4.0,
                    "{}: halo RMSE {:.2}/255 exceeds 4.0/255",
                    spec.export_name,
                    halo_rmse
                );
                assert!(
                    edge_1_3_bg_max >= 2 && edge_1_3_nonzero >= 20,
                    "{}: outer 1-3px ring vs bg delta {}/255 (nonzero {}/{}, mean {:.2}) lacks halo coverage",
                    spec.export_name,
                    edge_1_3_bg_max,
                    edge_1_3_nonzero,
                    edge_1_3_count,
                    edge_1_3_mean
                );
            }
        }
    }
}
